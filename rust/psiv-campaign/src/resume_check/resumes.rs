//! Running the resumes: each a fresh `psiv-campaign run` process in its own
//! new directory, up to `--jobs` at once, handed back in resume order.

use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::Refused;
use super::files::{copy_new, create_new, write_new};
use super::text::repr;
use crate::route::Route;
use crate::runner::{chapter_save_dir, chapter_save_file};

/// Each chapter's save from the completed run `run` of the route whose
/// chapter ids are `ids`, read from the run's `report.json`. The saves are
/// only ever read.
pub(super) fn seed_saves(run: &Path, ids: &[String]) -> Result<Vec<PathBuf>, Refused> {
    let report: Value = std::fs::read_to_string(run.join("report.json"))
        .map_err(|e| e.to_string())
        .and_then(|text| serde_json::from_str(&text).map_err(|e| e.to_string()))
        .map_err(|e| Refused(format!("no completed run in {}: {e}", run.display())))?;
    let result = report.get("result").unwrap_or(&Value::Null);
    if result.as_str() != Some("completed") {
        return Err(Refused(format!(
            "{} is not a completed run (result {})",
            run.display(),
            repr(result)
        )));
    }
    let mut chapters: Vec<&Value> = report
        .get("chapters")
        .and_then(Value::as_array)
        .map(|list| list.iter().collect())
        .unwrap_or_default();
    chapters.sort_by_key(|c| c.get("index").and_then(Value::as_i64).unwrap_or(-1));
    let found: Vec<Value> = chapters
        .iter()
        .map(|c| c.get("id").cloned().unwrap_or(Value::Null))
        .collect();
    let in_route_order = chapters.len() == ids.len()
        && chapters.iter().zip(ids).enumerate().all(|(at, (c, id))| {
            c.get("index").and_then(Value::as_u64) == u64::try_from(at).ok()
                && c.get("id").and_then(Value::as_str) == Some(id.as_str())
        });
    if !in_route_order {
        let first = |values: Vec<Value>| repr(&Value::Array(values.into_iter().take(3).collect()));
        return Err(Refused(format!(
            "{} is a run of another route: its chapters are {}..., {} of them, the route's \
             {}..., {}",
            run.display(),
            first(found.clone()),
            found.len(),
            first(ids.iter().cloned().map(Value::String).collect()),
            ids.len()
        )));
    }
    let saves = chapters
        .iter()
        .enumerate()
        .map(|(at, c)| {
            c.get("save")
                .and_then(Value::as_str)
                .map(PathBuf::from)
                .ok_or_else(|| Refused(format!("{}: chapter {at} names no save", run.display())))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let missing: Vec<Value> = saves
        .iter()
        .filter(|save| !save.is_file())
        .take(3)
        .map(|save| Value::String(save.display().to_string()))
        .collect();
    if !missing.is_empty() {
        return Err(Refused(format!(
            "the run's chapter saves are missing: {}",
            repr(&Value::Array(missing))
        )));
    }
    Ok(saves)
}

/// Everything one resume needs.
pub(super) struct Resumes<'a> {
    pub binary: &'a Path,
    pub route_path: &'a Path,
    pub route: &'a Route,
    /// Every chapter's save from the run, in route order.
    pub saves: &'a [PathBuf],
    pub out: &'a Path,
    pub pack: Option<&'a Path>,
}

impl Resumes<'_> {
    /// Return setup and status-write errors to the judge. A failed worker
    /// cannot vouch for any report or exit status already in its directory.
    pub fn run(&self, index: usize) -> (Duration, std::io::Result<()>) {
        let began = Instant::now();
        let result = self.start(index);
        (began.elapsed(), result)
    }

    fn start(&self, index: usize) -> std::io::Result<()> {
        let chapter = &self.route.chapters[index];
        let directory = chapter_save_dir(self.out, index, chapter);
        std::fs::create_dir(&directory)?;
        let previous = index - 1;
        let seed = chapter_save_file(&directory, previous, &self.route.chapters[previous]);
        if let Some(parent) = seed.parent() {
            std::fs::create_dir(parent)?;
        }
        copy_new(&self.saves[previous], &seed)?;
        let mut command = Command::new(self.binary);
        command
            .arg("run")
            .arg(self.route_path)
            .arg("--from-chapter")
            .arg(&chapter.id)
            .arg("--save-dir")
            .arg(&directory)
            .arg("--tape")
            .arg(directory.join("run.tape"))
            .arg("--report")
            .arg(directory.join("report.json"));
        if let Some(pack) = self.pack {
            command.arg("--pack").arg(pack);
        }
        let status = command
            .stdin(Stdio::null())
            .stdout(create_new(&directory.join("out.log"))?)
            .stderr(create_new(&directory.join("err.log"))?)
            .status()?;
        write_new(
            &directory.join("exit"),
            format!("{}\n", exit_code(status)).as_bytes(),
        )
    }
}

/// The exit status as a number: the code, or minus the signal that ended
/// the process.
fn exit_code(status: ExitStatus) -> i64 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;
        if let Some(signal) = status.signal() {
            return -i64::from(signal);
        }
    }
    status.code().map_or(-1, i64::from)
}

/// Runs `work(n)` for every `n` below `count` on up to `jobs` threads, and
/// hands each result to `each` on this thread in `n` order, as soon as it and
/// every result before it are done.
pub(super) fn in_order<T: Send>(
    jobs: NonZeroUsize,
    count: usize,
    work: impl Fn(usize) -> T + Sync,
    mut each: impl FnMut(usize, T),
) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let (send, receive) = mpsc::channel();
        for _ in 0..jobs.get().min(count) {
            let send = send.clone();
            let (next, work) = (&next, &work);
            scope.spawn(move || {
                loop {
                    let n = next.fetch_add(1, Ordering::Relaxed);
                    if n >= count || send.send((n, work(n))).is_err() {
                        break;
                    }
                }
            });
        }
        drop(send);
        let mut done: Vec<Option<T>> = std::iter::repeat_with(|| None).take(count).collect();
        let mut emitted = 0;
        for (n, result) in receive {
            done[n] = Some(result);
            while let Some(result) = done.get_mut(emitted).and_then(Option::take) {
                each(emitted, result);
                emitted += 1;
            }
        }
    });
}
