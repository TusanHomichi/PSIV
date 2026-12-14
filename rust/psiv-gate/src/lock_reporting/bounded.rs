//! Deadline-bounded diagnostic publication under wedged observers or blocked
//! output streams.

use super::STATUS_PENDING_NOTICE;
use std::io::{self, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Outcome of publishing a bounded diagnostic report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundedOutputStatus {
    /// The observer finished in time and its complete output was published.
    Complete,
    /// The observer exceeded its deadline; the pending notice was published
    /// instead of partial output.
    Pending,
    /// The output sink stayed blocked past its write deadline.
    OutputBlocked,
}

/// Outcome of one bounded write attempt through [`BoundedWriter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteStatus {
    /// Bytes were written and flushed within the deadline.
    Written,
    /// The underlying sink remained blocked past the deadline; no unbounded
    /// queue or extra threads were created.
    TimedOut,
    /// The writer was already closed.
    Closed,
}

struct WriterState {
    pending: Option<(u64, Vec<u8>)>,
    busy: bool,
    closed: bool,
    exited: bool,
    last_result: Option<(u64, io::Result<()>)>,
    next_id: u64,
    handle: Option<JoinHandle<()>>,
}

struct WriterShared {
    state: Mutex<WriterState>,
    condvar: Condvar,
}

/// Single-worker bounded writer that protects callers from a blocked output
/// stream (for example a stalled pipe or unresponsive terminal).
///
/// Only one background thread and one pending slot exist per writer, so
/// repeated writes while the sink is blocked stay bounded in both memory and
/// thread count. Dropping closes without blocking on a wedged sink.
pub struct BoundedWriter {
    shared: Arc<WriterShared>,
}

impl BoundedWriter {
    /// Wrap an owned `Write` sink in a single-worker bounded writer.
    #[must_use]
    pub fn new<W>(writer: W) -> Self
    where
        W: Write + Send + 'static,
    {
        let shared = Arc::new(WriterShared {
            state: Mutex::new(WriterState {
                pending: None,
                busy: false,
                closed: false,
                exited: false,
                last_result: None,
                next_id: 0,
                handle: None,
            }),
            condvar: Condvar::new(),
        });
        let worker_shared = Arc::clone(&shared);
        match thread::Builder::new()
            .name("psiv-lock-out".to_owned())
            .spawn(move || writer_loop(writer, &worker_shared))
        {
            Ok(handle) => {
                let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                state.handle = Some(handle);
            }
            Err(_) => {
                let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                state.closed = true;
                state.exited = true;
            }
        }
        Self { shared }
    }

    /// Write and flush `bytes` within `timeout`.
    ///
    /// Returns `Ok(WriteStatus::TimedOut)` if a previous write is still wedged
    /// or if this write does not finish before `timeout`. Propagates underlying
    /// `io::Error`s (such as `BrokenPipe`) when they occur within the deadline.
    pub fn write_bounded(&self, bytes: &[u8], timeout: Duration) -> io::Result<WriteStatus> {
        let deadline = Instant::now() + timeout;
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        while !state.closed && (state.busy || state.pending.is_some()) {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Ok(WriteStatus::TimedOut);
            };
            let (next, waited) = self
                .shared
                .condvar
                .wait_timeout(state, remaining)
                .unwrap_or_else(|e| e.into_inner());
            state = next;
            if waited.timed_out() && (state.busy || state.pending.is_some()) {
                return Ok(WriteStatus::TimedOut);
            }
        }
        if state.closed {
            return Ok(WriteStatus::Closed);
        }

        let id = state.next_id;
        state.next_id = state.next_id.wrapping_add(1);
        state.pending = Some((id, bytes.to_vec()));
        state.busy = true;
        self.shared.condvar.notify_all();

        loop {
            if let Some((done_id, _)) = state.last_result.as_ref()
                && *done_id == id
            {
                let (_, res) = state.last_result.take().expect("checked Some above");
                return res.map(|()| WriteStatus::Written);
            }
            if state.exited {
                return Ok(WriteStatus::Closed);
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Ok(WriteStatus::TimedOut);
            };
            let (next, waited) = self
                .shared
                .condvar
                .wait_timeout(state, remaining)
                .unwrap_or_else(|e| e.into_inner());
            state = next;
            if waited.timed_out()
                && !state
                    .last_result
                    .as_ref()
                    .is_some_and(|(done_id, _)| *done_id == id)
            {
                return Ok(WriteStatus::TimedOut);
            }
        }
    }

    /// Write a single line followed by `\n` and flush within `timeout`.
    pub fn write_line_bounded(&self, line: &str, timeout: Duration) -> io::Result<WriteStatus> {
        let mut payload = Vec::with_capacity(line.len() + 1);
        payload.extend_from_slice(line.as_bytes());
        payload.push(b'\n');
        self.write_bounded(&payload, timeout)
    }

    /// Mark the writer closed without waiting for a wedged write.
    pub fn close(&self) {
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        state.closed = true;
        self.shared.condvar.notify_all();
    }

    /// Close the writer and wait up to `timeout` for its worker thread to exit.
    /// Returns `true` if the worker exited and was joined within `timeout`.
    #[must_use]
    pub fn close_and_wait(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let handle = {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            state.closed = true;
            self.shared.condvar.notify_all();
            while !state.exited {
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    return false;
                };
                let (next, waited) = self
                    .shared
                    .condvar
                    .wait_timeout(state, remaining)
                    .unwrap_or_else(|e| e.into_inner());
                state = next;
                if waited.timed_out() && !state.exited {
                    return false;
                }
            }
            state.handle.take()
        };
        if let Some(handle) = handle {
            let _ = handle.join();
        }
        true
    }
}

