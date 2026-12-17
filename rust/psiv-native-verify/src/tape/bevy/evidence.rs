//! Independently verify the host's files after its entire process tree exits.

use std::{collections::BTreeMap, path::Path};

use psiv_data::capture::{BevyAdapterReceipt, CaptureReceipt};
use psiv_data::tape_replay::TapeReplayReport;
use serde::{Deserialize, Serialize};

use super::{Directories, graphics, inputs::Inputs};
use crate::scan::Scan;
use crate::tape::evidence::{FileIdentity, source_identity_for_run};

pub(super) fn digest(value: &impl Serialize, scan: Scan<'_>) -> Result<String, String> {
    scan.check()?;
    let bytes = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    scan.sha256_bytes(&bytes)
}

/// Record a compact digest of every pack entry and tracked/dirty source,
/// retaining the Git revision and manifest digest separately for lookup.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Identity {
    pub(crate) host: FileIdentity,
    verifier: FileIdentity,
    pub(crate) head: String,
    source_sha256: String,
    pub(crate) pack_manifest_sha256: String,
    pub(crate) pack_sha256: String,
}

impl Identity {
    pub fn collect(
        root: &Path,
        verifier: &Path,
        host: &Path,
        pack: &Path,
        out: &Path,
        scan: Scan<'_>,
    ) -> Result<Self, String> {
        let host = scan.file_identity(host)?;
        let verifier = scan.file_identity(verifier)?;
        let source = source_identity_for_run(root, Some(out), scan)?;
        let pack = scan.pack_fingerprint(pack)?;
        Ok(Self {
            host,
            verifier,
            source_sha256: digest(&source, scan)?,
            head: source.head,
            pack_sha256: digest(&pack, scan)?,
            pack_manifest_sha256: pack.manifest_sha256,
        })
    }

    pub fn compare(&self, after: &Self, errors: &mut Vec<String>) {
        if self.host != after.host {
            errors.push("Bevy host changed during replay".into());
        }
        if self.verifier != after.verifier {
            errors.push("verifier changed during replay".into());
        }
        if self.source_sha256 != after.source_sha256 {
            errors.push("checkout sources changed during replay".into());
        }
        if self.pack_sha256 != after.pack_sha256 {
            errors.push("runtime pack changed during replay".into());
        }
    }
}

