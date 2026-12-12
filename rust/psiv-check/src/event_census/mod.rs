//! The event census: every `Event_Index` the cartridge can fire, read from
//! the US image, held against the compiled scene registry
//! (`psiv_core::SCENE_METADATA`), not the scene sources' text.
//!
//! An event index reaches the field's event dispatcher (`FieldRoutine_Event`,
//! `$5A266`) only through a write to `Event_Index` (`$FFFFECA8`, the word
//! `$ECA8` as an absolute-short operand) or through a direct call to an event
//! routine. Both are read from the image ([`scan`]):
//!
//! 1. **Every operand `$ECA8` below `$80000`** is classified by the instruction
//!    before it. An immediate write (`move.w #imm, Event_Index.w`, `31FC`), the
//!    two register writers, and the readers are known shapes; anything else
//!    fails the census naming its address, so a new writer cannot hide.
//! 2. **Trigger writers** are the immediates inside a `RunEventsJmpTbl` routine
//!    (`$560E8`, 128 `bra.w` entries, located as `psiv-pack`'s game-start
//!    chain does: `run_events_jmp_tbl`). A routine is reachable when some map's
//!    event list (`psiv_pack::event_inputs`) names a slot that reaches it.
//! 3. **Interaction areas.** `Interaction_GetEvent` (`InteractionRoutines[2]`,
//!    `$58A4C`) loads `Interaction_EventIndexes` (the `lea` at `$58A4C`) and
//!    writes `table[d4]`; `d4` is byte 9 of a map interaction area whose
//!    routine byte is 2.
//! 4. **Dialogue.** `GetEventFromDialogue` (`$58C9C`) writes the big-endian
//!    word after a `$F6` control byte; every `$F6` in every tree is read from
//!    the decoded trees (`psiv_pack::event_inputs`).
//! 5. **Item and field-input writers** are the remaining immediate sites,
//!    named in [`scan::OTHER_SITES`] (title start, leaving a vehicle, the
//!    vehicle and Pennant and Wood Carving item actions).
//! 6. **Direct calls.** An absolute `jsr`/`jmp`, a `bsr`/`bra` or a PC-relative
//!    `jsr`/`jmp` that lands on the start of an `EventPtrs`/`CutscenePtrs`
//!    routine runs that event without `Event_Index`. A call from inside another
//!    event's own byte range is a *chain*: the callee is part of the caller's
//!    scene. Any other call site is named in [`scan::DIRECT_SITES`].
//!
//! An event whose routine starts with `rts` (`4E75`) is null: firing it does
//! nothing, so it needs no scene.
//!
//! Every fired event must be registered, null, only ever called from inside
//! a registered scene, or in the allowlist ([`allowlist`]) with a tracking
//! issue. `rust/psiv-core/tests/event_census.rs` holds the same table against
//! the live registry, and `docs/scenes/EVENT_COVERAGE.md` shows it; both are
//! generated ([`generated`]) and checked here.
//!
//! The ROM is a local input. Without it only the sections that need none (the
//! core test's issue and ceiling block and the document's counts) are
//! checked; without the disassembly, whose labels are navigation only, the
//! census still runs but the generated tables are not compared.

pub mod allowlist;
pub mod generated;
pub mod scan;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use psiv_pack::Rom;
use psiv_pack::event_inputs::{self, EventInputs};

use crate::Report;
use crate::citations::DISASM;
use allowlist::{ALLOWLIST_CEILING, Allowlist, is_tracked};
use generated::{CONSTS, COUNTS, DOC_ROWS, Section, TABLE};

/// The local retail ROM, relative to the repository root.
pub const ROM: &str = "Phantasy Star IV (USA).md";
/// The core test whose table and constants are generated.
pub const CORE_TEST: &str = "rust/psiv-core/tests/event_census.rs";
/// The coverage document whose tables are generated.
pub const DOC: &str = "docs/scenes/EVENT_COVERAGE.md";

/// How an `$ECA8` operand is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// `move.w #value, Event_Index.w`.
    Immediate(u16),
    /// One of [`scan::REGISTER_WRITERS`].
    Register,
    /// A read (`move.w Event_Index.w, d0` or `btst #7, Event_Index.w`).
    Read,
}

/// One `$ECA8` operand below `$80000`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Site {
    /// The operand's address.
    pub at: usize,
    pub shape: Shape,
}

/// The instruction form of a direct call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallForm {
    /// `jsr`/`jmp (abs).l`.
    Absolute,
    /// `jsr`/`jmp (d16,PC)`.
    PcRelative,
    /// `bra`/`bsr`, short or word.
    Branch,
}

