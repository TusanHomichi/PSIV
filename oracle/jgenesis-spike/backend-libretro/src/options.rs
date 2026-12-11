//! The pinned Genesis Plus GX options, checked against what the core declares.
//!
//! Same set and same refusal as `oracle/host/core_options.c`: a pinned key the
//! core does not declare, or a value outside the core's own list, stops the
//! run before a frame is emulated (the core `atoi()`s some values, so a wrong
//! one is otherwise silent).

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char};

use crate::abi::{CoreOptionValue, NUM_CORE_OPTION_VALUES_MAX};

pub const PINNED: &[(&str, &str)] = &[
    ("genesis_plus_gx_system_hw", "mega drive / genesis"),
    ("genesis_plus_gx_region_detect", "ntsc-u"),
    ("genesis_plus_gx_vdp_mode", "60hz"),
    ("genesis_plus_gx_overclock", "100"),
    ("genesis_plus_gx_force_dtack", "enabled"),
    ("genesis_plus_gx_addr_error", "enabled"),
    ("genesis_plus_gx_lock_on", "disabled"),
    ("genesis_plus_gx_add_on", "none"),
    ("genesis_plus_gx_no_sprite_limit", "disabled"),
    ("genesis_plus_gx_render", "single field"),
    ("genesis_plus_gx_frameskip", "disabled"),
    ("genesis_plus_gx_overscan", "disabled"),
];

#[derive(Debug, Default)]
pub struct Options {
    declared: HashMap<String, Vec<String>>,
    /// NUL-terminated pinned values handed to the core; they must outlive it.
    pinned: HashMap<String, CString>,
}

/// # Safety
///
/// `ptr` is null or a NUL-terminated string valid for the call.
unsafe fn string(ptr: *const c_char) -> Option<String> {
    (!ptr.is_null()).then(|| {
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    })
}

impl Options {
    pub fn new() -> Self {
        let pinned = PINNED
            .iter()
            .map(|&(k, v)| {
                (
                    k.to_string(),
                    CString::new(v).expect("pinned values have no NUL"),
                )
            })
            .collect();
        Self {
            declared: HashMap::new(),
            pinned,
        }
    }

    /// # Safety
    ///
    /// `key` and `values` come from a core option definition that is valid
    /// for this call.
    pub unsafe fn declare(
        &mut self,
        key: *const c_char,
        values: &[CoreOptionValue; NUM_CORE_OPTION_VALUES_MAX],
    ) {
        let Some(key) = (unsafe { string(key) }) else {
            return;
        };
        let values = values
            .iter()
            .map_while(|v| unsafe { string(v.value) })
            .collect();
        self.declared.insert(key, values);
    }

    /// The value the core reads for `key`, or null to leave its default.
    pub fn value(&self, key: &str) -> *const c_char {
        self.pinned
            .get(key)
            .map_or(std::ptr::null(), |v| v.as_ptr())
    }

    /// # Errors
    ///
    /// Every pinned option the core does not accept, one per line.
    pub fn validate(&self) -> Result<(), String> {
        if self.declared.is_empty() {
            return Err("core declared no options; cannot validate the pinned set".into());
        }
        let problems: Vec<String> = PINNED
            .iter()
            .filter_map(|&(key, value)| match self.declared.get(key) {
                None => Some(format!(
                    "pinned option '{key}' is not declared by this core"
                )),
                Some(values) if !values.iter().any(|v| v == value) => Some(format!(
                    "pinned option '{key}' value '{value}' is not one of {values:?}"
                )),
                Some(_) => None,
            })
            .collect();
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems.join("\n"))
        }
    }
}
