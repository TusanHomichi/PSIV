//! Re-open a successful Bevy tape receipt for a campaign presentation check.
//! Only the verifier's own output tree and an explicitly requested pack may
//! supply files. A path in the host report never selects what to read.

use std::{collections::BTreeMap, path::Path};

use psiv_compare::Rgb;
use psiv_data::tape_replay::{
    ObservationOutcome, ReplayReportExpectation, ReplayResult, TapeReplayReport, TapeReplayRequest,
};
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::{
    Directory, Receipt,
    evidence::{Artifact, digest},
    graphics,
};
use crate::{Result, scan::Scan};

fn json<T: DeserializeOwned>(bytes: &[u8], name: &str) -> Result<T> {
    let source = std::str::from_utf8(bytes).map_err(|e| format!("{name}: {e}"))?;
    if !source.trim_start().starts_with('{') {
        return Err(format!("{name}: expected an object"));
    }
    kit_diag::from_str(source).map_err(|e| format!("{name}: {}", e.message))
}

/// Rows and original game-size images verified against one save-backed replay.
pub(crate) struct SavedReplay {
    pub(crate) rows: Vec<ObservationOutcome>,
    pub(crate) images: BTreeMap<String, Rgb>,
    pub(crate) slot: Vec<u8>,
}

pub(crate) fn open_replay(directory: &Path) -> Result<Directory> {
    let path = std::path::absolute(directory).map_err(|e| e.to_string())?;
    Directory::open_existing(path)
}

pub(crate) struct Captures {
    pub(crate) native: Value,
    pub(crate) images: BTreeMap<String, Rgb>,
    receipt: Receipt,
}

impl Captures {
    /// Check the exact request, report, identity and files accepted at replay.
    /// The replay itself already has its own independent save and input checks.
    pub(crate) fn load(root: &Directory) -> Result<Self> {
        Self::read(root).map(|(captures, _, _)| captures)
    }

    /// Check a complete CONTINUE replay against the independently rebuilt
    /// inputs and return the actual slot written through the camp menu.
    pub(crate) fn load_saved(
        root: &Directory,
        source: &[u8],
        tape: &[u8],
        expected: &ReplayReportExpectation,
    ) -> Result<SavedReplay> {
        let (captures, request, report) = Self::read(root)?;
        let receipt = &captures.receipt;
        let evidence = &receipt.evidence;
        let scan = Scan::UntilStop(None);
        let pinned = |key: &str, path: Option<&Path>, bytes: &[u8]| -> Result<bool> {
            let artifact = Artifact::new(bytes, scan)?;
            Ok(receipt
                .inputs
                .get(key)
                .is_some_and(|id| Some(Path::new(&id.path)) == path && artifact.matches(id)))
        };
        if !pinned("tape", Some(&request.tape), tape)?
            || !pinned("source", request.from_save.as_deref(), source)?
            || request.stop_at.is_some()
            || !request.checkpoints.is_empty()
            || request.observations != expected.observations
            || report.source_bytes != Some(source.len())
        {
            return Err(
                "replay does not match the complete requested controller sequence and source"
                    .into(),
            );
        }
        report.validate_pass(expected)?;
        if !evidence.ordinary_save_acknowledged || report.camp_save_acks != Some([1, 0, 0]) {
            return Err("expected exactly one ordinary slot 1 SAVE".into());
        }
        let saves = Directory::open_existing(root.path.join("saves"))?;
        let native = Directory::open_existing(root.path.join("native"))?;
        let read_verified = |name: &str| {
            let bytes = scan.read_artifact(&root.path.join(name), name)?;
            if evidence.files.get(name) != Some(&Artifact::new(&bytes, scan)?) {
                return Err(format!("{name} differs from the verified replay"));
            }
            Ok(bytes)
        };
        let saved = read_verified("saves/slot_1.sram")?;
        let snapshot = read_verified("native/slot_1.snapshot.sram")?;
        if Some(snapshot.len()) != report.snapshot_bytes || snapshot != saved {
            return Err("the final snapshot disagrees with the menu SAVE".into());
        }
        saves.check()?;
        native.check()?;
        root.check()?;
        Ok(SavedReplay {
            rows: report.observations.ok_or("missing Bevy observations")?,
            images: captures.images,
            slot: saved,
        })
    }