/// The kinds of source, in name order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Chain,
    Dialogue,
    Direct,
    Interaction,
    Other,
    Trigger,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Chain => "chain",
            Kind::Dialogue => "dialogue",
            Kind::Direct => "direct",
            Kind::Interaction => "interaction",
            Kind::Other => "other",
            Kind::Trigger => "trigger",
        }
    }
}

/// One way an event is fired.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// An immediate write inside the `RunEventsJmpTbl` routine these slots
    /// share, which these maps list.
    Trigger {
        slots: Vec<u16>,
        maps: Vec<&'static str>,
    },
    /// `Interaction_EventIndexes[slot]`, from an area of `map`.
    Interaction { slot: u8, map: &'static str },
    /// `$F6` in these `(tree, entry)` dialogue entries.
    Dialogue { places: Vec<(usize, usize)> },
    /// One of [`scan::OTHER_SITES`].
    Other { what: &'static str },
    /// One of [`scan::DIRECT_SITES`].
    Direct { what: &'static str },
    /// A call at `site` from inside the routine of event `caller`.
    Chain {
        caller: u16,
        site: usize,
        form: CallForm,
    },
}

impl Source {
    pub fn kind(&self) -> Kind {
        match self {
            Source::Trigger { .. } => Kind::Trigger,
            Source::Interaction { .. } => Kind::Interaction,
            Source::Dialogue { .. } => Kind::Dialogue,
            Source::Other { .. } => Kind::Other,
            Source::Direct { .. } => Kind::Direct,
            Source::Chain { .. } => Kind::Chain,
        }
    }
}

/// One event the cartridge can fire.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub index: u16,
    /// The clone's label, empty without the disassembly.
    pub label: String,
    /// Where its routine starts.
    pub routine: usize,
    /// Whether that routine is a bare `rts`.
    pub null: bool,
    /// Every way it is fired, in the order the census found them.
    pub sources: Vec<Source>,
}

impl Event {
    /// The distinct kinds of its sources, in name order.
    pub fn kinds(&self) -> BTreeSet<Kind> {
        self.sources.iter().map(Source::kind).collect()
    }

    /// The events whose routines call this one's.
    pub fn chain_callers(&self) -> Vec<u16> {
        self.sources
            .iter()
            .filter_map(|source| match source {
                Source::Chain { caller, .. } => Some(*caller),
                _ => None,
            })
            .collect()
    }

    /// The label, or `?` without one.
    pub fn shown_label(&self) -> &str {
        if self.label.is_empty() {
            "?"
        } else {
            &self.label
        }
    }
}

/// What [`scan::build`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Census {
    /// Every event fired, by index.
    pub events: BTreeMap<u16, Event>,
    /// The `RunEventsJmpTbl` slots no map lists: they fire nothing.
    pub unreferenced_slots: Vec<u16>,
    /// Every `$ECA8` operand, in address order.
    pub sites: Vec<Site>,
}

/// Event index -> scene name.
pub type Registry = BTreeMap<u16, &'static str>;

/// Event index -> the disassembly's label for it.
pub type Labels = BTreeMap<u16, String>;

/// `scenes` as `(event, name)` pairs: a later scene for one event replaces
/// an earlier one.
pub fn registry(scenes: impl IntoIterator<Item = (u16, &'static str)>) -> Registry {
    scenes.into_iter().collect()
}

/// The compiled registry: every scene in `SCENE_METADATA`.
pub fn compiled_registry() -> Registry {
    registry(
        psiv_core::SCENE_METADATA
            .iter()
            .map(|meta| (meta.scene.event.0, meta.scene.name)),
    )
}

/// What covers an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposition {
    /// A scene is registered for it.
    Scene,
    /// Its routine is a bare `rts`.
    Null,
    /// Only ever called from inside these covered events' routines; the
    /// first caller.
    Chained(u16),
    /// Listed under this issue.
    Allowlisted(u32),
    /// Nothing covers it.
    Missing,
}

/// What covers `index`. A chained event is covered when every caller is a
/// scene or itself chained; a caller the census never found fired covers
/// nothing.
pub fn disposition(
    census: &Census,
    registry: &Registry,
    allowlist: &Allowlist,
    index: u16,
) -> Disposition {
    disposition_from(census, registry, allowlist, index, &mut Vec::new())
}

