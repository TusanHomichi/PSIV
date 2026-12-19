//! Grant needs, cap validation, slot/unit/class-file acquisition, and RAII
//! grants.

use super::AdmissionError;
use super::config::{
    CLASS_FILE_KIND, ConfigError, LockClass, MAX_CLASS_UNITS, MainLockMode, NO_BUDGET,
    ResourceKind, numbered_path, parse_numbered_index,
};
use super::flock::{
    open_existing_rw, open_or_create_rw, overwrite_from_zero, read_header_bytes,
    try_lock_exclusive, try_lock_mode,
};
use std::fmt;
use std::fs::{self, File};
use std::io;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

/// Another holder holds a capture slot or budget unit with a different cap or
/// index `>= cap`, so sharing the lock could exceed the machine cap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotCapMismatch {
    pub lock: PathBuf,
    pub kind: ResourceKind,
    pub index: String,
    pub theirs: String,
    pub ours: usize,
}

impl fmt::Display for SlotCapMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "heavy lock {}: {} {} is held by a process with {}={}, this one has {}; every process must use the same value",
            self.lock.display(),
            self.kind.display_name(),
            self.index,
            self.kind.env_name(),
            self.theirs,
            self.ours,
        )
    }
}

impl std::error::Error for SlotCapMismatch {}

/// What one grant takes beside the main lock file: `slots` capture slot files out
/// of `cap`, and `units` budget unit files out of `budget` (or one class file
/// when `budget` is `None` and `lock_class` is shared).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Need {
    pub lock_class: LockClass,
    pub slots: usize,
    pub cap: usize,
    pub units: usize,
    pub budget: Option<usize>,
}

impl Need {
    /// Compute resource counts for `lock_class`.
    #[must_use]
    pub const fn of(
        lock_class: LockClass,
        slots: usize,
        cap: usize,
        budget: Option<usize>,
    ) -> Self {
        if lock_class.is_exclusive() {
            return Self {
                lock_class,
                slots: 0,
                cap,
                units: 0,
                budget,
            };
        }
        let slots = match lock_class {
            LockClass::Capture => slots,
            _ => 0,
        };
        let units = match (budget, lock_class.units_per_holder()) {
            (Some(_), Some(per_holder)) => match lock_class {
                LockClass::Capture => per_holder.saturating_mul(slots),
                _ => per_holder,
            },
            _ => 0,
        };
        Self {
            lock_class,
            slots,
            cap,
            units,
            budget,
        }
    }

    /// Validate `cap`, `slots`, and `budget` invariants before constructing a
    /// [`Need`].
    pub fn validated(
        lock_class: LockClass,
        slots: usize,
        cap: usize,
        budget: Option<usize>,
    ) -> Result<Self, ConfigError> {
        if cap < 1 {
            return Err(ConfigError::InvalidCaptureSlots(cap.to_string()));
        }
        if let Some(budget_units) = budget
            && budget_units < MAX_CLASS_UNITS
        {
            return Err(ConfigError::InvalidLockUnits(budget_units.to_string()));
        }
        if lock_class == LockClass::Capture && !(1..=cap).contains(&slots) {
            return Err(ConfigError::SlotsOutOfRange {
                requested: slots,
                cap,
            });
        }
        let need = Self::of(lock_class, slots, cap, budget);
        if let Some(budget_units) = budget
            && need.units > budget_units
        {
            return Err(ConfigError::UnitsExceedBudget {
                lock_class,
                slots,
                units: need.units,
                budget: budget_units,
            });
        }
        Ok(need)
    }

    /// Flock mode required on the main lock file.
    #[must_use]
    pub const fn main_lock_mode(&self) -> MainLockMode {
        self.lock_class.main_lock_mode()
    }

    /// Slot count exposed by a granted hold (`cap` for `exclusive`, `slots` for
    /// `capture`, `0` for other shared classes).
    #[must_use]
    pub const fn granted_slots(&self) -> usize {
        match self.lock_class {
            LockClass::Exclusive => self.cap,
            LockClass::Capture => self.slots,
            _ => 0,
        }
    }

    /// Non-blocking all-or-none acquisition of every slot and unit (or class)
    /// file needed beside the main lock.
    pub fn take(&self, lock: &Path) -> Result<Option<TakenResources>, AdmissionError> {
        self.take_with(lock, take_files)
    }

