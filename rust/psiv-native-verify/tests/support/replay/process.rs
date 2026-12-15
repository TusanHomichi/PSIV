//! Clean up supervised children and detached processes if a signal test panics.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process};

pub(crate) struct ChildCleanupGuard(Option<Child>);

impl ChildCleanupGuard {
    pub(crate) fn new(child: Child) -> Self {
        Self(Some(child))
    }

    pub(crate) fn child_mut(&mut self) -> &mut Child {
        self.0.as_mut().expect("active child")
    }

    pub(crate) fn take(&mut self) -> Child {
        self.0.take().expect("active child")
    }
}

impl Drop for ChildCleanupGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take()
            && child.try_wait().ok().flatten().is_none()
        {
            if let Ok(raw) = i32::try_from(child.id())
                && let Some(pid) = Pid::from_raw(raw)
            {
                let _ = kill_process(pid, Signal::TERM);
            }
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                if child.try_wait().ok().flatten().is_some() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

pub(crate) struct PidFilesCleanupGuard {
    files: Vec<PathBuf>,
    armed: bool,
}

impl PidFilesCleanupGuard {
    pub(crate) fn new(files: Vec<PathBuf>) -> Self {
        Self { files, armed: true }
    }

    pub(crate) fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PidFilesCleanupGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        for path in &self.files {
            if let Ok(text) = fs::read_to_string(path)
                && let Ok(pid) = text.trim().parse::<u32>()
                && let Ok(raw) = i32::try_from(pid)
                && let Some(pid) = Pid::from_raw(raw)
            {
                let _ = kill_process(pid, Signal::KILL);
            }
        }
    }
}

pub(crate) fn read_pid_file(path: &Path) -> u32 {
    fs::read_to_string(path)
        .unwrap_or_else(|err| panic!("read pid file {}: {err}", path.display()))
        .trim()
        .parse()
        .unwrap_or_else(|err| panic!("parse pid file {}: {err}", path.display()))
}

/// Keep the reader connected without making space for the child to write.
pub(crate) fn full_pipe() -> (std::io::PipeReader, std::io::PipeWriter) {
    use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
    use rustix::io::{Errno, write};

    let (reader, writer) = std::io::pipe().expect("stdout pipe");
    let flags = fcntl_getfl(&writer).unwrap();
    fcntl_setfl(&writer, flags | OFlags::NONBLOCK).unwrap();
    loop {
        match write(&writer, &[0; 4096]) {
            Ok(0) => panic!("zero length write"),
            Ok(_) | Err(Errno::INTR) => {}
            Err(Errno::AGAIN) => break,
            Err(error) => panic!("fill stdout: {error}"),
        }
    }
    fcntl_setfl(&writer, flags).unwrap();
    (reader, writer)
}
