//! Freeze the portable request and derive the independent replay expectations
//! from the encoded tape, caller-supplied saves and frame-addressed declarations.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use psiv_data::tape_replay::{
    ExpectedCheckpoint, ReplayReportExpectation, TapeReplayRequest, TapeStartKind,
};
use psiv_runtime::tape::TapeStart;

use crate::certification::{admission::require_executable_path, bevy::check_destination};
use crate::tape::{
    TapeArgs,
    evidence::{FileIdentity, ReplayInput},
    runner::resolve_regular_input,
};

pub(super) struct Inputs {
    pub host: PathBuf,
    pub pack: PathBuf,
    pub request: TapeReplayRequest,
    pub expected: ReplayReportExpectation,
    pub source_bytes: Option<usize>,
    pub files: BTreeMap<String, FileIdentity>,
}

fn regular(path: &Path, label: &str) -> Result<PathBuf, String> {
    resolve_regular_input(path, label).map_err(|error| error.to_string())
}

impl Inputs {
    pub fn read(
        args: &TapeArgs,
        root: &Path,
        host: &Path,
        scan: crate::scan::Scan<'_>,
    ) -> Result<Self, String> {
        scan.check()?;
        let host = regular(
            &require_executable_path(host, "--bevy-host")?,
            "--bevy-host",
        )?;
        let pack = args
            .pack
            .clone()
            .unwrap_or_else(|| root.join("runtime-pack"))
            .canonicalize()
            .map_err(|error| format!("cannot resolve runtime pack: {error}"))?;
        check_destination(&args.out, &pack).map_err(|error| error.to_string())?;
        let tape = regular(&args.tape, "--tape")?;
        let from_save = args
            .from_save
            .as_deref()
            .map(|p| regular(p, "--from-save"))
            .transpose()?;
        let expect_save = args
            .expect_save
            .as_deref()
            .map(|p| regular(p, "--expect-save"))
            .transpose()?;

        let mut files = BTreeMap::new();
        for (name, path) in [
            ("tape", Some(tape.as_path())),
            ("source", from_save.as_deref()),
            ("snapshot", expect_save.as_deref()),
            ("written", args.expect_written_save.as_deref()),
            ("checkpoints", args.checkpoints.as_deref()),
            ("observations", args.observations.as_deref()),
        ] {
            if let Some(path) = path {
                files.insert(name.to_owned(), scan.file_identity(path)?);
            }
        }

        // Derive the first and last *consumed* bytes, including when a prefix
        // ends inside a run. A hostile run count must never drive an allocation.
        let stop_at = args.stop_at.map(|n| n as u64);
        let drop_pad_at = args
            .drop_pad_at
            .map(u64::try_from)
            .transpose()
            .map_err(|_| "--drop-pad-at must be a non-negative byte index")?;
        let (mut first_pad, mut last_pad, mut dropped) = (None, None, None);
        let mut cursor = 0;
        let input =
            ReplayInput::read_with_runs(&tape, from_save.as_deref(), scan, |pad, count| {
                let end = cursor + count as u64;
                if stop_at.is_none_or(|limit| cursor < limit) {
                    first_pad.get_or_insert(pad);
                    last_pad = Some(pad);
                }
                if drop_pad_at.is_some_and(|index| (cursor..end).contains(&index)) {
                    dropped = Some(pad);
                }
                cursor = end;
            })?;
        if input.tape_sha256 != files["tape"].sha256
            || input.source_sha256.as_ref() != files.get("source").map(|file| &file.sha256)
        {
            return Err("tape or source save changed during preflight".to_owned());
        }
        let frames = stop_at.unwrap_or(input.frames);
        if frames > input.frames {
            return Err("--stop-at exceeds the declared tape length".into());
        }
        if drop_pad_at.is_some_and(|index| index >= frames || dropped.is_none_or(|byte| byte == 0))
        {
            return Err("--drop-pad-at must name a non-neutral byte in the consumed prefix".into());
        }
        let (start_kind, source_fnv_hex) = match input.start {
            TapeStart::NewGame => (TapeStartKind::NewGame, None),
            TapeStart::Save { hash } => (TapeStartKind::Save, Some(format!("{hash:016x}"))),
        };
        let mut checkpoints = args
            .checkpoints
            .as_deref()
            .map(|path| scan.load_checkpoints(path))
            .transpose()?
            .unwrap_or_default();
        let mut expected = Vec::with_capacity(checkpoints.len());
        for (index, spec) in checkpoints.iter_mut().enumerate() {
            if spec.frame > frames {
                return Err(format!(
                    "checkpoint {} lies beyond the replay prefix",
                    spec.label
                ));
            }
            spec.expect_save = regular(&root.join(&spec.expect_save), "checkpoint save")?;
            let id = scan.file_identity(&spec.expect_save)?;
            expected.push(ExpectedCheckpoint {
                spec: spec.clone(),
                expected_bytes: usize::try_from(id.size)
                    .map_err(|_| "checkpoint save too large")?,
                expected_sha256: id.sha256.clone(),
            });
            files.insert(format!("checkpoint-{index}"), id);
        }

        let observations =
            scan.load_observation_requests(args.observations.as_deref(), Some(&input.tape_sha256))?;
        for item in &observations {
            if item.capture == Some(true) {
                return Err("capture observations need the Godot backend".into());
            }
            if item.frame > frames {
                return Err(format!(
                    "observation {} lies beyond the replay prefix",
                    item.label
                ));
            }
        }
        let endpoint = args.bevy_endpoint()?;
        let require_save_slot = args.expect_written_save.as_ref().map(|_| 0);
        let expected = ReplayReportExpectation {
            start_kind,
            frames_declared: input.frames,
            frames_limit: stop_at,
            source_fnv_hex,
            first_pad,
            last_pad,
            expect_chapter_snapshot: expect_save.is_some(),
            require_camp_save_slot: require_save_slot,
            expect_map: endpoint.map,
            expect_cell: endpoint.cell,
            checkpoints: expected,
            observations: observations.clone(),
        };
        let request = TapeReplayRequest {
            tape,
            from_save,
            expect_save,
            stop_at,
            drop_pad_at,
            require_save_slot,
            checkpoints,
            observations,
        };
        Ok(Self {
            host,
            pack,
            request,
            expected,
            source_bytes: input.source_bytes,
            files,
        })
    }
}
