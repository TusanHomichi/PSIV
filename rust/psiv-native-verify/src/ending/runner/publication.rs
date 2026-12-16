//! Keep the receipt directory pinned through the last possible stop, including
//! a stop while the CLI prints a completed report.
use super::{BevyLaunch, EndingError, pretty_json_line};
use crate::certification::provenance::{publish_cancellable, quarantine_report, write_json_atomic};
use crate::driver::interruption_reason;
use same_file::Handle;
use serde_json::Value;
use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

const NAME: &str = "receipt.json";

/// Completed Ending verification outcome with its persisted artifacts.
#[derive(Debug, Clone, PartialEq)]
pub struct EndingOutcome {
    pub receipt: Value,
    pub receipt_path: PathBuf,
    pub comparisons_path: PathBuf,
    directory: Directory,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Directory {
    path: PathBuf,
    owner: Arc<Handle>,
}

fn interrupted(receipt: &mut Value, reason: String) {
    receipt["pass"] = Value::Bool(false);
    receipt["interrupted"] = Value::String(reason);
}

fn write_result(dir: &Path, receipt: &Value) -> Result<PathBuf, EndingError> {
    let payload = pretty_json_line(receipt)?;
    write_json_atomic(dir, NAME, &payload).map_err(EndingError::Runtime)
}

impl Directory {
    pub(super) fn pin(path: &Path) -> Result<Self, EndingError> {
        let handle = Handle::from_path(path).map_err(|error| {
            EndingError::Runtime(format!("cannot identify {}: {error}", path.display()))
        })?;
        let root = Self {
            path: path.to_owned(),
            owner: Arc::new(handle),
        };
        root.check()?;
        Ok(root)
    }

    pub(super) fn check(&self) -> Result<(), EndingError> {
        if fs::symlink_metadata(&self.path).is_ok_and(|m| m.is_dir())
            && Handle::from_path(&self.path).is_ok_and(|h| h == *self.owner)
        {
            return Ok(());
        }
        Err(EndingError::Runtime(format!(
            "ending receipt directory changed: {}",
            self.path.display()
        )))
    }

    pub(super) fn write_comparisons(&self, request: &Value) -> Result<PathBuf, EndingError> {
        let payload = pretty_json_line(request)?;
        self.check()?;
        write_json_atomic(&self.path, "comparisons.json", &payload).map_err(EndingError::Runtime)
    }

    fn withdraw_with(
        &self,
        quarantine: impl FnOnce(&Path, &str) -> Result<bool, String>,
    ) -> Result<(), EndingError> {
        self.check()?;
        let Err(quarantine_error) = quarantine(&self.path, NAME) else {
            return Ok(());
        };
        // A failed rewrite and a failed quarantine can have the same cause
        // (quota or inode exhaustion). Unlink only this run's invalid verdict,
        // without needing space for another directory.
        self.check()?;
        match fs::remove_file(self.path.join(NAME)) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(EndingError::Runtime(format!(
                "{quarantine_error}; could not unlink {NAME}: {error}"
            ))),
        }
    }

    // A previous verdict must lose authority even if a replacement cannot
    // be written. Never move a file in a directory substituted by the host.
    fn replace(
        &self,
        write: impl FnOnce() -> Result<PathBuf, EndingError>,
    ) -> Result<PathBuf, EndingError> {
        self.check()?;
        write().map_err(|error| {
            let removed = self.withdraw_with(quarantine_report);
            match removed {
                Ok(_) => error,
                Err(reason) => EndingError::Runtime(format!(
                    "{error}; cannot withdraw previous ending receipt: {reason}"
                )),
            }
        })
    }

    pub(super) fn publish(
        self,
        receipt: Value,
        comparisons_path: PathBuf,
        cancel: Option<&AtomicBool>,
        owner: Option<&mut BevyLaunch<'_>>,
    ) -> Result<EndingOutcome, EndingError> {
        self.publish_with(receipt, comparisons_path, cancel, owner, write_result)
    }

