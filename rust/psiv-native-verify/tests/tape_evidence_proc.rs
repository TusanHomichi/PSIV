//! Synthetic integration tests for `/proc` extension-mapping probes and
//! `host_power` observation (`psiv_native_verify::tape::evidence`, `#887`).
//!
//! Old Python test mapping (`tests/test_verify_native_tape.py`):
//! - `NativeTapeHostPower::test_host_power_reads_supplies_the_cpu_cap_and_the_load`
//!   -> [`host_power_reads_supplies_the_cpu_cap_and_the_load`]
//! - `NativeTapeReceiptRss::test_negative_control_godot_mapping_the_checkout_library_fails`
//!   -> [`negative_control_godot_mapping_checkout_library_fails`]
//! - `NativeTapeReceiptRss::test_negative_control_a_godot_never_seen_mapping_its_library_fails`
//!   -> [`negative_control_godot_never_seen_mapping_library_fails`]

use std::fs;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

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

// These cases join simulated /proc mappings to actual POSIX file identities.
#[cfg(unix)]
mod mappings {
    use super::*;
    use psiv_native_verify::tape::evidence::{
        FileIdentity, MappedExtension, file_identity, format_utc_iso, mapped_extension_at,
        mapped_extension_in_process_tree_at, mapped_library_matches_preflight,
        parse_mapped_extension_from_maps,
    };

