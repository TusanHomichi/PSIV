//! One event loop owns every child. Commands run concurrently across lanes,
//! serially within one lane. A nonzero exit is data. A driver error aborts all.

use super::{Plan, Step, counts::Counts, display_path, progress, seconds, supervise, utc};
use psiv_gate::procfs::{CPUINFO_PATH, LOADAVG_PATH, cpu_mhz, load_1m};
use psiv_gate::tree_rss::{CLOCK_INTERVAL_S, status_exit_code};
use serde::Serialize;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Serialize)]
struct Clock {
    mean: u64,
    min: u64,
    max: u64,
    samples: usize,
}

#[derive(Default)]
pub(super) struct Samples {
    clocks: Vec<f64>,
    load: Option<f64>,
}

impl Samples {
    pub(super) fn add(&mut self, clock: Option<f64>, load: Option<f64>) {
        self.clocks.extend(clock);
        self.load = self.load.into_iter().chain(load).reduce(f64::max);
    }

    fn clock(&self) -> Option<Clock> {
        let samples = self.clocks.len();
        let min = self.clocks.iter().copied().reduce(f64::min)?;
        let max = self.clocks.iter().copied().reduce(f64::max)?;
        Some(Clock {
            mean: (self.clocks.iter().sum::<f64>() / samples as f64).round_ties_even() as u64,
            min: min.round_ties_even() as u64,
            max: max.round_ties_even() as u64,
            samples,
        })
    }
}

pub(super) fn sample(samples: &mut Samples) -> io::Result<Duration> {
    samples.add(
        cpu_mhz(Path::new(CPUINFO_PATH)),
        load_1m(Path::new(LOADAVG_PATH)),
    );
    Ok(Duration::from_secs_f64(CLOCK_INTERVAL_S))
}

#[derive(Serialize)]
pub(super) struct Record {
    command: String,
    start_utc: String,
    end_utc: String,
    duration_s: f64,
    pub exit_code: i32,
    log: PathBuf,
    pub counts: Counts,
    lock_class: String,
    lane: usize,
    cpu_mhz: Option<Clock>,
    load_1m_max: Option<f64>,
}

impl Record {
    pub fn stem(&self) -> String {
        self.log.file_stem().unwrap().to_string_lossy().into_owned()
    }
}

fn slug(command: &str) -> String {
    command
        .split_whitespace()
        .skip_while(|word| word.contains('='))
        .filter(|word| !word.starts_with('-'))
        .take(2)
        .map(|word| word.replace('/', "-"))
        .collect::<Vec<_>>()
        .join("-")
}

struct Running {
    index: usize,
    child: Child,
    log: PathBuf,
    start_utc: String,
    started: Instant,
    samples: Samples,
    next_sample: Instant,
}

impl Running {
    fn spawn(
        index: usize,
        step: &Step,
        total: usize,
        root: &Path,
        dir: &Path,
        child_env: &BTreeMap<OsString, OsString>,
    ) -> io::Result<Self> {
        let number = index + 1;
        let log = dir.join(format!("{number:02}-{}.log", slug(&step.command)));
        progress(format_args!("[{number}/{total}] {}", step.command))?;
        let start_utc = utc();
        let started = Instant::now();
        let handle = File::create(&log)?;
        let mut cmd = Command::new("bash");
        cmd.current_dir(root)
            .args(["-c", &step.command])
            .stdout(handle.try_clone()?)
            .stderr(handle)
            .env_clear()
            .envs(child_env);
        let child = cmd.spawn()?;
        Ok(Self {
            index,
            child,
            log,
            start_utc,
            started,
            samples: Samples::default(),
            next_sample: started,
        })
    }

    fn finish(
        self,
        plan: &Plan,
        lane: usize,
        root: &Path,
        lock_class: &str,
        exit_code: i32,
    ) -> io::Result<Record> {
        let end_utc = utc();
        let duration_s = seconds(self.started);
        let step = &plan.steps[self.index];
        let counts = Counts::parse(&step.name, &fs::read(&self.log)?)?;
        let suffix = if counts.reported() {
            format!("; {counts}")
        } else {
            String::new()
        };
        progress(format_args!(
            "[{}/{}] exit {exit_code} in {duration_s:.1}s -> {}{suffix}",
            self.index + 1,
            plan.steps.len(),
            self.log.file_name().unwrap().to_string_lossy()
        ))?;
        Ok(Record {
            command: step.command.clone(),
            start_utc: self.start_utc,
            end_utc,
            duration_s,
            exit_code,
            log: display_path(&self.log, root),
            counts,
            lock_class: lock_class.into(),
            lane,
            cpu_mhz: self.samples.clock(),
            load_1m_max: self.samples.load,
        })
    }
}

// Also runs on unwinding. SIGTERM/INT/HUP merely set a flag, so no second
// signal can cut the reap short. Remember the first stop through cleanup.
struct Children;

impl Drop for Children {
    fn drop(&mut self) {
        supervise::stop_descendants();
    }
}

pub(super) fn run(
    plan: &Plan,
    root: &Path,
    dir: &Path,
    lock_class: &str,
    child_env: &BTreeMap<OsString, OsString>,
    mut take_sample: impl FnMut(&mut Samples) -> io::Result<Duration>,
) -> io::Result<Vec<Record>> {
    let _children = Children;
    let mut lanes: Vec<_> = plan
        .lanes
        .iter()
        .map(|lane| (lane.iter(), None::<Running>))
        .collect();
    let mut records = Vec::new();
    while records.len() < plan.steps.len() {
        let mut advanced = false;
        for (lane, (queue, running)) in lanes.iter_mut().enumerate() {
            supervise::check_stop()?;
            if running.is_none() {
                let Some(&index) = queue.next() else {
                    continue;
                };
                *running = Some(Running::spawn(
                    index,
                    &plan.steps[index],
                    plan.steps.len(),
                    root,
                    dir,
                    child_env,
                )?);
            }
            let job = running.as_mut().unwrap();
            if Instant::now() >= job.next_sample {
                let interval = take_sample(&mut job.samples)?;
                job.next_sample = Instant::now() + interval;
            }
            if let Some(status) = job.child.try_wait()? {
                let job = running.take().unwrap();
                records.push((
                    job.index,
                    job.finish(plan, lane, root, lock_class, status_exit_code(status))?,
                ));
                advanced = true;
            }
        }
        if !advanced {
            thread::sleep(Duration::from_millis(10));
        }
    }
    records.sort_by_key(|(index, _)| *index);
    Ok(records.into_iter().map(|(_, record)| record).collect())
}