impl Drop for BoundedWriter {
    fn drop(&mut self) {
        self.close();
    }
}

fn writer_loop<W: Write>(mut writer: W, shared: &WriterShared) {
    loop {
        let (id, payload) = {
            let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            while state.pending.is_none() && !state.closed {
                state = shared
                    .condvar
                    .wait(state)
                    .unwrap_or_else(|e| e.into_inner());
            }
            match state.pending.take() {
                Some(item) => item,
                None => {
                    state.exited = true;
                    shared.condvar.notify_all();
                    return;
                }
            }
        };

        let outcome = catch_unwind(AssertUnwindSafe(|| {
            writer.write_all(&payload)?;
            writer.flush()
        }));

        let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        match outcome {
            Ok(result) => {
                state.last_result = Some((id, result));
                state.busy = false;
                shared.condvar.notify_all();
            }
            Err(_) => {
                state.last_result = Some((id, Err(io::Error::other("diagnostic writer panicked"))));
                state.busy = false;
                state.closed = true;
                state.exited = true;
                shared.condvar.notify_all();
                return;
            }
        }
    }
}

enum ProduceOutcome {
    Complete(Vec<u8>),
    Pending,
}

fn run_producer<F>(produce: F, timeout: Duration) -> io::Result<ProduceOutcome>
where
    F: FnOnce(&mut Vec<u8>, &AtomicBool) -> io::Result<()> + Send + 'static,
{
    let stopped = Arc::new(AtomicBool::new(false));
    let worker_stopped = Arc::clone(&stopped);
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("psiv-lock-status".to_owned())
        .spawn(move || {
            let result = match catch_unwind(AssertUnwindSafe(move || {
                let mut buffer = Vec::new();
                produce(&mut buffer, &worker_stopped)?;
                Ok(buffer)
            })) {
                Ok(outcome) => outcome,
                Err(_) => Err(io::Error::other("diagnostic producer panicked")),
            };
            let _ = tx.send(result);
        })?;

    match rx.recv_timeout(timeout) {
        Ok(Ok(buffer)) => Ok(ProduceOutcome::Complete(buffer)),
        Ok(Err(error)) => Err(error),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            stopped.store(true, Ordering::Release);
            Ok(ProduceOutcome::Pending)
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            Err(io::Error::other("diagnostic producer disconnected"))
        }
    }
}

/// Publish a complete diagnostic census or an explicit pending notice within
/// `timeout`, never publishing partial output.
///
/// Supplies a cooperative `stopped` flag to `produce` so a timed-out
/// diagnostic scan can stop early.
pub fn bounded_output<F, W>(
    produce: F,
    out: &mut W,
    timeout: Duration,
) -> io::Result<BoundedOutputStatus>
where
    F: FnOnce(&mut Vec<u8>, &AtomicBool) -> io::Result<()> + Send + 'static,
    W: Write + ?Sized,
{
    match run_producer(produce, timeout)? {
        ProduceOutcome::Complete(buffer) => {
            out.write_all(&buffer)?;
            out.flush()?;
            Ok(BoundedOutputStatus::Complete)
        }
        ProduceOutcome::Pending => {
            // Partial output is not a complete census. Do not publish it as one.
            writeln!(out, "{STATUS_PENDING_NOTICE}")?;
            out.flush()?;
            Ok(BoundedOutputStatus::Pending)
        }
    }
}

/// Like [`bounded_output`], while also bounding the output write itself via a
/// [`BoundedWriter`] so neither a wedged observer nor a blocked sink can hang
/// the caller.
pub fn bounded_output_to_writer<F>(
    produce: F,
    out: &BoundedWriter,
    scan_timeout: Duration,
    write_timeout: Duration,
) -> io::Result<BoundedOutputStatus>
where
    F: FnOnce(&mut Vec<u8>, &AtomicBool) -> io::Result<()> + Send + 'static,
{
    let (status, payload) = match run_producer(produce, scan_timeout)? {
        ProduceOutcome::Complete(buffer) => (BoundedOutputStatus::Complete, buffer),
        ProduceOutcome::Pending => (
            BoundedOutputStatus::Pending,
            format!("{STATUS_PENDING_NOTICE}\n").into_bytes(),
        ),
    };
    match out.write_bounded(&payload, write_timeout)? {
        WriteStatus::Written => Ok(status),
        WriteStatus::TimedOut | WriteStatus::Closed => Ok(BoundedOutputStatus::OutputBlocked),
    }
}