    #[test]
    fn mapped_extension_walks_process_tree_and_joins_preflight_across_bind_mounts() {
        let scratch = psiv_testkit::scratch_dir("te-proc-tree");
        let proc = scratch.join("proc");
        let lib = scratch.join("run-root/rust/target/debug/libpsiv_godot.so");
        write_text(&lib, "extension bytes");
        let preflight = file_identity(&lib).expect("preflight extension identity");

        // Parent pid 100 (xvfb-run) spawns child pid 200 (godot) via task/100/children.
        write_text(
            &proc.join("100/maps"),
            "55a00000-55a01000 r-xp 00000000 08:01 111 /usr/bin/sh\n",
        );
        write_text(&proc.join("100/task/100/children"), "200\n");
        write_text(
            &proc.join("200/maps"),
            &format!(
                "7f000000-7f001000 r-xp 00000000 fe:99 {}   {}\n",
                preflight.inode, preflight.path
            ),
        );

        // Direct lookup on parent misses; process-tree walk finds child 200.
        assert!(mapped_extension_at(&proc, 100, Path::new(&preflight.path)).is_none());
        let observed = mapped_extension_in_process_tree_at(&proc, 100, Path::new(&preflight.path))
            .expect("found in child pid 200");
        assert_eq!(observed.pid, 200);
        assert_eq!(observed.path, preflight.path);
        assert_eq!(observed.inode, preflight.inode);
        assert_eq!(observed.device_in_proc_maps, "fe:99");
        assert_eq!(observed.segment, "7f000000-7f001000");
        assert!(observed.observed_at_utc.ends_with("+00:00"));

        // Bind-mount device number differs from stat.st_dev; path + inode join still succeeds.
        assert!(mapped_library_matches_preflight(
            Some(&observed),
            &preflight
        ));

        // Serde projection preserves exact Python keys.
        let projected = serde_json::to_value(&observed).expect("serialize MappedExtension");
        let keys: Vec<&str> = projected
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            vec![
                "device_in_proc_maps",
                "inode",
                "observed_at_utc",
                "path",
                "pid",
                "segment"
            ]
        );
    }

    /// Maps `NativeTapeReceiptRss::test_negative_control_godot_mapping_the_checkout_library_fails`.
    #[test]
    fn negative_control_godot_mapping_checkout_library_fails() {
        let scratch = psiv_testkit::scratch_dir("te-proc-checkout");
        let run_root_lib = scratch.join("run-root/rust/target/debug/libpsiv_godot.so");
        let checkout_lib = scratch.join("checkout/rust/target/debug/libpsiv_godot.so");
        write_text(&run_root_lib, "extension");
        write_text(&checkout_lib, "extension");
        let preflight = file_identity(&run_root_lib).expect("run-root identity");
        let checkout_id = file_identity(&checkout_lib).expect("checkout identity");

        let maps = format!(
            "7f100000-7f102000 r-xp 00000000 08:01 {} {}\n",
            checkout_id.inode, checkout_id.path
        );
        // Searching for run_root_lib does not match checkout_lib in /proc/maps.
        assert!(
            parse_mapped_extension_from_maps(
                42,
                &maps,
                Path::new(&preflight.path),
                "2026-12-14T00:00:00.000000+00:00".to_owned()
            )
            .is_none()
        );
        // Even if an observation records checkout_lib, preflight join rejects it.
        let wrong_obs = parse_mapped_extension_from_maps(
            42,
            &maps,
            Path::new(&checkout_id.path),
            "2026-12-14T00:00:00.000000+00:00".to_owned(),
        )
        .expect("parsed checkout mapping");
        assert!(!mapped_library_matches_preflight(
            Some(&wrong_obs),
            &preflight
        ));
    }

    /// Maps `NativeTapeReceiptRss::test_negative_control_a_godot_never_seen_mapping_its_library_fails`.
    #[test]
    fn negative_control_godot_never_seen_mapping_library_fails() {
        let scratch = psiv_testkit::scratch_dir("te-proc-unseen");
        let proc = scratch.join("proc");
        let lib = scratch.join("libpsiv_godot.so");
        write_text(&lib, "extension");
        let preflight = file_identity(&lib).expect("preflight");

        assert!(
            mapped_extension_in_process_tree_at(&proc, 999, Path::new(&preflight.path)).is_none()
        );
        assert!(!mapped_library_matches_preflight(None, &preflight));
    }

    #[test]
    fn proc_probe_negative_controls_reject_deleted_replaced_cyclic_and_malformed_entries() {
        let scratch = psiv_testkit::scratch_dir("te-proc-neg");
        let proc = scratch.join("proc");
        let lib_with_spaces = scratch.join("dir with spaces/libpsiv_godot.so");
        write_text(&lib_with_spaces, "extension");
        let preflight = file_identity(&lib_with_spaces).expect("preflight");

        // 1. Deleted mapping (` (deleted)`) fails closed.
        let deleted_maps = format!(
            "7f000000-7f001000 r-xp 00000000 08:01 {} {} (deleted)\n",
            preflight.inode, preflight.path
        );
        assert!(
            parse_mapped_extension_from_maps(
                10,
                &deleted_maps,
                Path::new(&preflight.path),
                "2026-12-14T00:00:00.000000+00:00".to_owned()
            )
            .is_none()
        );

        // 2. Malformed lines (too few fields, non-numeric inode) are skipped safely;
        //    valid path containing spaces still matches via maxsplit=5 semantics.
        let mixed_maps = format!(
            "too-short\n\
         7f000000-7f001000 r-xp 00000000 08:01\n\
         7f000000-7f001000 r-xp 00000000 08:01 notaninode {}\n\
         7f200000-7f201000 r-xp 00000000 08:01 {}   {}\n",
            preflight.path, preflight.inode, preflight.path
        );
        let parsed = parse_mapped_extension_from_maps(
            10,
            &mixed_maps,
            Path::new(&preflight.path),
            "2026-12-14T00:00:00.000000+00:00".to_owned(),
        )
        .expect("matched path with spaces");
        assert_eq!(parsed.path, preflight.path);
        assert_eq!(parsed.inode, preflight.inode);

        // 3. Same path with mutated inode fails preflight join.
        let wrong_inode = MappedExtension {
            inode: preflight.inode.wrapping_add(1),
            ..parsed
        };
        assert!(!mapped_library_matches_preflight(
            Some(&wrong_inode),
            &preflight
        ));

        // 4. Cyclic process tree and garbage child tokens terminate without looping or panicking.
        write_text(&proc.join("10/maps"), "");
        write_text(&proc.join("10/task/10/children"), "20 bogus -5\n");
        write_text(&proc.join("20/maps"), "");
        write_text(&proc.join("20/task/20/children"), "10 20\n");
        assert!(
            mapped_extension_in_process_tree_at(&proc, 10, Path::new(&preflight.path)).is_none()
        );

        // 5. Non-leader thread spawning Godot child is still discovered.
        write_text(&proc.join("10/task/11/children"), "30\n");
        write_text(
            &proc.join("30/maps"),
            &format!(
                "7f300000-7f301000 r-xp 00000000 08:01 {} {}\n",
                preflight.inode, preflight.path
            ),
        );
        let found = mapped_extension_in_process_tree_at(&proc, 10, Path::new(&preflight.path))
            .expect("found via sibling thread");
        assert_eq!(found.pid, 30);

        // 6. format_utc_iso reuses provenance::utc_stamp and emits ISO-8601 UTC.
        assert_eq!(
            format_utc_iso(UNIX_EPOCH + Duration::new(0, 123_456_000)),
            "1970-01-01T00:00:00.123456+00:00"
        );

        // 7. Identical path on different FileIdentity inode is rejected.
        let stale_preflight = FileIdentity {
            inode: preflight.inode.wrapping_add(7),
            ..preflight
        };
        assert!(!mapped_library_matches_preflight(
            Some(&found),
            &stale_preflight
        ));
    }
}