pub(super) fn check_inputs(inputs: &Inputs, errors: &mut Vec<String>, scan: Scan<'_>) {
    for (name, expected) in &inputs.files {
        match scan.file_identity(Path::new(&expected.path)) {
            Ok(id) if id == *expected => {}
            Ok(_) => errors.push(format!("{name} changed during replay")),
            Err(error) => errors.push(format!("cannot verify {name}: {error}")),
        }
    }
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Artifact {
    bytes: usize,
    pub(super) sha256: String,
}

impl Artifact {
    pub(super) fn new(bytes: &[u8], scan: Scan<'_>) -> Result<Self, String> {
        Ok(Self {
            bytes: bytes.len(),
            sha256: scan.sha256_bytes(bytes)?,
        })
    }

    pub(super) fn matches(&self, file: &FileIdentity) -> bool {
        self.bytes as u64 == file.size && self.sha256 == file.sha256
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Evidence {
    pub(super) files: BTreeMap<String, Artifact>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) graphics: Option<CaptureReceipt<BevyAdapterReceipt>>,
    #[serde(skip)]
    captures_requested: bool,
    #[serde(skip)]
    shots: Option<graphics::Shots>,
    #[serde(skip)]
    pub(super) report: Option<TapeReplayReport>,
    pub(super) frames_consumed: Option<u64>,
    endpoint: Option<String>,
    pub(super) ordinary_save_acknowledged: bool,
}

impl Evidence {
    fn read(&mut self, scan: Scan<'_>, root: &Path, name: &str) -> Result<Vec<u8>, String> {
        let bytes = scan.read_artifact(&root.join(name), name)?;
        self.files
            .insert(name.to_owned(), Artifact::new(&bytes, scan)?);
        Ok(bytes)
    }

    pub fn verify(
        &mut self,
        dirs: &Directories,
        inputs: &Inputs,
        request: &[u8],
        scan: Scan<'_>,
    ) -> Result<(), String> {
        self.captures_requested = inputs
            .expected
            .observations
            .iter()
            .any(|observation| observation.capture == Some(true));
        dirs.check_all()?;
        let root = &dirs.out.path;
        if self.read(scan, root, "request.json")? != request {
            return Err("the replay request changed during execution".into());
        }
        let bytes = self.read(scan, root, "native/native.json")?;
        let report = TapeReplayReport::from_bytes(&bytes)
            .map_err(|error| format!("invalid native replay report: {error}"))?;
        self.frames_consumed = report.frames_consumed;
        self.endpoint.clone_from(&report.endpoint_line);
        self.ordinary_save_acknowledged = report.ordinary_save_acknowledged();
        let verdict = self.check_report(&report, root, dirs, inputs, scan);
        // Keep typed observations on failure for chapter diagnostics. The
        // caller must still require the independent file and process checks.
        self.report = Some(report);
        verdict
    }

    pub(super) fn sha(&self, name: &str) -> Option<&str> {
        self.files
            .get(name)
            .map(|artifact| artifact.sha256.as_str())
    }

    pub(super) fn recheck(&self, dirs: &Directories, scan: Scan<'_>) -> Result<(), String> {
        dirs.check_all()?;
        if let Some(shots) = &self.shots {
            shots.check(scan)?;
        } else if !self.captures_requested {
            graphics::require_absent(&dirs.native.path)?;
        }
        for (name, artifact) in &self.files {
            let bytes = scan.read_artifact(&dirs.out.path.join(name), name)?;
            if bytes.len() != artifact.bytes || scan.sha256_bytes(&bytes)? != artifact.sha256 {
                return Err(format!("replay artifact {name} changed after verification"));
            }
        }
        for item in std::fs::read_dir(&dirs.saves.path).map_err(|e| e.to_string())? {
            scan.check()?;
            let entry = item.map_err(|e| e.to_string())?;
            if !self
                .files
                .contains_key(&format!("saves/{}", entry.file_name().to_string_lossy()))
            {
                return Err("unexpected save appeared after verification".into());
            }
        }
        Ok(())
    }

    fn check_report(
        &mut self,
        report: &TapeReplayReport,
        root: &Path,
        dirs: &Directories,
        inputs: &Inputs,
        scan: Scan<'_>,
    ) -> Result<(), String> {
        if let Some(error) = &report.error {
            return Err(format!("host replay failed: {error}"));
        }
        if inputs.request.drop_pad_at.is_some() {
            return Err("a dropped-input control cannot certify replay".into());
        }
        report.validate_pass(&inputs.expected)?;
        self.shots = graphics::verify(&dirs.native.path, report, scan, |name, artifact, _, _| {
            self.files.insert(name, artifact);
        })?;
        self.graphics.clone_from(&report.graphics);
        if Some(report.tape.as_str()) != inputs.request.tape.to_str() {
            return Err("host replayed a different tape path".into());
        }
        if report.source_bytes != inputs.source_bytes {
            return Err("host source save length differs from the preflight save".into());
        }
        let ep = report.endpoint.ok_or("missing replay endpoint")?;
        let description = format!("map {} cell [{}, {}]", ep.map, ep.cell[0], ep.cell[1]);
        if report.endpoint_line.as_deref() != Some(&description) {
            return Err("endpoint text disagrees with reported coordinates".into());
        }

        let snapshot_path = "native/slot_1.snapshot.sram";
        let snapshot = self.read(scan, root, snapshot_path)?;
        if snapshot.is_empty() || Some(snapshot.len()) != report.snapshot_bytes {
            return Err("final snapshot is empty or has a different length from the report".into());
        }
        if let Some(expected) = inputs.files.get("snapshot")
            && !self.files[snapshot_path].matches(expected)
        {
            return Err("final snapshot differs from --expect-save".into());
        }

        for (index, cp) in inputs.expected.checkpoints.iter().enumerate() {
            let path = format!("native/checkpoint-{index}.sram");
            let actual = self.read(scan, root, &path)?;
            if actual.is_empty()
                || actual.len() != cp.expected_bytes
                || self.files[&path].sha256 != cp.expected_sha256
            {
                return Err(format!(
                    "checkpoint {} differs from its preflight save",
                    cp.spec.label
                ));
            }
            if Some(cp.spec.frame) == report.frames_consumed && actual != snapshot {
                return Err(format!(
                    "final checkpoint {} differs from the final snapshot",
                    cp.spec.label
                ));
            }
        }

        self.verify_saves(
            scan,
            dirs,
            inputs,
            report
                .camp_save_acks
                .ok_or("missing save acknowledgements")?,
        )
    }

    fn verify_saves(
        &mut self,
        scan: Scan<'_>,
        dirs: &Directories,
        inputs: &Inputs,
        acks: [u64; 3],
    ) -> Result<(), String> {
        use psiv_runtime::Runtime;
        use std::{collections::BTreeSet, fs};

        // An acknowledged save leaves a file in its own slot. A source
        // copy in slot 1 is the only file allowed without an acknowledgement.
        let root = &dirs.out.path;
        let mut actual = BTreeSet::new();
        for entry in fs::read_dir(&dirs.saves.path).map_err(|e| e.to_string())? {
            scan.check()?;
            actual.insert(entry.map_err(|e| e.to_string())?.path());
        }
        for (index, count) in acks.into_iter().enumerate() {
            let path = Runtime::slot_path(&dirs.saves.path, index).map_err(|e| e.to_string())?;
            let seeded = index == 0 && inputs.request.from_save.is_some();
            if !seeded && count == 0 {
                continue;
            }
            if !actual.remove(&path) {
                return Err(format!("missing live save for slot {}", index + 1));
            }
            let name = path
                .strip_prefix(root)
                .map_err(|e| e.to_string())?
                .to_str()
                .ok_or("invalid slot path")?;
            if self.read(scan, root, name)?.is_empty() {
                return Err(format!("empty live save for slot {}", index + 1));
            }
            // The final synthetic snapshot may be later than the last camp SAVE.
            if index == 0 {
                if let Some(expected) = inputs.files.get("written")
                    && (count == 0 || !self.files[name].matches(expected))
                {
                    return Err("live slot 1 does not prove the requested camp SAVE".into());
                }
                if seeded && count == 0 && !self.files[name].matches(&inputs.files["source"]) {
                    return Err("source copy changed without a camp SAVE acknowledgement".into());
                }
            }
        }
        if let Some(unexpected) = actual.first() {
            return Err(format!("unexpected save entry: {}", unexpected.display()));
        }
        Ok(())
    }
}
