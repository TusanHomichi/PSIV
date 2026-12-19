//! Local discovery is optional. Invalid explicit inputs and unreadable or
//! mismatched oracle sets fail even outside a strict verification run.
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use serde_json::json;

use super::{CREDITS, Ending, HEIGHT, OracleFrame, PRESENTATION_FILE, Plan, Region, STAFF, WIDTH};

pub(super) const STAFF_ORACLE_ENV: &str = "PSIV_ENDING_STAFF_ORACLE_DIR";
pub(super) const CREDITS_ORACLE_ENV: &str = "PSIV_ENDING_CREDITS_ORACLE_DIR";

pub(super) fn require_oracle() -> bool {
    std::env::var("PSIV_REQUIRE_ORACLE")
        .ok()
        .is_some_and(|raw| {
            matches!(
                raw.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes"
            )
        })
}

pub(super) fn oracle_root() -> PathBuf {
    std::env::var_os("PSIV_ORACLE_ROOT")
        .filter(|value| !value.is_empty())
        .map_or_else(psiv_testkit::repo_root, PathBuf::from)
}

pub(super) fn resolve_runtime_pack(
    explicit: Option<&OsStr>,
    repo_root: &Path,
    require: bool,
    oracle_dirs: [Option<&OsStr>; 2],
) -> Result<Option<PathBuf>, String> {
    if let Some(raw) = explicit.filter(|value| !value.is_empty()) {
        let path = PathBuf::from(raw);
        if path.join(PRESENTATION_FILE).is_file() {
            return Ok(Some(path));
        }
        return Err(format!(
            "PSIV_RUNTIME_PACK={} is missing {PRESENTATION_FILE}",
            path.display()
        ));
    }
    let default = repo_root.join("runtime-pack");
    if default.join(PRESENTATION_FILE).is_file() {
        return Ok(Some(default));
    }
    if require || oracle_dirs.into_iter().flatten().any(|dir| !dir.is_empty()) {
        return Err(format!(
            "runtime pack ({PRESENTATION_FILE}) unavailable at {} for requested oracle comparison",
            default.display()
        ));
    }
    Ok(None)
}

fn latest_discovered_oracle(root: &Path, prefix: &str) -> Result<Option<PathBuf>, String> {
    let base = root.join("build").join(prefix);
    let entries = match std::fs::read_dir(&base) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("cannot inspect {}: {err}", base.display())),
    };
    let mut latest = None;
    for entry in entries {
        let run = entry.map_err(|err| err.to_string())?.path();
        let metadata = std::fs::metadata(&run)
            .map_err(|err| format!("cannot inspect {}: {err}", run.display()))?;
        if !metadata.is_dir() {
            continue;
        }
        let dir = run.join("oracle");
        if dir
            .try_exists()
            .map_err(|err| format!("{}: {err}", dir.display()))?
        {
            latest = latest.max(Some(dir));
        }
    }
    Ok(latest)
}

fn validate_oracle_dir(prefix: &str, directory: &Path) -> Result<(), String> {
    if !directory.is_dir() {
        return Err(format!(
            "{prefix} oracle directory does not exist: {}",
            directory.display()
        ));
    }
    let utf8 = directory
        .to_str()
        .ok_or_else(|| format!("{prefix} oracle path is not UTF-8: {}", directory.display()))?;
    let check = match prefix {
        "ending-staff" => STAFF.oracle_identity(directory),
        "ending-credits" => CREDITS.oracle_identity(directory),
        _ => Err(format!("unknown ending prefix: {prefix}")),
    };
    check.map_err(|err| format!("{prefix} oracle identity failed at {utf8}: {err}"))
}

pub(super) fn resolve_oracle_dir(
    prefix: &str,
    env_name: &str,
    explicit: Option<&OsStr>,
    oracle_root: &Path,
    require: bool,
) -> Result<Option<PathBuf>, String> {
    if let Some(raw) = explicit.filter(|value| !value.is_empty()) {
        let dir = PathBuf::from(raw);
        validate_oracle_dir(prefix, &dir)?;
        return Ok(Some(dir));
    }
    if let Some(discovered) = latest_discovered_oracle(oracle_root, prefix)? {
        validate_oracle_dir(prefix, &discovered)?;
        return Ok(Some(discovered));
    }
    if require {
        return Err(format!(
            "{prefix} oracle directory unavailable while PSIV_REQUIRE_ORACLE is set \
             (set {env_name} or supply {}/build/{prefix}/<stamp>/oracle)",
            oracle_root.display()
        ));
    }
    Ok(None)
}