    fn read(root: &Directory) -> Result<(Self, TapeReplayRequest, TapeReplayReport)> {
        let native = Directory::open_existing(root.path.join("native"))?;
        let scan = Scan::UntilStop(None);
        let read = |name: &str| scan.read_artifact(&root.path.join(name), name);
        let receipt_bytes = read("receipt.json")?;
        let receipt: Receipt = json(&receipt_bytes, "receipt.json")?;
        if receipt.backend != "bevy"
            || !receipt.pass
            || receipt.host_exit != Some(0)
            || receipt.timed_out
            || receipt.interrupted.is_some()
            || !receipt.evidence_errors.is_empty()
            || receipt.identity_after.as_ref() != Some(&receipt.identity_before)
        {
            return Err("a successful, stable Bevy replay receipt is required".into());
        }

        let bytes = read("request.json")?;
        let evidence = &receipt.evidence;
        let artifact = Artifact::new(&bytes, scan)?;
        if artifact.sha256 != receipt.request_sha256
            || evidence.files.get("request.json") != Some(&artifact)
        {
            return Err("replay request differs from the verified request".into());
        }
        let request: TapeReplayRequest = json(&bytes, "request.json")?;
        let bytes = read("native/native.json")?;
        if evidence.files.get("native/native.json") != Some(&Artifact::new(&bytes, scan)?) {
            return Err("replay report differs from the verified report".into());
        }
        let report = TapeReplayReport::from_bytes(&bytes)?;
        if report.result != ReplayResult::Pass
            || request.drop_pad_at.is_some()
            || report.dropped_pad_at.is_some()
            || report.graphics.is_none()
            || report.graphics != evidence.graphics
            || report.frames_consumed != evidence.frames_consumed
            || report.frames_consumed != request.stop_at.or(report.frames_declared)
            || request.tape.to_str() != Some(report.tape.as_str())
        {
            return Err("rendered replay disagrees with the verified request or receipt".into());
        }
        report.validate_observation_evidence(&request.observations)?;

        let mut files = BTreeMap::new();
        let mut images = BTreeMap::new();
        let shots = graphics::verify(
            &native.path,
            &report,
            scan,
            |name, artifact, label, image| {
                files.insert(name, artifact);
                images.insert(label.to_owned(), image);
            },
        )?
        .ok_or("missing replay graphics evidence")?;
        if !files.iter().eq(evidence
            .files
            .iter()
            .filter(|(name, _)| name.starts_with("native/observations/")))
        {
            return Err("observation files differ from the verifier receipt".into());
        }
        shots.check(scan)?;
        native.check()?;
        root.check()?;
        if read("receipt.json")? != receipt_bytes {
            return Err("tape receipt changed while reading observations".into());
        }
        let native = serde_json::to_value(&report).map_err(|e| e.to_string())?;
        Ok((
            Self {
                native,
                images,
                receipt,
            },
            request,
            report,
        ))
    }

    /// Check the named pack against the replay fingerprint. Bind the bytes
    /// used by the comparator to the map entry in exactly that fingerprint.
    pub(crate) fn map(&self, pack: &Path, name: &str) -> Result<Value> {
        let scan = Scan::UntilStop(None);
        let fingerprint = scan.pack_fingerprint(pack).map_err(|e| e.to_string())?;
        if digest(&fingerprint, scan)? != self.receipt.identity_before.pack_sha256
            || fingerprint.manifest_sha256 != self.receipt.identity_before.pack_manifest_sha256
            || Path::new(&fingerprint.root) != self.receipt.runtime_pack
        {
            return Err("the comparison pack differs from the verified replay pack".into());
        }
        let data = scan.read_artifact(&Path::new(&fingerprint.root).join(name), name)?;
        if fingerprint.entries.get(name) != Some(&scan.sha256_bytes(&data)?) {
            return Err(format!("map differs from replay pack: {name}"));
        }
        json(&data, name)
    }
}
