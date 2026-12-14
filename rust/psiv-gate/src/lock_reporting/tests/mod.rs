//! Shared deterministic test fixtures for `lock_reporting`.

mod channels;
mod diagnostics;
mod formatting;

use super::*;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub(super) const TEST_WAIT_TIMEOUT: Duration = Duration::from_secs(3);

/// Manual synchronization gate for deterministic multi-threaded tests.
#[derive(Default)]
pub(super) struct Gate {
    state: Mutex<bool>,
    condvar: Condvar,
}

impl Gate {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub(super) fn open(&self) {
        let mut ready = self.state.lock().unwrap();
        *ready = true;
        self.condvar.notify_all();
    }

    pub(super) fn is_open(&self) -> bool {
        *self.state.lock().unwrap()
    }

    pub(super) fn wait(&self, timeout: Duration) -> bool {
        let ready = self.state.lock().unwrap();
        if *ready {
            return true;
        }
        let (ready, _) = self
            .condvar
            .wait_timeout_while(ready, timeout, |open| !*open)
            .unwrap();
        *ready
    }
}

/// Deterministic monotonic clock whose current time only moves when tests
/// advance it.
pub(super) struct FakeClock {
    now: Mutex<Instant>,
}

impl FakeClock {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            now: Mutex::new(Instant::now()),
        })
    }

    pub(super) fn now(&self) -> Instant {
        *self.now.lock().unwrap()
    }

    pub(super) fn advance(&self, delta: Duration) -> Instant {
        let mut guard = self.now.lock().unwrap();
        *guard += delta;
        *guard
    }
}

pub(super) struct StubObserver {
    pub(super) owners: Mutex<Result<Vec<LockOwner>, String>>,
    pub(super) metadata: Mutex<HashMap<u32, ProcessMetadata>>,
    pub(super) seen_policies: Mutex<Vec<OwnerReadPolicy>>,
    pub(super) metadata_gate: Option<(Arc<Gate>, Arc<Gate>)>,
}

impl StubObserver {
    pub(super) fn with_owners(owners: Vec<LockOwner>) -> Self {
        Self {
            owners: Mutex::new(Ok(owners)),
            metadata: Mutex::new(HashMap::new()),
            seen_policies: Mutex::new(Vec::new()),
            metadata_gate: None,
        }
    }

    pub(super) fn failing(message: &str) -> Self {
        Self {
            owners: Mutex::new(Err(message.to_owned())),
            metadata: Mutex::new(HashMap::new()),
            seen_policies: Mutex::new(Vec::new()),
            metadata_gate: None,
        }
    }

    pub(super) fn insert_metadata(&self, pid: u32, meta: ProcessMetadata) {
        self.metadata.lock().unwrap().insert(pid, meta);
    }
}

impl HolderObserver for StubObserver {
    type Error = String;

    fn lock_owners(
        &self,
        _lock: &Path,
        policy: OwnerReadPolicy,
    ) -> Result<Vec<LockOwner>, Self::Error> {
        self.seen_policies.lock().unwrap().push(policy);
        self.owners.lock().unwrap().clone()
    }

    fn process_metadata(&self, pid: u32) -> ProcessMetadata {
        if let Some((entered, release)) = &self.metadata_gate {
            entered.open();
            let _ = release.wait(TEST_WAIT_TIMEOUT);
        }
        self.metadata
            .lock()
            .unwrap()
            .get(&pid)
            .cloned()
            .unwrap_or_else(ProcessMetadata::absent)
    }
}