fn disposition_from(
    census: &Census,
    registry: &Registry,
    allowlist: &Allowlist,
    index: u16,
    seen: &mut Vec<u16>,
) -> Disposition {
    let Some(event) = census.events.get(&index) else {
        return Disposition::Missing;
    };
    if registry.contains_key(&index) {
        return Disposition::Scene;
    }
    if event.null {
        return Disposition::Null;
    }
    let callers = event.chain_callers();
    if !callers.is_empty() && callers.len() == event.sources.len() && !seen.contains(&index) {
        seen.push(index);
        let covered = callers.iter().all(|&caller| {
            matches!(
                disposition_from(census, registry, allowlist, caller, seen),
                Disposition::Scene | Disposition::Chained(_)
            )
        });
        seen.pop();
        if covered {
            return Disposition::Chained(callers[0]);
        }
    }
    match allowlist.get(&index) {
        Some(&(issue, _)) => Disposition::Allowlisted(issue),
        None => Disposition::Missing,
    }
}

/// Every fired event nothing covers, every stale allowlist entry, and an
/// allowlist over `ceiling`.
pub fn problems(
    census: &Census,
    registry: &Registry,
    allowlist: &Allowlist,
    ceiling: usize,
) -> Vec<String> {
    let mut out = Vec::new();
    for event in census.events.values() {
        if disposition(census, registry, allowlist, event.index) == Disposition::Missing {
            let kinds: Vec<&str> = event.kinds().into_iter().map(Kind::name).collect();
            out.push(format!(
                "event ${:04X} {} is fired ({}) but has no registered scene and is not allowlisted",
                event.index,
                event.shown_label(),
                kinds.join("; ")
            ));
        }
    }
    for (&index, &(issue, reason)) in allowlist {
        match census.events.get(&index) {
            None => out.push(format!(
                "allowlist entry ${index:04X} is not an event the cartridge fires"
            )),
            Some(event) if registry.contains_key(&index) => out.push(format!(
                "allowlist entry ${index:04X} {} is registered as {}: remove it (the allowlist only shrinks)",
                event.label, registry[&index]
            )),
            Some(event) if event.null => out.push(format!(
                "allowlist entry ${index:04X} is a null routine and needs no entry"
            )),
            Some(_) => {}
        }
        if !is_tracked(issue) || reason.trim().is_empty() {
            out.push(format!(
                "allowlist entry ${index:04X} lacks a tracked issue or a reason"
            ));
        }
    }
    if allowlist.len() > ceiling {
        out.push(format!(
            "the allowlist holds {} entries, over its ceiling of {ceiling}",
            allowlist.len()
        ));
    }
    out
}

/// The sections that need no ROM: the core test's issue and ceiling block,
/// and the document's counts.
pub fn constant_sections(allowlist: &Allowlist) -> Vec<(Section, String)> {
    vec![
        (CONSTS, generated::rust_consts(ALLOWLIST_CEILING)),
        (COUNTS, generated::issue_counts(allowlist)),
    ]
}

/// The census tables: the core test's rows and the document's.
pub fn table_sections(
    census: &Census,
    registry: &Registry,
    allowlist: &Allowlist,
) -> Vec<(Section, String)> {
    vec![
        (TABLE, generated::rust_rows(census, registry, allowlist)),
        (DOC_ROWS, generated::doc_rows(census, registry, allowlist)),
    ]
}

/// The retail ROM at `path`: None when no file is there, an error when one
/// is there but cannot be read or is not the US image.
pub fn read_rom(path: &Path) -> Result<Option<Rom>, String> {
    match fs::read(path) {
        Ok(bytes) => Rom::verify(path, bytes).map(Some).map_err(|error| error.0),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("cannot read {}: {error}", path.display())),
    }
}

/// The disassembly's labels at `path`; None when no file is there.
pub fn read_labels(path: &Path) -> Result<Option<Labels>, String> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(scan::labels(&String::from_utf8_lossy(&bytes)))),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("cannot read {}: {error}", path.display())),
    }
}

/// The census of `rom`, its map and dialogue inputs read through
/// `psiv_pack::event_inputs`, with the labels of the disassembly at `disasm`
/// (None without it).
fn census_of(rom: &Rom, disasm: &Path) -> Result<(Census, Option<Labels>), String> {
    let labels = read_labels(disasm)?;
    let inputs: EventInputs =
        event_inputs::extract(rom).map_err(|error| format!("event inputs: {}", error.0))?;
    let census = scan::build(rom.bytes(), &inputs, &labels.clone().unwrap_or_default())?;
    Ok((census, labels))
}

/// Where the inputs are: the ROM (default [`ROM`] under the root) and the
/// disassembly (default [`DISASM`]).
#[derive(Clone, Debug)]
pub struct Paths {
    pub rom: PathBuf,
    pub disasm: PathBuf,
}