    fn publish_with(
        self,
        mut receipt: Value,
        comparisons_path: PathBuf,
        cancel: Option<&AtomicBool>,
        owner: Option<&mut BevyLaunch<'_>>,
        write: impl Fn(&Path, &Value) -> Result<PathBuf, EndingError>,
    ) -> Result<EndingOutcome, EndingError> {
        let written = Cell::new(false);
        let receipt_path = publish_cancellable(
            &mut receipt,
            || interruption_reason(cancel),
            interrupted,
            |report| {
                let save = || {
                    if let Some(live) = &owner {
                        live.check_destination()?;
                    }
                    write(&self.path, report)
                };
                if written.get() {
                    return self.replace(save);
                }
                self.check()?;
                let path = save()?;
                written.set(true);
                Ok(path)
            },
        )?;
        if let Some(live) = owner {
            live.mark_published();
        }
        if let Some(reason) = receipt["interrupted"].as_str() {
            return Err(EndingError::Interrupted(reason.to_owned()));
        }
        Ok(EndingOutcome {
            receipt,
            receipt_path,
            comparisons_path,
            directory: self,
        })
    }
}

impl EndingOutcome {
    /// A stop during cleanup or CLI output still invalidates the verdict.
    pub(in crate::ending) fn interrupt(&mut self, reason: String) -> Result<(), EndingError> {
        self.interrupt_with(reason, write_result)
    }

