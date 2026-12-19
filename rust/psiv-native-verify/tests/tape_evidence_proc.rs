//! Synthetic integration tests for `host_power` observation
//! (`psiv_native_verify::tape::evidence`, `#887`).
//!
//! Old Python test mapping (`tests/test_verify_native_tape.py`):
//! - `NativeTapeHostPower::test_host_power_reads_supplies_the_cpu_cap_and_the_load`
//!   -> [`host_power_reads_supplies_the_cpu_cap_and_the_load`]

use std::fs;
use std::path::Path;

use psiv_native_verify::tape::evidence::host_power_at;

fn write_text(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, content).expect("write synthetic proc/sys file");
}

/// Maps `NativeTapeHostPower::test_host_power_reads_supplies_the_cpu_cap_and_the_load`.
#[test]
fn host_power_reads_supplies_the_cpu_cap_and_the_load() {
    let scratch = psiv_testkit::scratch_dir("te-host-power");
    let sys = scratch.join("sys");
    let proc = scratch.join("proc");

    write_text(&sys.join("class/power_supply/AC/type"), "Mains\n");
    write_text(&sys.join("class/power_supply/AC/online"), "1\n");
    write_text(
        &sys.join("devices/system/cpu/cpu0/cpufreq/bios_limit"),
        "2300000\n",
    );
    write_text(&proc.join("loadavg"), "2.68 2.41 2.31 3/912 130360\n");

    let power = host_power_at(&sys, &proc);
    assert_eq!(
        power.power_supply["AC"].supply_type.as_deref(),
        Some("Mains")
    );
    assert_eq!(power.power_supply["AC"].online.as_deref(), Some("1"));
    assert_eq!(power.power_supply["AC"].status, None);
    assert_eq!(power.cpu0_bios_limit_khz.as_deref(), Some("2300000"));
    assert_eq!(power.cpu0_scaling_max_freq_khz, None);
    assert_eq!(power.cpu0_cpuinfo_max_freq_khz, None);
    assert_eq!(
        power.loadavg.as_deref(),
        Some("2.68 2.41 2.31 3/912 130360")
    );

    // Serde projection keeps `type` key name and explicit `null` for absent fields.
    let projected = serde_json::to_value(&power).expect("serialize HostPower");
    assert_eq!(projected["power_supply"]["AC"]["type"], "Mains");
    assert_eq!(projected["power_supply"]["AC"]["online"], "1");
    assert!(projected["power_supply"]["AC"]["status"].is_null());
    assert_eq!(projected["cpu0_bios_limit_khz"], "2300000");
    assert!(projected["cpu0_scaling_max_freq_khz"].is_null());
    assert!(projected["cpu0_cpuinfo_max_freq_khz"].is_null());
    assert_eq!(projected["loadavg"], "2.68 2.41 2.31 3/912 130360");
}

#[test]
fn host_power_sorts_supplies_follows_sysfs_symlinks_and_handles_missing_roots() {
    let scratch = psiv_testkit::scratch_dir("te-host-power-extra");
    let sys = scratch.join("sys");
    let proc = scratch.join("proc");

    // Absent roots degrade cleanly to empty supplies and nulls.
    let missing = host_power_at(&sys, &proc);
    assert!(missing.power_supply.is_empty());
    assert_eq!(missing.loadavg, None);

    // Real sysfs uses symlinks inside /sys/class/power_supply/.
    let real_bat = sys.join("devices/platform/BAT0");
    write_text(&real_bat.join("type"), "Battery\n");
    write_text(&real_bat.join("status"), "Discharging\n");
    write_text(&sys.join("class/power_supply/AC/type"), "Mains\n");
    write_text(
        &sys.join("devices/system/cpu/cpu0/cpufreq/scaling_max_freq"),
        "3200000\n",
    );
    write_text(
        &sys.join("devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq"),
        "4500000\n",
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real_bat, sys.join("class/power_supply/BAT0"))
        .expect("symlink sysfs BAT0");

    let power = host_power_at(&sys, &proc);
    #[cfg(unix)]
    {
        assert_eq!(
            power
                .power_supply
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["AC", "BAT0"]
        );
        assert_eq!(
            power.power_supply["BAT0"].status.as_deref(),
            Some("Discharging")
        );
    }
    assert_eq!(power.cpu0_scaling_max_freq_khz.as_deref(), Some("3200000"));
    assert_eq!(power.cpu0_cpuinfo_max_freq_khz.as_deref(), Some("4500000"));
}