    pub(super) fn take_with<F>(
        &self,
        lock: &Path,
        mut take_family: F,
    ) -> Result<Option<TakenResources>, AdmissionError>
    where
        F: FnMut(
            &Path,
            ResourceKind,
            usize,
            usize,
            Option<LockClass>,
        ) -> Result<Option<Vec<File>>, AdmissionError>,
    {
        let Some(slots) = take_family(lock, ResourceKind::CaptureSlot, self.slots, self.cap, None)?
        else {
            return Ok(None);
        };
        if let Some(budget) = self.budget {
            let Some(units) = take_family(
                lock,
                ResourceKind::BudgetUnit,
                self.units,
                budget,
                Some(self.lock_class),
            )?
            else {
                // Dropping `slots` closes every slot descriptor immediately.
                return Ok(None);
            };
            Ok(Some(TakenResources {
                slots,
                units,
                class_file: None,
            }))
        } else if self.lock_class.is_exclusive() {
            Ok(Some(TakenResources {
                slots,
                units: Vec::new(),
                class_file: None,
            }))
        } else {
            let class_file = take_class_file(lock, self.lock_class)?;
            Ok(Some(TakenResources {
                slots,
                units: Vec::new(),
                class_file: Some(class_file),
            }))
        }
    }
}

/// Slot, unit, or class-file handles acquired by [`Need::take`].
#[derive(Debug)]
pub struct TakenResources {
    slots: Vec<File>,
    units: Vec<File>,
    class_file: Option<File>,
}

impl TakenResources {
    /// Held `<lock>.captureN` handles.
    #[must_use]
    pub fn slots(&self) -> &[File] {
        &self.slots
    }

    /// Held `<lock>.unitN` handles.
    #[must_use]
    pub fn units(&self) -> &[File] {
        &self.units
    }

    /// Held `<lock>.classN` handle (present only for no-budget shared holds).
    #[must_use]
    pub fn class_file(&self) -> Option<&File> {
        self.class_file.as_ref()
    }

    /// Total number of auxiliary resource descriptors held.
    #[must_use]
    pub fn len(&self) -> usize {
        self.slots.len() + self.units.len() + usize::from(self.class_file.is_some())
    }

    /// Whether zero auxiliary resource descriptors are held (true for
    /// `exclusive`).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Consume into a flat list of held descriptors (`slots`, then `units` or
    /// `class_file`).
    #[must_use]
    pub fn into_files(mut self) -> Vec<File> {
        let mut files = Vec::with_capacity(self.len());
        files.append(&mut self.slots);
        files.append(&mut self.units);
        if let Some(class_file) = self.class_file.take() {
            files.push(class_file);
        }
        files
    }
}

/// Active admission grant owning the main lock descriptor and every slot, unit,
/// or class descriptor it took.
///
/// Dropping the grant releases auxiliary slot/unit/class descriptors before the
/// main lock descriptor so newly woken waiters observe freed resources.
#[derive(Debug)]
pub struct Grant {
    lock_path: PathBuf,
    lock_class: LockClass,
    granted_slots: usize,
    units_held: usize,
    // Declared before `main` so Rust drops resource files before closing `main`.
    resources: TakenResources,
    main: File,
}

impl Grant {
    /// Combine an already-locked `main` descriptor from a queue head with the
    /// resources acquired by [`Need::take`].
    #[must_use]
    pub fn from_head(
        lock_path: PathBuf,
        need: &Need,
        main: File,
        resources: TakenResources,
    ) -> Self {
        Self {
            lock_path,
            lock_class: need.lock_class,
            granted_slots: need.granted_slots(),
            units_held: need.units,
            resources,
            main,
        }
    }

    /// Release every descriptor owned by this grant.
    pub fn release(self) {
        drop(self);
    }

    /// Lock file path that was granted.
    #[must_use]
    pub fn lock_path(&self) -> &Path {
        &self.lock_path
    }

    /// Lock class of this grant.
    #[must_use]
    pub const fn lock_class(&self) -> LockClass {
        self.lock_class
    }

    /// Granted capture slots (`cap` for `exclusive`, requested `slots` for
    /// `capture`, `0` otherwise).
    #[must_use]
    pub const fn granted_slots(&self) -> usize {
        self.granted_slots
    }

    /// Budget units held by this grant (`0` for `exclusive` or no-budget).
    #[must_use]
    pub const fn units(&self) -> usize {
        self.units_held
    }

    /// Main lock file descriptor.
    #[must_use]
    pub fn main_file(&self) -> &File {
        &self.main
    }

    /// Auxiliary slot, unit, or class descriptors.
    #[must_use]
    pub fn resources(&self) -> &TakenResources {
        &self.resources
    }

    /// All held descriptors in `[main, *slots, *units_or_class]` order.
    #[must_use]
    pub fn files(&self) -> Vec<&File> {
        let mut out = Vec::with_capacity(1 + self.resources.len());
        out.push(&self.main);
        out.extend(self.resources.slots.iter());
        out.extend(self.resources.units.iter());
        if let Some(class_file) = self.resources.class_file.as_ref() {
            out.push(class_file);
        }
        out
    }

    /// Consume the grant into its held [`File`] handles in
    /// `[main, *slots, *units_or_class]` order (for exec inheritance).
    #[must_use]
    pub fn into_files(self) -> Vec<File> {
        let mut out = Vec::with_capacity(1 + self.resources.len());
        out.push(self.main);
        out.extend(self.resources.into_files());
        out
    }

