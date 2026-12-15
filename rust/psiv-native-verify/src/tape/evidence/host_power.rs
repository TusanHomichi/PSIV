//! Host power, CPU clock cap, and load-average observation for RSS receipts.
//!
//! These diagnostics describe the environment during replay.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// One entry under `/sys/class/power_supply/<name>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerSupply {
    #[serde(rename = "type")]
    pub supply_type: Option<String>,
    pub online: Option<String>,
    pub status: Option<String>,
}

/// Host power supplies, CPU0 frequency caps, and `/proc/loadavg` snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostPower {
    pub power_supply: BTreeMap<String, PowerSupply>,
    pub loadavg: Option<String>,
    pub cpu0_bios_limit_khz: Option<String>,
    pub cpu0_scaling_max_freq_khz: Option<String>,
    pub cpu0_cpuinfo_max_freq_khz: Option<String>,
}

/// Observe the host's `/sys` and `/proc`.
#[must_use]
pub fn host_power() -> HostPower {
    host_power_at(Path::new("/sys"), Path::new("/proc"))
}

/// Observe power supplies, CPU0 frequency caps, and load average under
/// `sys_root` and `proc_root`. Missing or unreadable files record `None`
/// (serialized as JSON `null`).
#[must_use]
pub fn host_power_at(sys_root: &Path, proc_root: &Path) -> HostPower {
    let mut power_supply = BTreeMap::new();
    let supply_dir = sys_root.join("class/power_supply");
    if let Ok(entries) = fs::read_dir(&supply_dir) {
        let mut names = Vec::new();
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str() {
                names.push((name.to_owned(), entry.path()));
            }
        }
        names.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, path) in names {
            power_supply.insert(
                name,
                PowerSupply {
                    supply_type: read_trimmed(&path.join("type")),
                    online: read_trimmed(&path.join("online")),
                    status: read_trimmed(&path.join("status")),
                },
            );
        }
    }
    let cpufreq = sys_root.join("devices/system/cpu/cpu0/cpufreq");
    HostPower {
        power_supply,
        loadavg: read_trimmed(&proc_root.join("loadavg")),
        cpu0_bios_limit_khz: read_trimmed(&cpufreq.join("bios_limit")),
        cpu0_scaling_max_freq_khz: read_trimmed(&cpufreq.join("scaling_max_freq")),
        cpu0_cpuinfo_max_freq_khz: read_trimmed(&cpufreq.join("cpuinfo_max_freq")),
    }
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_owned())
}