    fn interrupt_with(
        &mut self,
        reason: String,
        write: impl FnOnce(&Path, &Value) -> Result<PathBuf, EndingError>,
    ) -> Result<(), EndingError> {
        interrupted(&mut self.receipt, reason);
        self.directory
            .replace(|| write(&self.directory.path, &self.receipt))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ending::bevy::BevyHost;
    use serde_json::json;
    use std::sync::atomic::Ordering;

    fn synthetic_host(base: &Path) -> BevyHost {
        let host = BevyHost {
            program: base.join("host"),
            pack: base.join("pack"),
        };
        fs::create_dir(&host.pack).unwrap();
        fs::write(host.pack.join("manifest.json"), b"{}").unwrap();
        fs::write(&host.program, b"synthetic host").unwrap();
        host
    }

    fn error() -> EndingError {
        EndingError::Runtime("interrupted rewrite failed".into())
    }

    #[test]
    fn failed_interrupted_rewrite_withdraws_the_initial_passing_receipt() {
        for bevy in [false, true] {
            let tmp = psiv_testkit::scratch_dir("ending-stopped-rewrite");
            let base = tmp.path().canonicalize().unwrap();
            let dir = base.join("result");
            let host = synthetic_host(&base);
            let mut launch = if bevy {
                Some(BevyLaunch::prepare(&host, &dir, crate::scan::Scan::Complete).unwrap())
            } else {
                fs::create_dir(&dir).unwrap();
                None
            };
            let stopped = AtomicBool::new(false);
            let result = Directory::pin(&dir).unwrap().publish_with(
                json!({"pass": true}),
                dir.join("comparisons.json"),
                Some(&stopped),
                launch.as_mut(),
                |path, report| {
                    if report["pass"] == false {
                        return Err(error());
                    }
                    let file = write_result(path, report)?;
                    stopped.store(true, Ordering::Release);
                    Ok(file)
                },
            );
            assert_eq!(result.unwrap_err().to_string(), error().to_string());
            assert!(
                !dir.join(NAME).exists(),
                "stale pass remained authoritative"
            );
            assert!(dir.join("untrusted-0").join(NAME).is_file());
        }
    }

    #[test]
    fn an_interrupted_rewrite_with_a_missing_marker_retires_the_first_verdict() {
        let tmp = psiv_testkit::scratch_dir("ending-missing-marker");
        let base = tmp.path().canonicalize().unwrap();
        let host = synthetic_host(&base);
        let dir = base.join("result");
        let mut launch = BevyLaunch::prepare(&host, &dir, crate::scan::Scan::Complete).unwrap();
        let stop = AtomicBool::new(false);
        let result = Directory::pin(&dir).unwrap().publish_with(
            json!({"pass":true}),
            dir.join("comparisons.json"),
            Some(&stop),
            Some(&mut launch),
            |path, report| {
                assert_eq!(report["pass"], true);
                let result = write_result(path, report)?;
                fs::remove_dir(path.join(crate::certification::bevy::ReceiptClaim::MARKER))
                    .unwrap();
                stop.store(true, Ordering::Release);
                Ok(result)
            },
        );
        assert!(matches!(result, Err(EndingError::Runtime(_))));
        assert!(!dir.join(NAME).exists());
        assert!(dir.join("untrusted-0").join(NAME).is_file());
    }

    #[test]
    fn closing_a_bevy_claim_does_not_make_a_late_pass_authoritative() {
        let tmp = psiv_testkit::scratch_dir("ending-last-claim");
        let base = tmp.path().canonicalize().unwrap();
        let host = synthetic_host(&base);
        let dir = base.join("result");
        let mut launch = BevyLaunch::prepare(&host, &dir, crate::scan::Scan::Complete).unwrap();
        let mut completed = Directory::pin(&dir)
            .unwrap()
            .publish(
                json!({"pass":true}),
                dir.join("comparisons.json"),
                None,
                Some(&mut launch),
            )
            .unwrap();
        drop(launch);
        assert!(dir.join(NAME).is_file());
        assert!(
            !dir.join(crate::certification::bevy::ReceiptClaim::MARKER)
                .exists()
        );
        completed
            .interrupt_with("stop".into(), |_, _| Err(error()))
            .unwrap_err();
        assert!(!dir.join(NAME).exists());
    }

    #[test]
    fn late_stop_after_host_cleanup_retires_a_pass_even_when_rewriting_fails() {
        for fail in [true, false] {
            let tmp = psiv_testkit::scratch_dir("ending-stopped-output");
            let dir = tmp.path();
            let mut completed = Directory::pin(dir)
                .unwrap()
                .publish(
                    json!({"pass":true}),
                    dir.join("comparisons.json"),
                    None,
                    None,
                )
                .unwrap();
            let path = dir.join(NAME);
            assert!(path.is_file());
            if fail {
                completed
                    .interrupt_with("stop".into(), |_, _| Err(error()))
                    .unwrap_err();
                assert!(!path.exists());
                assert!(dir.join("untrusted-0").join(NAME).is_file());
            } else {
                completed.interrupt("stop".into()).unwrap();
                let saved: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
                assert_eq!(saved, json!({"pass": false, "interrupted":"stop"}));
            }
            assert_eq!(completed.receipt["pass"], false);
        }
    }

    #[test]
    fn a_full_disk_cannot_preserve_a_pass_by_refusing_the_quarantine_directory() {
        let tmp = psiv_testkit::scratch_dir("ending-no-space");
        let path = tmp.path();
        let directory = Directory::pin(path).unwrap();
        write_result(path, &json!({"pass":true})).unwrap();
        let no_space = |_: &Path, _: &str| Err("no space left".to_owned());
        directory.withdraw_with(no_space).unwrap();
        assert!(!path.join(NAME).exists());
        directory.withdraw_with(no_space).unwrap();
    }

    #[test]
    fn interrupted_rewrite_leaves_files_in_a_substituted_directory_alone() {
        let tmp = psiv_testkit::scratch_dir("ending-replaced-output");
        let dir = tmp.path().join("result");
        fs::create_dir(&dir).unwrap();
        let mut completed = Directory::pin(&dir)
            .unwrap()
            .publish(
                json!({"pass":true}),
                dir.join("comparisons.json"),
                None,
                None,
            )
            .unwrap();
        let error = completed
            .interrupt_with("stop".into(), |path, _| {
                fs::rename(path, tmp.path().join("original")).unwrap();
                fs::create_dir(path).unwrap();
                fs::write(path.join(NAME), b"unrelated").unwrap();
                Err(error())
            })
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("cannot withdraw previous ending receipt")
        );
        assert_eq!(fs::read(dir.join(NAME)).unwrap(), b"unrelated");
    }
}