    /// Consume the grant into [`OwnedFd`] handles in
    /// `[main, *slots, *units_or_class]` order.
    #[must_use]
    pub fn into_owned_fds(self) -> Vec<OwnedFd> {
        self.into_files().into_iter().map(OwnedFd::from).collect()
    }
}

/// Fail with [`AdmissionError::CapMismatch`] when any held `<lock>.<kind>N`
/// file records a cap other than `cap` or sits at an index `>= cap`.
pub fn check_cap(lock: &Path, kind: ResourceKind, cap: usize) -> Result<(), AdmissionError> {
    let parent = lock
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let lock_name = lock.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("lock path has no filename: {}", lock.display()),
        )
    })?;
    let read_dir = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err.into()),
    };
    for dir_entry in read_dir {
        let dir_entry = match dir_entry {
            Ok(entry) => entry,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err.into()),
        };
        let file_name = dir_entry.file_name();
        let Some(index_str) = parse_numbered_index(lock_name, kind.kind_name(), &file_name) else {
            continue;
        };
        let path = dir_entry.path();
        let file = match open_existing_rw(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err.into()),
        };
        if !try_lock_exclusive(&file)? {
            let bytes = read_header_bytes(&file)?;
            let text = String::from_utf8_lossy(&bytes);
            let recorded = text.split_whitespace().next().unwrap_or("");
            let recorded_is_decimal =
                !recorded.is_empty() && recorded.bytes().all(|b| b.is_ascii_digit());
            let index_out_of_cap = index_str
                .parse::<usize>()
                .ok()
                .is_none_or(|index| index >= cap);
            let recorded_differs =
                recorded_is_decimal && recorded.parse::<usize>().ok() != Some(cap);
            if index_out_of_cap || recorded_differs {
                let theirs = if recorded_is_decimal {
                    recorded.to_owned()
                } else {
                    format!("above {cap}")
                };
                return Err(AdmissionError::CapMismatch(SlotCapMismatch {
                    lock: lock.to_path_buf(),
                    kind,
                    index: index_str.to_owned(),
                    theirs,
                    ours: cap,
                }));
            }
        }
    }
    Ok(())
}

/// Non-blocking all-or-none acquisition of `count` free `<lock>.<kind>N` files
/// (`N < cap`), recording `cap` (and optional `label`) in each taken file.
pub fn take_files(
    lock: &Path,
    kind: ResourceKind,
    count: usize,
    cap: usize,
    label: Option<LockClass>,
) -> Result<Option<Vec<File>>, AdmissionError> {
    if count == 0 {
        return Ok(Some(Vec::new()));
    }
    check_cap(lock, kind, cap)?;
    let payload = match label {
        Some(lock_class) => format!("{cap} {}", lock_class.as_str()),
        None => cap.to_string(),
    };
    let mut held = Vec::with_capacity(count);
    for index in 0..cap {
        if held.len() == count {
            break;
        }
        let path = numbered_path(lock, kind.kind_name(), index);
        let file = open_or_create_rw(&path)?;
        if !try_lock_exclusive(&file)? {
            continue;
        }
        overwrite_from_zero(&file, payload.as_bytes())?;
        held.push(file);
    }
    if held.len() == count {
        Ok(Some(held))
    } else {
        // Dropping `held` releases every tentatively acquired descriptor.
        Ok(None)
    }
}

/// Non-blocking acquisition of the first free `<lock>.classN` file for a
/// no-budget shared holder, recording `none <lock_class>`.
pub fn take_class_file(lock: &Path, lock_class: LockClass) -> io::Result<File> {
    let payload = format!("{NO_BUDGET} {}", lock_class.as_str());
    for index in 0usize.. {
        let path = numbered_path(lock, CLASS_FILE_KIND, index);
        let file = open_or_create_rw(&path)?;
        if !try_lock_exclusive(&file)? {
            continue;
        }
        overwrite_from_zero(&file, payload.as_bytes())?;
        return Ok(file);
    }
    Err(io::Error::other("exhausted class file indices"))
}

/// Non-blocking all-or-none attempt to acquire `lock` in `need`'s class along
/// with its slots and units or class file.
pub fn try_grant(lock: &Path, need: &Need) -> Result<Option<Grant>, AdmissionError> {
    try_grant_with(lock, need, take_files)
}

pub(super) fn try_grant_with<F>(
    lock: &Path,
    need: &Need,
    take_family: F,
) -> Result<Option<Grant>, AdmissionError>
where
    F: FnMut(
        &Path,
        ResourceKind,
        usize,
        usize,
        Option<LockClass>,
    ) -> Result<Option<Vec<File>>, AdmissionError>,
{
    let main = open_or_create_rw(lock)?;
    if !try_lock_mode(&main, need.main_lock_mode())? {
        return Ok(None);
    }
    let Some(resources) = need.take_with(lock, take_family)? else {
        // Dropping `main` releases the main lock descriptor immediately.
        return Ok(None);
    };
    Ok(Some(Grant::from_head(
        lock.to_path_buf(),
        need,
        main,
        resources,
    )))
}