impl Paths {
    pub fn new(root: &Path, rom: Option<&Path>, disasm: Option<&Path>) -> Self {
        Paths {
            rom: rom.map_or_else(|| root.join(ROM), Path::to_path_buf),
            disasm: disasm.map_or_else(|| root.join(DISASM), Path::to_path_buf),
        }
    }
}

/// The census of the ROM at `paths`, with the compiled registry and the
/// labels (None without the disassembly). An error when the ROM is absent
/// or anything cannot be read or classified.
pub fn derive(paths: &Paths) -> Result<(Census, Registry, Option<Labels>), String> {
    let rom = read_rom(&paths.rom)?
        .ok_or_else(|| format!("no ROM at {}: the census reads it", paths.rom.display()))?;
    let (census, labels) = census_of(&rom, &paths.disasm)?;
    Ok((census, compiled_registry(), labels))
}

/// The census check at `root`: the sections that need no input always; with
/// the ROM, coverage, and with the disassembly too, the generated tables. A
/// tree without the core test skips, unless it is this repository (`own`).
pub fn report(root: &Path, paths: &Paths, own: bool) -> Report {
    let mut problems = Vec::new();
    if !root.join(CORE_TEST).is_file() {
        if own {
            problems.push(format!(
                "{CORE_TEST}: missing: the census's core test is required in this repository"
            ));
        }
        let summary = vec![format!("event census: skipped (no {CORE_TEST})")];
        return Report { problems, summary };
    }
    let allowlist = allowlist::allowlist();
    problems.extend(generated::check(root, &constant_sections(&allowlist)));
    let rom = match read_rom(&paths.rom) {
        Ok(Some(rom)) => rom,
        Ok(None) => {
            let summary = vec![format!(
                "event census: constants checked; coverage skipped (no {ROM})"
            )];
            return Report { problems, summary };
        }
        Err(error) => {
            problems.push(format!("event census: {error}"));
            return Report {
                problems,
                summary: vec!["event census: the ROM cannot be read".to_owned()],
            };
        }
    };
    let (census, labels) = match census_of(&rom, &paths.disasm) {
        Ok(found) => found,
        Err(error) => {
            problems.push(format!("event census: {error}"));
            return Report {
                problems,
                summary: vec!["event census: the census cannot be derived".to_owned()],
            };
        }
    };
    let registry = compiled_registry();
    problems.extend(self::problems(
        &census,
        &registry,
        &allowlist,
        ALLOWLIST_CEILING,
    ));
    let tables = if labels.is_some() {
        problems.extend(generated::check(
            root,
            &table_sections(&census, &registry, &allowlist),
        ));
        "tables checked".to_owned()
    } else {
        format!("tables skipped (no {DISASM})")
    };
    let summary = vec![format!(
        "event census: {} events, {} allowlisted of {ALLOWLIST_CEILING}; {tables}",
        census.events.len(),
        allowlist.len()
    )];
    Report { problems, summary }
}

/// What `psiv-check event-census` does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// Check, as `psiv-check docs` does.
    #[default]
    Check,
    /// Print the document's tables.
    Doc,
    /// Print the core test's rows.
    Rust,
    /// Regenerate every section.
    Write,
}

/// `psiv-check event-census` in `mode`. The generator modes need the ROM;
/// writing needs the disassembly too, whose labels the tables name.
pub fn run(root: &Path, paths: &Paths, mode: Mode, own: bool) -> Result<Report, String> {
    let allowlist = allowlist::allowlist();
    let summary = match mode {
        Mode::Check => return Ok(report(root, paths, own)),
        Mode::Doc => {
            let (census, registry, _) = derive(paths)?;
            vec![
                generated::doc_rows(&census, &registry, &allowlist),
                String::new(),
                generated::issue_counts(&allowlist),
            ]
        }
        Mode::Rust => {
            let (census, registry, _) = derive(paths)?;
            vec![generated::rust_rows(&census, &registry, &allowlist)]
        }
        Mode::Write => {
            let (census, registry, _) = derive(paths)?;
            if let Some(event) = census.events.values().find(|event| event.label.is_empty()) {
                return Err(format!(
                    "{}: missing label for event ${:04X}; cannot regenerate the tables",
                    paths.disasm.display(),
                    event.index
                ));
            }
            let mut sections = constant_sections(&allowlist);
            sections.splice(1..1, table_sections(&census, &registry, &allowlist));
            generated::write(root, &sections)?;
            vec![format!(
                "event census: wrote {CORE_TEST} and {DOC} ({} events)",
                census.events.len()
            )]
        }
    };
    Ok(Report {
        problems: Vec::new(),
        summary,
    })
}