fn check_plan<P: OracleFrame>(ending: &Ending<'static, P>, count: usize) {
    let raw = ending.plan();
    let rows = raw["pairs"].as_array().unwrap();
    assert_eq!(rows.len(), count);
    assert_eq!(rows.len(), ending.pairs.len());
    for (row, pair) in rows.iter().zip(ending.pairs) {
        assert_eq!(row["label"], pair.label());
        assert_eq!(row["frame"], pair.frame());
    }
    assert_eq!(raw["region"], json!(ending.region));
    assert_eq!(
        raw["negative_control"]["native_label"],
        ending.control_label
    );
    assert_eq!(
        raw["negative_control"]["oracle_frame"],
        ending.control_frame
    );
    let plan = Plan::load(ending);
    assert_eq!(plan.digests.len(), count);
    assert!(plan.digests.contains_key(&plan.control_frame));
}

#[test]
fn ending_compose_contract_and_path_resolution() {
    check_plan(&STAFF, 6);
    check_plan(&CREDITS, 8);
    let staff_pairs = STAFF.pairs;
    let staff_plan = Plan::load(&STAFF);
    assert_eq!(
        staff_plan.region,
        Region {
            x: 24,
            y: 64,
            width: 256,
            height: 88,
        }
    );

    let credits_plan = Plan::load(&CREDITS);
    assert_eq!(
        credits_plan.region,
        Region {
            x: 0,
            y: 0,
            width: WIDTH,
            height: HEIGHT,
        }
    );

    let scratch = psiv_testkit::scratch_dir("ending-compose-paths");
    assert_eq!(
        resolve_runtime_pack(None, scratch.path(), false, [None; 2]).unwrap(),
        None
    );
    assert!(resolve_runtime_pack(None, scratch.path(), true, [None; 2]).is_err());
    let selected = Some(scratch.path().as_os_str());
    for dirs in [[selected, None], [None, selected]] {
        assert!(resolve_runtime_pack(None, scratch.path(), false, dirs).is_err());
    }
    for (name, env) in [
        ("ending-staff", STAFF_ORACLE_ENV),
        ("ending-credits", CREDITS_ORACLE_ENV),
    ] {
        assert_eq!(
            resolve_oracle_dir(name, env, None, scratch.path(), false).unwrap(),
            None
        );
        let err = resolve_oracle_dir(name, env, None, scratch.path(), true).unwrap_err();
        assert!(err.contains(env), "{err}");
    }
    let missing = scratch.join("missing");
    assert!(
        resolve_runtime_pack(Some(missing.as_os_str()), scratch.path(), false, [None; 2]).is_err()
    );
    assert!(
        resolve_oracle_dir(
            "ending-staff",
            STAFF_ORACLE_ENV,
            Some(missing.as_os_str()),
            scratch.path(),
            false
        )
        .is_err()
    );
    let blocked = scratch.join("build/ending-credits");
    std::fs::create_dir_all(blocked.parent().unwrap()).unwrap();
    std::fs::write(&blocked, b"not a directory").unwrap();
    assert!(
        resolve_oracle_dir(
            "ending-credits",
            CREDITS_ORACLE_ENV,
            None,
            scratch.path(),
            false
        )
        .is_err(),
        "an unreadable source must not silently skip"
    );

    let tampered = scratch.join("tampered-oracle");
    std::fs::create_dir_all(&tampered).unwrap();
    for pair in staff_pairs {
        std::fs::write(
            tampered.join(format!("frame_{}.png", pair.frame())),
            b"wrong bytes",
        )
        .unwrap();
    }
    let err = resolve_oracle_dir(
        "ending-staff",
        STAFF_ORACLE_ENV,
        Some(tampered.as_os_str()),
        scratch.path(),
        false,
    )
    .unwrap_err();
    assert!(
        err.contains("oracle identity changed"),
        "expected pin rejection error, got: {err}"
    );

    // Discovered directories with tampered bytes must also fail, never skip.
    let discovered = scratch.join("build/ending-staff/20261213T000000Z/oracle");
    std::fs::create_dir_all(&discovered).unwrap();
    let stray = scratch.join("build/ending-staff/notes");
    std::fs::write(stray, b"not a run").unwrap();
    assert_eq!(
        latest_discovered_oracle(scratch.path(), "ending-staff").unwrap(),
        Some(discovered.clone())
    );
    for pair in staff_pairs {
        std::fs::write(
            discovered.join(format!("frame_{}.png", pair.frame())),
            b"wrong bytes",
        )
        .unwrap();
    }
    let err = resolve_oracle_dir(
        "ending-staff",
        STAFF_ORACLE_ENV,
        None,
        scratch.path(),
        false,
    )
    .unwrap_err();
    assert!(
        err.contains("oracle identity changed"),
        "expected discovered pin rejection error, got: {err}"
    );
}
