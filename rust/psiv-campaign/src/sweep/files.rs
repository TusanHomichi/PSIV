//! Prepare a whole run beside the destination before retiring any prior run.

use std::fs::{self, File};
use std::io::{self, Error, ErrorKind};
use std::path::Path;
use std::process::{Child, Command};

use serde_json::Value;

use super::{Args, ROUTE};

fn refused(message: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidInput, message.into())
}

fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), target)?;
        } else {
            return Err(refused(format!(
                "link or special file in seed: {}",
                entry.path().display()
            )));
        }
    }
    Ok(())
}

fn check_seed(out: &Path, seed: &Path, previous: &str) -> io::Result<()> {
    let source = seed.join(previous);
    let save = source.join("slot_1.sram");
    if !seed.symlink_metadata().is_ok_and(|m| m.is_dir())
        || !source.symlink_metadata().is_ok_and(|m| m.is_dir())
        || !save.symlink_metadata().is_ok_and(|m| m.is_file())
    {
        return Err(refused(format!(
            "the seed has no save {} in a plain directory",
            save.display()
        )));
    }
    // Check both directions, including aliases through a parent link and
    // destinations that would create a new directory inside the seed.
    let seed = seed.canonicalize()?;
    for ancestor in out.ancestors() {
        let path = if ancestor.as_os_str().is_empty() {
            Path::new(".")
        } else {
            ancestor
        };
        match path.canonicalize() {
            Ok(existing) => {
                if existing.starts_with(&seed) || (ancestor == out && seed.starts_with(existing)) {
                    return Err(refused("the run directory and seed overlap"));
                }
                break;
            }
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn check_target(out: &Path, args: &Args, command: &Command) -> io::Result<bool> {
    match out.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
        Ok(meta) if !meta.is_dir() => {
            return Err(refused(format!(
                "{} is a link or not a directory",
                out.display()
            )));
        }
        Ok(_) => {}
    }
    if fs::read_dir(out)?.next().transpose()?.is_some() && args.one("replace").is_none() {
        return Err(refused(format!(
            "{} holds an earlier run (--replace removes it)",
            out.display()
        )));
    }
    let dir = out.canonicalize()?;
    if dir.parent() != Some(out.parent().unwrap().canonicalize()?.as_path()) {
        return Err(refused(format!(
            "{} resolves outside the output root",
            out.display()
        )));
    }
    // The child inherits pack selection from the environment when --pack
    // is absent. Resolve it exactly as the run command does.
    let pack = crate::pack_dir(args);
    for input in [
        Path::new(args.one("route").unwrap_or(ROUTE)),
        Path::new(command.get_program()),
        &pack,
    ] {
        if input.canonicalize().is_ok_and(|p| p.starts_with(&dir)) {
            return Err(refused(format!(
                "replacing {} would remove input {}",
                out.display(),
                input.display()
            )));
        }
    }
    Ok(true)
}

// Windows can refuse a directory rename while files inside it are open.
// Open the logs only after publishing the directory. Owning the command here
// also closes both handles before a failed launch rolls the directory back.
fn spawn(out: &Path, mut command: Command) -> io::Result<Child> {
    command
        .stdout(File::create_new(out.join("out.log"))?)
        .stderr(File::create_new(out.join("err.log"))?);
    command.spawn().map_err(|e| {
        Error::other(format!(
            "cannot run {}: {e}",
            Path::new(command.get_program()).display()
        ))
    })
}

pub(super) fn launch(
    out: &Path,
    route: &Value,
    seed: Option<(&Path, &str)>,
    args: &Args,
    command: Command,
) -> io::Result<Child> {
    let existing = check_target(out, args, &command)?;
    if let Some((seed, previous)) = seed {
        check_seed(out, seed, previous)?;
    }

    // A space keeps the scratch name outside the set of valid run names.
    // Exclusive creation means we never reuse or clean up someone else's tree.
    let root = out.parent().unwrap();
    fs::create_dir_all(root)?;
    let scratch = root.join(format!(".sweep {}", std::process::id()));
    fs::create_dir(&scratch)?;
    let stage = scratch.join("new");
    let old = scratch.join("old");
    let result = (|| {
        fs::create_dir(&stage)?;
        if let Some((seed, previous)) = seed {
            copy_tree(&seed.join(previous), &stage.join(previous))?;
        }
        fs::write(stage.join("route.json"), format!("{route:#}\n"))?;
        if existing {
            fs::rename(out, &old)?;
        }
        let start = fs::rename(&stage, out).and_then(|()| match spawn(out, command) {
            Ok(child) => Ok(child),
            Err(error) => {
                fs::rename(out, &stage)?;
                Err(error)
            }
        });
        if existing && start.is_err() {
            fs::rename(&old, out).map_err(|e| {
                Error::other(format!(
                    "cannot restore {}: {e}; earlier run kept at {}",
                    out.display(),
                    old.display()
                ))
            })?;
        }
        start
    })();
    // Never remove a backup we couldn't restore.
    if (result.is_ok() || !old.try_exists()?)
        && let Err(e) = fs::remove_dir_all(&scratch)
    {
        // A runner that has already started still needs to be waited on.
        eprintln!("sweep: cannot clean up {}: {e}", scratch.display());
    }
    result
}
