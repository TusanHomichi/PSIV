//! Capture and check Tyler's grave through the current oracle host.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use psiv_compare::tyler_grave::measure;
use psiv_oracle::host_binary::{
    DEFAULT_CORE_REL, DEFAULT_RAM_MAP_REL, FrameDumpRequest, HostBinary, HostBinaryError,
    HostConfig, HostInvocation, RamPatchSpec,
};
use serde_json::json;

const USAGE: &str = "tyler-grave [--output DIR] [--log CSV]";
const FRAMES: [u64; 7] = [7199, 7200, 7208, 7213, 7218, 7268, 7330];
const PATCHES: [&str; 10] = [
    "7000:FFFFEC28:0120",
    "7000:FFFFEC2A:0000",
    "7000:FFFFEC4E:02",
    "7000:FFFFEF00:0008",
    "7000:FFFFF406:0130",
    "7000:FFFFF408:01B0",
    "7000:FFFFF40A:00010203",
    "7200:FFFFF110:08",
    "7200:FFFFECA8:0044",
    "7200:FFFFEC20:000C",
];

fn build_capture_invocation(
    root: &Path,
    rom: &Path,
    log: &Path,
    output: &Path,
    host: &HostBinary,
) -> Result<HostInvocation, HostBinaryError> {
    let ram_patches = PATCHES
        .iter()
        .map(RamPatchSpec::parse)
        .collect::<Result<Vec<_>, _>>()?;
    host.prepare_frame_dump(&FrameDumpRequest {
        core: root.join(DEFAULT_CORE_REL),
        rom: rom.to_path_buf(),
        ram_map: root.join(DEFAULT_RAM_MAP_REL),
        tape: root.join("oracle/tapes/28_meeting_rika_retail_probe.tape"),
        out_csv: log.to_path_buf(),
        frames: FRAMES.to_vec(),
        dump_frames_dir: output.join("frames"),
        ram_patches,
        groups: Some("core,objects,camera,pos,flagbytes".to_owned()),
        rng_trace: None,
    })
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    let mut output = root.join("build/tyler-grave");
    let mut retained = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--output" => output = PathBuf::from(args.next().ok_or("--output needs a directory")?),
            "--log" => retained = Some(PathBuf::from(args.next().ok_or("--log needs a CSV path")?)),
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(());
            }
            _ => return Err(format!("unknown option {arg}; {USAGE}").into()),
        }
    }
    let output = std::path::absolute(output)?;
    std::fs::create_dir_all(&output)?;
    let log = std::path::absolute(
        retained
            .clone()
            .unwrap_or_else(|| output.join("oracle.csv")),
    )?;
    let rom = root.join("Phantasy Star IV (USA).md");
    let mut command = None;
    if retained.is_none() {
        let host = HostConfig::for_repo(&root).ensure()?;
        let invocation = build_capture_invocation(&root, &rom, &log, &output, &host)?;
        let status = invocation.to_command().current_dir(&root).status()?;
        if !status.success() {
            return Err(format!("oracle capture failed: {status}").into());
        }
        let mut recorded = Vec::with_capacity(1 + invocation.args().len());
        recorded.push(invocation.program().to_string_lossy().into_owned());
        recorded.extend(
            invocation
                .args()
                .iter()
                .map(|arg| arg.to_string_lossy().into_owned()),
        );
        command = Some(recorded);
    }
    let log_bytes = std::fs::read(&log)?;
    let measurement = measure(std::str::from_utf8(&log_bytes)?)?;
    let mut receipt = json!({"measurement":measurement,"command":command,
        "log_sha256":psiv_pack::rom::sha256(&log_bytes)});
    if rom.is_file() {
        receipt["rom_sha256"] = json!(kit_oracle::sha256_reader(File::open(rom)?)?);
    }
    std::fs::write(
        output.join("receipt.json"),
        format!("{}\n", serde_json::to_string_pretty(&receipt)?),
    )?;
    println!("{}", receipt["measurement"]);
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("tyler-grave: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use psiv_oracle::host_binary::{RebuildPolicy, SOURCES, source_fingerprint};

    #[test]
    fn tyler_grave_builds_host_invocation_via_psiv_oracle_library() {
        use std::os::unix::fs::PermissionsExt;

        let dir = psiv_testkit::scratch_dir("tyler-grave-host");
        let host_dir = dir.join("oracle/host");
        std::fs::create_dir_all(&host_dir).expect("mkdir host");
        for name in SOURCES {
            std::fs::write(host_dir.join(name), format!("/* {name} */\n")).expect("write c");
        }
        let fp = source_fingerprint(&host_dir).expect("fingerprint");
        let binary = dir.join("oracle/bin/psiv_oracle");
        std::fs::create_dir_all(binary.parent().expect("parent")).expect("mkdir bin");
        std::fs::write(&binary, format!("#!/bin/sh\nprintf '%s\\n' '{fp}'\n"))
            .expect("write stub host");
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755))
            .expect("chmod stub host");
        let host = HostConfig::for_repo(dir.path())
            .with_rebuild(RebuildPolicy::Refuse)
            .ensure()
            .expect("ensure via psiv-oracle library");
        assert_eq!(host.path(), binary);
        assert_eq!(host.build_id(), &fp);

        let inv = build_capture_invocation(
            dir.path(),
            &dir.join("synthetic-rom"),
            &dir.join("out/oracle.csv"),
            &dir.join("out"),
            &host,
        )
        .expect("build capture invocation");
        assert_eq!(inv.program(), binary);
        let args: Vec<String> = inv
            .args()
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.contains(&"core,objects,camera,pos,flagbytes".to_owned()));
        assert!(args.contains(&"7199,7200,7208,7213,7218,7268,7330".to_owned()));
        assert_eq!(
            args.iter()
                .filter(|arg| arg.as_str() == "--ram-patch")
                .count(),
            PATCHES.len()
        );
    }
}
