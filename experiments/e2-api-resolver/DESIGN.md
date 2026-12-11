# reborn-kit design spike: E2 API seams, E3 resolver, E6 pack kinds, E9 settings

A standalone Cargo workspace (not part of `rust/Cargo.toml`) that prototypes
the generic modding kit PSIV and Pendulum would share. It holds:

- `reborn-kit/`: the kit.
- `consumers/psiv`, `consumers/pendulum`, `consumers/synth`: three consumers
  built only against the kit's public API.

It contains no game-engine code and no cartridge data. Every table, record,
name, value, ladder and limit in the consumers and fixtures is invented. The
settings fixtures are invented values in the *shape* of each game's
settings schema; no real `settings.json` was copied (see [E9](#e9-unified-settings)).

Run everything from this directory:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p reborn-kit --example resolver_matrix   # regenerates the E3 table
```

## Contents

1. [E2: API seams](#e2-api-seams)
2. [E2: three consumer proofs](#e2-three-consumer-proofs)
3. [E2: the seven Pendulum defects](#e2-the-seven-pendulum-defects)
4. [E3: resolver](#e3-resolver)
5. [E6: pack kinds and saves](#e6-pack-kinds-and-saves)
6. [E9: unified settings](#e9-unified-settings)
7. [Findings](#findings)
8. [Open questions](#open-questions)
9. [Test inventory](#test-inventory)

## E2: API seams

The kit has six small, orthogonal seams in place of one god-trait.
`kit/pack-engine` had the 13-method `PackHooks`, the `mod_manifest!` macro,
`replaces_base`, five re-parses per file and string-matched `ModError`. Here,
each seam is a trait or a `static` value that a game fills in:

| Seam | What the game supplies | Size |
|---|---|---|
| `GameExt` | its `mod.json` extension block | 1 const, 1 defaulted fn |
| `TableSpec` | layout, operations, read-only fields, refs, budgets, codecs | a `static` value |
| `TableValidator` | typed decode of one record (`Typed<T>` covers most) | 1 fn |
| `ShorthandCodec` | one authoring shorthand and its inverse | 5 fns |
| `PackSource` / `ContainerFormat` | where pack bytes come from | 3 fns / 2 fns |
| `GameSettings` | the settings block and its migration chain | 1 fn, 2 defaulted consts |

The kit has no macro. Every error is a typed `#[non_exhaustive]` enum with a
structural location; nothing is matched by message text. The source has
doc-comment provenance mentions of PSIV only, no game logic.

### Manifest (`manifest.rs`)

```rust
pub const MANIFEST_FILE: &str = "mod.json";
pub const LEGACY_MANIFEST_FILES: &[&str] = &["pack.json"];      // rejected, with a typed error

pub struct PackId(String);                                       // [a-z0-9._-], <= 64, no Windows device stems
pub enum PackKind { Base, Sandbox, TotalConversion, Overlay }    // is_root(), is_shareable()
pub struct Relations {
    pub requires: BTreeMap<PackId, VersionReq>,
    pub load_after: BTreeSet<PackId>,
    pub load_before: BTreeSet<PackId>,
    pub conflicts: BTreeMap<PackId, VersionReq>,
}
pub trait GameExt: DeserializeOwned + Default {
    const NAMESPACE: &'static str;                               // "game": { "<NAMESPACE>": { .. } }
    fn affects_saves(&self) -> bool { false }
}
pub struct PackManifest<Ext> {
    pub schema_version: u32, pub id: PackId, pub name: String, pub version: semver::Version,
    pub kind: PackKind, pub authors: Vec<String>, pub description: Option<String>,
    pub relations: Relations, pub game: Ext,
}
impl<Ext: GameExt> PackManifest<Ext> {
    pub fn from_node(file: FileId, root: &Node) -> Result<Self, KitError>;
}
```

How `PackManifest::from_node` decodes a manifest:

1. It probes `schema_version` first, so a newer manifest reports
   `UnsupportedSchemaVersion` rather than its new fields.
2. It decodes the core with `deny_unknown_fields`.
3. The `game` block must be an object whose only key is the game's namespace.
   Another namespace gives `WrongGame`. The block decodes with the same strict
   decoder, and errors are prefixed with `/game/<ns>`.
4. It checks relations on their own: self references, an id in both
   `load_after` and `load_before`, an id in both `requires` and `conflicts`,
   and roots that declare ordering.

### Strict spanned JSON (`json/`)

```rust
pub fn parse(file: FileId, text: &str) -> Result<Node, SyntaxError>;
pub fn decode<T: DeserializeOwned>(node: &Node) -> Result<T, DecodeError>;
pub fn decode_lenient<T: DeserializeOwned>(node: &Node) -> Result<(T, Vec<JsonPointer>), DecodeError>;
pub struct Node { pub origin: Origin, pub kind: NodeKind }       // Origin { file, span } on every node
pub struct DecodeError { pub kind: DecodeErrorKind, pub pointer: JsonPointer, pub origin: Origin, .. }
```

The parser:

- rejects duplicate keys, naming both spans;
- caps depth at 128;
- keeps integers exact and rejects overflow;
- records an origin for every key and value.

The decoder is a serde `Deserializer` over `Node`. In strict mode,
`deserialize_ignored_any` is an error, so a record type that forgot
`deny_unknown_fields` still rejects unknown fields (mutation-checked: a
lenient manifest decode fails defect 6). Lenient mode reports every skipped
pointer, and it strips undeclared keys even for `deny_unknown_fields` types;
newer settings files rely on this.

One limit: `untagged`, `flatten` and internally tagged types bypass
strictness and spans. Kit-facing record types must not use them. The synth
consumer's slot-typed records show the alternative (a key-aware validator).

### Tables (`spec.rs`, `schema.rs`)

```rust
pub enum FileSet { File(&'static str), Dir { dir: &'static str, ext: &'static str } }
pub enum KeyKind { Int, Str }
pub struct KeyField { pub name: &'static str, pub kind: KeyKind }
pub enum TableLayout {
    KeyedObject { key: KeyKind },                                  // { "<key>": record }
    NestedObject { levels: &'static [KeyKind] },                  // { "<k1>": { "<k2>": record } }  -> composite key
    KeyedArray { at: &'static str, keys: &'static [KeyField], dense: bool },  // [record, ..] at a pointer
    FilePerRecord { key: KeyField },                               // Dir: one record per file
}
pub struct TableSpec {
    pub name: &'static str, pub files: FileSet, pub layout: TableLayout,
    pub required: bool, pub allow_add: bool, pub allow_delete: bool,
    pub read_only: &'static [ReadOnlyField],                       // code-backed fields: { field: "/ptr", capability }
    pub refs: &'static [CrossRef],                                 // checked after every pack merged
    pub budgets: &'static [Budget],                                // aggregate limits: { name, field, limit, measure }
    pub codecs: &'static [&'static dyn ShorthandCodec],
}
impl TableSpec { pub const fn new(name: &'static str, files: FileSet, layout: TableLayout) -> Self; }

pub trait TableValidator: Send + Sync + 'static {
    type Record;
    fn decode(&self, key: &RecordKey, record: &Node) -> Result<Self::Record, DecodeError>;
}
pub struct Typed<T>;                                               // strict serde validator for T
impl ContentSchema {
    pub fn new() -> Self;
    pub fn table<V: TableValidator>(&mut self, spec: &'static TableSpec, validator: V) -> TableHandle<V::Record>;
    pub fn extra_dir(&mut self, dir: &'static str);
    pub fn validate(&self) -> Result<(), SchemaError>;             // overlaps, ref targets/arity, layouts, pointers
}
pub struct RecordKey(pub Vec<KeyPart>);                             // composite keys render as "a/b"
```

The patch format is the same for every layout. An overlay's
`patches/<table file>` is `{ "<rendered key>": op }`, where `op` is one of:

- `{"$add": {...}}`. Adding an existing key is `AddExisting`. Dense tables
  accept adds only at `len`.
- `{"$delete": true}`. Any value other than `true` is `DeleteMarkerNotTrue`.
- A merge patch (deep object merge; arrays and scalars replace).

Every other case is a typed error:

- an unknown `$op` (`UnknownOperator`);
- an operator mixed with fields (`MixedOperator`);
- a merge into a missing key (`UnknownRecord`, which catches typos);
- the same key twice in one pack (`DuplicateRecord`);
- a patched key field (`KeyFieldPatched`);
- a read-only field (`ReadOnlyField`, also enforced on `$add`);
- a codec key combined with a plain edit of a field that codec writes
  (`ShorthandConflict`).

Root packs (`Base`, `Sandbox`, `TotalConversion`) supply whole tables at their
pack paths. Overlays supply `patches/`, `assets/` and game-declared extra
directories. Anything else in an overlay is `UnexpectedFile`.

### Codecs (`codec.rs`)

```rust
pub trait ShorthandCodec: Sync {
    fn name(&self) -> &'static str;
    fn keys(&self) -> &'static [&'static str];                     // patch keys it consumes
    fn writes(&self) -> &'static [&'static str];                   // stored fields it rewrites
    fn expand(&self, cx: &CodecCx<'_>, base: &Value, shorthand: &Map<String, Value>) -> Result<Value, CodecError>;
    fn encode(&self, cx: &CodecCx<'_>, base: &Value, edited: &Value) -> Option<Map<String, Value>>;
}
pub struct CodecCx<'a> { pub table: &'static str, pub key: &'a RecordKey, pub layer: usize,
                         pub assets: &'a BTreeMap<RelPath, usize> }   // asset -> newest layer
pub fn round_trip(codec: &dyn ShorthandCodec, cx: &CodecCx<'_>, base: &Value, edited: &Value) -> RoundTrip;
```

The law is `expand(base, encode(base, edited)) == edited` whenever `encode`
answers. Codec errors are the consumer's own typed errors, carried as
`ErrorKind::Shorthand(Arc<dyn Error>)` and recovered with `downcast_ref`.
After an expansion, `Node::rebase` keeps the original origins for unchanged
subtrees, so diagnostics still point into the right files.

### Sources, discovery, loader

```rust
pub trait PackSource: Send + Sync {
    fn label(&self) -> &str;
    fn list(&self) -> Result<Vec<RelPath>, SourceError>;
    fn read(&self, path: &RelPath) -> Result<Vec<u8>, SourceError>;
}
pub trait ContainerFormat: Sync {                                   // the archive seam
    fn claims(&self, file_name: &str) -> bool;
    fn open(&self, path: &Path) -> Result<Box<dyn PackSource>, SourceError>;
}
// DirSource (rejects symlinks, skips dot-files), MemorySource (tests, archives)

pub fn open_pack<Ext: GameExt>(source: Box<dyn PackSource>, sources: &mut SourceMap) -> Result<Pack<Ext>, KitError>;
pub fn discover_mods<Ext: GameExt>(mods_dir: &Path, containers: &[&dyn ContainerFormat], sources: &mut SourceMap)
    -> Result<Vec<DiscoveryEntry<Ext>>, KitError>;
pub enum DiscoveryEntry<Ext> { Pack(Pack<Ext>), Invalid { label, error }, Ignored { label, reason } }

pub fn load<Ext: GameExt>(schema: &ContentSchema, packs: &[&Pack<Ext>], sources: &mut SourceMap)
    -> Result<Content, Report>;
pub fn check<Ext: GameExt>(schema: &ContentSchema, packs: &[&Pack<Ext>], sources: &mut SourceMap) -> Report;  // = load().err()
pub struct Content { pub records, pub assets: BTreeMap<RelPath, AssetSource>, pub packs: Vec<PackFiles>, .. }
impl Content { pub fn table<T: 'static>(&self, handle: &TableHandle<T>) -> Option<&Table<T>>; }
```

Discovery accounts for every entry in `mods/`. Each one becomes a pack, an
`Invalid` (with its typed error), or an `Ignored` (a folder with no
descriptor, or a file no container claims). A legacy `pack.json` gives
`LegacyManifest { found }`, even when a `mod.json` sits next to it.

`SourceMap::parse` counts parses per `(source, path)`. The tests assert that a
load parses each file exactly once. `Content::packs` records the role of every
file a pack contributed, as the loader used it, and E6 decides saves from
that list.

## E2: three consumer proofs

Each consumer lives in its own crate and uses only `reborn_kit`'s public API.
The synthetic consumer was written after the kit and the other two consumers
were committed as a checkpoint. After it was finished, `git diff --stat
<checkpoint> -- reborn-kit/` was empty: **zero kit edits for a third
consumer**. That checkpoint was squashed into the single spike commit. PSIV
and Pendulum were written alongside the kit, so their proof is weaker but
still real: the kit has no game-specific code, and each game's tables, codecs,
policy and settings live in its consumer crate.

### PSIV (`consumers/psiv`, 20 tests)

- **Numeric ids, dense tables.** `items.json` and `text/dialogue.json` are
  `KeyedArray { dense: true }`. Adds go at the end only; deletes are refused
  (`DenseKeyGap`, `DeleteNotAllowed`). Test:
  `dense_tables_append_only_at_the_end_and_never_delete`.
- **Dialogue `replace` / `lines` / `keep_portrait`.** `DialogueCodec` matches
  `dialogue_patch.rs` semantics:
  - `replace` rewrites segments, pages and text together and must match a
    segment;
  - `lines` rebuilds the entry, keeping a leading portrait unless
    `keep_portrait: false`;
  - both at once is refused.

  Errors are typed (`DialogueError`). `encode` returns the smallest shorthand
  that round-trips: it shrinks a single changed segment to its differing
  middle (`[["Port Vell", "Vell Harbor"]]`), otherwise it uses `lines`.
  Tests: `dialogue_*`.
- **Map-art palette redirect.** `PaletteCodec` makes PSIV's implicit
  `map_update_images` reconciliation explicit: `{"palette": {"maps/x.png":
  "live" | "baked"}}`. `live` requires the `_indices.png` to be at least as
  new as the art (`StaleIndex`, `MissingIndex`, using the asset layers in
  `CodecCx`). A PNG-only pack needs no patch: `consumer_psiv::map_image`
  resolves the stale redirect from asset layers at read time and leaves
  records untouched, so the pack stays art-only (E6). Tests:
  `palette_shorthand_checks_layers_and_round_trips`,
  `replaced_art_without_an_index_shows_the_art_without_touching_records`.
- **Shareability guard.** See E6.
- **Settings v1 and v2.** See E9.

### Pendulum (`consumers/pendulum`, 12 tests)

- **String ids** in `factions.json`, `npcs/*.json` (one record per file, keyed
  by its `id`) and the **merged dialogue directory** `dialogue/*.json`. In
  the merged directory every file is an object of lines, and a key repeated
  across files is a `DuplicateRecord`. Cross-references
  (`npc.faction -> factions`, `line.speaker -> npcs`) are checked after every
  pack merges.
- **`ContentStack` + `validate_packs` collapse into one call.**
  `consumer_pendulum::mount` runs `discover_mods`, then `resolve`, then
  `load`, in about 40 lines with no sorting or discovery logic of its own.
  `mount_and_settings.rs` shows new packs mounting enabled in rule order, and
  a rule-breaking player order being refused with a one-click suggestion that
  mounts once accepted.

### Synthetic league (`consumers/synth`, 8 tests)

The synthetic consumer covers nested maps (deep-merged uniform maps),
composite keys (`team/slot`), a merged roster directory, a toy `*.pak`
container plugged into discovery, and the five TSB shapes:

| Shape | How | Test |
|---|---|---|
| 1. Slot-typed records | `RosterValidator` reads the slot from the key and decodes `Player<Passing \| Running \| Kicking>`; an unknown slot is a typed `UnknownVariant` | `shape_1_*` |
| 2. Aggregate byte budget | `Budget { field: "/name", limit: 96, measure: len + 1 }`; the error lists pack-written contributors, largest first | `shape_2_*` |
| 3. Closed-scale ratings | `Rating` decodes only values on an invented ladder; others are `InvalidValue` at the exact pointer | `shape_3_*` |
| 4. Post-merge cross-refs | depth charts name `(team, starter)`; a later pack may add the player an earlier pack names, and deleting a referenced player is `DanglingReference` | `shape_4_*` |
| 5. Read-only code-backed seam | `ReadOnlyField { field: "/overall", capability: "computed by the season simulator" }` rejects merges and `$add`s alike | `shape_5_*` |

## E2: the seven Pendulum defects

All seven are in `consumers/pendulum/tests/defects.rs`. Six were
mutation-checked by injecting the old behaviour into the kit and seeing the
test fail, then restoring the kit:

| # | Defect in today's Pendulum | Kit behaviour | Test | Mutation that makes it fail |
|---|---|---|---|---|
| 1 | `apply_record_table` treats `{"_delete": false}` as a silent no-op | `$delete` must be `true` (`DeleteMarkerNotTrue` at `/key/$delete`); the old `_delete` key is an `UnknownField` | `defect_1_delete_false_is_rejected_not_ignored` | `$delete: false` returns `Ok` |
| 2 | `discover_packs` drops invalid `pack.json` (`.ok()?`) and duplicate ids (`continue`) | every entry is a pack, `Invalid` or `Ignored`; duplicates block the plan and name both sources | `defect_2_discovery_reports_every_folder_and_duplicate` | discovery drops `Invalid` entries |
| 3 | `find_json_key_location` substring-searches lines | locations come from parsed tokens; a decoy value spelling the key on an earlier line does not move `file:4:5` | `defect_3_locations_are_structural_not_textual` | (not injectable: there is no text search to restore) |
| 4 | `ContentStack::mount` and `validate_packs` are separate paths | `check` is `load().err()`; same report, one parse per file per run | `defect_4_one_loader_for_mounting_and_checking` | `check` returns an empty report |
| 5 | `collect_dir_files` keys by stem, `load_dir_records` by inner id: silent overwrites | same id under another file name, merged-directory key collisions, `$add` of an existing key and the same key in two patch files are all errors | `defect_5_same_id_under_different_file_names_is_a_duplicate` | record insert overwrites |
| 6 | `PackManifest` has no `deny_unknown_fields` | unknown core and game-block fields are rejected at their pointer; a foreign namespace is `WrongGame` | `defect_6_unknown_manifest_fields_are_rejected` | manifest decoded leniently |
| 7 | `schema_version` defaults to 1 and is never compared | required, numeric and within `1..=1`; a newer version reports itself before its unknown fields | `defect_7_schema_version_is_required_and_checked` | version comparison skipped |

## E3: resolver

`resolver/` is pure. It does no I/O and has no game knowledge.

```rust
pub struct ModEntry { pub id: PackId, pub enabled: bool }          // the saved list, in order
pub struct ModInfo { pub id, pub version, pub kind, pub relations, pub source }   // ModInfo::of(&pack)
pub enum Candidate { Valid(ModInfo), Invalid { source: String, error: KitError } }
pub struct ResolveInput<'a> { pub default_root: Option<&'a ModInfo>, pub candidates: &'a [Candidate],
                              pub entries: &'a [ModEntry] }
pub enum Strategy { Lexicographic, MinimalDisplacement }
pub fn resolve(input: &ResolveInput<'_>, strategy: Strategy) -> ResolvedPlan;

pub struct ResolvedPlan {
    pub status: PlanStatus,                  // Ready | NeedsReorder | Blocked
    pub root: Option<PackId>,
    pub load_order: Vec<PackId>,             // root then overlays; empty unless Ready
    pub entries: Vec<ModEntry>,              // normalized list to persist
    pub rows: Vec<PlanRow>,                  // every candidate with a RowState, for the UI
    pub adjustments: Vec<Adjustment>,        // NewModEnabled, NewModPlaced, StaleEntryDropped, DuplicateEntryDropped, RootReplaced
    pub violations: Vec<Vec<Edge>>,          // each a minimal cycle: rule edge(s) + one PlayerOrder edge
    pub suggestion: Option<Suggestion>,      // { entries, displacement: { inversions, moved } }
    pub conflicts: Vec<Conflict>,
    pub missing: Vec<MissingDependency>,     // Absent | Disabled | Incompatible { found } | RootCannotRequire
    pub errors: Vec<PlanError>,              // InvalidPack, DuplicateId, RootInMods, NoRoot,
                                             // MultipleTotalConversions, LoadBeforeRoot, RuleCycle { edges }
}
pub struct Edge { pub from: PackId, pub to: PackId, pub kind: EdgeKind }   // `from` loads before `to`
pub enum EdgeKind { Requires, LoadAfter, LoadBefore, PlayerOrder }
pub fn move_entry(entries: &mut Vec<ModEntry>, id: &PackId, index: usize) -> bool;
pub fn set_enabled(entries: &mut [ModEntry], id: &PackId, enabled: bool) -> bool;
```

How the resolver applies the owner's decisions:

- **New packs start enabled.** Packs not in the saved entries are appended in
  id order with `enabled: true`, and each one is reported as `NewModEnabled`.
- **A rule-breaking player order is refused, never silently reordered.** If
  the player's own arrangement breaks a rule, the plan is `NeedsReorder`.
  `entries` stay exactly as saved, nothing loads, and `suggestion` is the
  one-click fix (test
  `a_player_order_that_breaks_a_rule_is_refused_not_reordered`). When only
  *new* packs need placing, B places them with the player's relative order
  held fixed (`NewModPlaced`) and stays `Ready`; A refuses.
- **Cycles name every edge and its kind.** A pure-rule cycle (Tarjan SCC,
  shortest cycle from the smallest id) is a `RuleCycle` listing every edge
  with every kind on it. A player-order violation is reported as a minimal
  cycle that includes the `PlayerOrder` edge.
- **UI-ready.** `rows` + `entries` + `adjustments` + problems + `suggestion`
  are everything a mod manager shows. The sort and discovery logic in
  `psiv-godot/src/mod_ui/manager_state.rs` and
  `pendulum-client/src/mod_manager.rs` can be deleted. Pendulum's `mount`
  above is the proof of size.

Properties are asserted across the whole matrix (`tests/resolver_matrix.rs`):

- every suggestion is a fixpoint: resolving it gives `Ready` with identical
  entries and no adjustments;
- `Ready` plans are idempotent;
- every `Ready` load order satisfies every rule;
- B never displaces more than A;
- B keeps disabled entries in their slots.

### The two tie-breakers

- **A, lexicographic Kahn.** Among packs the rules leave free, the smallest id
  goes first. It is canonical and ignores the player's arrangement. Like
  PSIV's auto-sort, it sorts disabled entries too, but only active packs'
  rules constrain the order. (The first pushed version fell back to a plain
  id sort when a disabled pack closed a cycle, which broke active rules;
  scenario `disabled-rules-ignored` now pins the fix. PSIV's auto-sort
  counts disabled packs' rules and fails on that cycle.)
- **B, minimal displacement.** It picks the rule-satisfying order with the
  fewest pairwise inversions (Kendall tau) against the player's order, breaking
  ties by the player position of the earliest differing pack.
  - Up to `EXACT_LIMIT = 16` active packs, it is exact: a dynamic program
    over subsets, checked against brute force on 300 random DAGs.
  - Above 16, it runs a stable Kahn keyed by player position, followed by
    insertion local search. Measured against the same DP run without the
    size limit (`order.rs` tests):
    - 2 to 10 packs, 400 random DAGs: matched the optimum 399 times;
    - 17 to 20 packs (where it actually runs), 48 random DAGs at three rule
      densities: matched 46 times, worst gap 2 inversions. An earlier
      12-DAG draw of the same test matched only 9 of 12, so treat the rate
      as roughly 80 to 95 percent, not a fixed figure.

    It was never better than the optimum, which would be impossible. Above
    20 packs it is unmeasured; block moves or a larger `EXACT_LIMIT` (the DP
    at 20 packs is a 4 MiB table) are the obvious next steps.
  - Disabled entries keep their absolute slots.

PSIV's auto-sort today (`psiv-data/src/mods/inventory.rs`,
`auto_sort_mod_order`) is *neither* A nor B. It is a stable Kahn over all
entries, keyed by draft index, using `dependencies` only. The matrix shows it
as a third, informational column, run over the same rules.

### Scenario matrix

This table is generated by `examples/resolver_matrix.rs` from the scenarios in
`tests/support/matrix.rs`. Every cell is also an exact expectation in the
test. `x<y kind` means x loads before y because of `kind`, `~id` is a disabled
entry, `inv` is pairwise inversions against the player's order, and `moved`
is packs outside the longest run kept in order.

<!-- e3-matrix:begin -->
| # | Scenario | Setup | A: lexicographic Kahn | B: minimal displacement | PSIV auto-sort today |
|---|---|---|---|---|---|
| 1 | `empty` | base only, nothing in mods/ | ready: base | ready: base | n/a |
| 2 | `valid-order-kept` | no rules; saved c a b | ready: base c a b | ready: base c a b | n/a |
| 3 | `new-mods-enabled` | saved b; a and c newly dropped in | ready: base b a c; +a; +c | ready: base b a c; +a; +c | n/a |
| 4 | `requires-reversed` | ui requires lib; saved ui lib | refuse; suggest lib ui (inv 1, moved 1); breaks [lib<ui requires, ui<lib player_order] | refuse; suggest lib ui (inv 1, moved 1); breaks [lib<ui requires, ui<lib player_order] | lib ui (inv 1) |
| 5 | `bystanders` | x load_after y; saved zeta x alpha y | refuse; suggest alpha y x zeta (inv 5, moved 2); breaks [y<x load_after, x<y player_order] | refuse; suggest zeta alpha y x (inv 2, moved 1); breaks [y<x load_after, x<y player_order] | zeta alpha y x (inv 2) |
| 6 | `greedy-trap` | x1, x2 load_after y; saved x1 x2 a y | refuse; suggest a y x1 x2 (inv 4, moved 2); breaks [y<x1 load_after, x1<y player_order]; breaks [y<x2 load_after, x2<y player_order] | refuse; suggest y x1 x2 a (inv 3, moved 1); breaks [y<x1 load_after, x1<y player_order]; breaks [y<x2 load_after, x2<y player_order] | a y x1 x2 (inv 4) |
| 7 | `load-before-broken` | a load_before b; saved b a | refuse; suggest a b (inv 1, moved 1); breaks [a<b load_before, b<a player_order] | refuse; suggest a b (inv 1, moved 1); breaks [a<b load_before, b<a player_order] | a b (inv 1) |
| 8 | `new-dep-placed` | saved ui; lib (required by ui) newly dropped in | refuse; suggest lib ui (inv 1, moved 1); +lib; breaks [lib<ui requires, ui<lib player_order] | ready: base lib ui; +lib; placed lib@0 | lib ui (inv 1) |
| 9 | `new-early-patch` | saved m n; new early load_before m | refuse; suggest early m n (inv 2, moved 1); +early; breaks [early<m load_before, m<early player_order] | ready: base early m n; +early; placed early@0 | n early m (inv 2) |
| 10 | `new-mod-splits-player-pair` | saved p q; new n load_after q, load_before p | refuse; suggest q n p (inv 2, moved 1); +n; breaks [n<p load_before, p<n player_order] | refuse; suggest q n p (inv 2, moved 1); +n; breaks [n<p load_before, p<n player_order] | q n p (inv 2) |
| 11 | `disabled-keeps-slot` | c load_before a; saved a ~d b c | refuse; suggest b c a ~d (inv 2, moved 1); breaks [c<a load_before, a<c player_order] | refuse; suggest b ~d c a (inv 2, moved 1); breaks [c<a load_before, a<c player_order] | ~d b c a (inv 2) |
| 12 | `missing-absent` | ui requires lib, not installed | blocked; missing lib for ui (absent) | blocked; missing lib for ui (absent) | n/a |
| 13 | `missing-disabled` | ui requires lib, lib disabled | blocked; missing lib for ui (inactive) | blocked; missing lib for ui (inactive) | n/a |
| 14 | `incompatible-version` | ui requires lib ^2; lib is 1.4.0 | blocked; missing lib for ui (found 1.4.0) | blocked; missing lib for ui (found 1.4.0) | n/a |
| 15 | `conflict` | a conflicts b (any version) | blocked; conflict a x b | blocked; conflict a x b | n/a |
| 16 | `rule-cycle` | a requires b, b load_after c, c load_after a | blocked; cycle [a<c load_after, c<b load_after, b<a requires] | blocked; cycle [a<c load_after, c<b load_after, b<a requires] | n/a |
| 17 | `total-conversion` | tc (total conversion) enabled with overlay o | ready: tc o; root base->tc | ready: tc o; root base->tc | n/a |
| 18 | `two-total-conversions` | tc1 and tc2 both enabled | blocked; total conversions tc1 tc2 | blocked; total conversions tc1 tc2 | n/a |
| 19 | `replaced-root-dependency` | tc enabled; o requires base | blocked; root base->tc; missing base for o (inactive) | blocked; root base->tc; missing base for o (inactive) | n/a |
| 20 | `stale-and-repeated` | saved gone a a b; gone was removed | ready: base a b; stale gone; dup-entry a | ready: base a b; stale gone; dup-entry a | n/a |
| 21 | `duplicate-id` | two folders declare id a | blocked; duplicate a in mods/a-v1, mods/a-v2 | blocked; duplicate a in mods/a-v1, mods/a-v2 | n/a |
| 22 | `invalid-manifest` | a valid, mods/broken has no mod.json | blocked; invalid mods/broken | blocked; invalid mods/broken | n/a |
| 23 | `load-before-root` | o load_before base | blocked; o load_before root base | blocked; o load_before root base | n/a |
| 24 | `base-in-mods` | a second base-kind pack dropped into mods/ | blocked; +other-base; root kind in mods: other-base | blocked; +other-base; root kind in mods: other-base | n/a |
| 25 | `disabled-rules-ignored` | a load_after b and d; d load_after a; d disabled; saved a b ~d | refuse; suggest b a ~d (inv 1, moved 1); breaks [b<a load_after, a<b player_order] | refuse; suggest b a ~d (inv 1, moved 1); breaks [b<a load_after, a<b player_order] | cycle error (disabled packs' rules count) |
| 26 | `large-heuristic` | 18 packs saved m18..m01; m18>m03, m10>m05, m13>m01 (load_after) | refuse; suggest m01 m02 m03 m04 m05 m06 m07 m08 m09 m10 m11 m12 m13 m14 m15 m16 m17 m18 (inv 153, moved 17); breaks [m05<m10 load_after, m10<m05 player_order]; breaks [m03<m18 load_after, m18<m03 player_order]; breaks [m01<m13 load_after, m13<m01 player_order] | refuse; suggest m17 m16 m15 m14 m12 m11 m09 m08 m07 m06 m05 m10 m04 m03 m18 m02 m01 m13 (inv 31, moved 3); breaks [m05<m10 load_after, m10<m05 player_order]; breaks [m03<m18 load_after, m18<m03 player_order]; breaks [m01<m13 load_after, m13<m01 player_order] | m17 m16 m15 m14 m12 m11 m09 m08 m07 m06 m05 m10 m04 m03 m18 m02 m01 m13 (inv 31) |
<!-- e3-matrix:end -->

### Recommendation: Strategy B (minimal displacement)

- **Respect for the player's work.** B never displaces more than A in any
  scenario (asserted), and where they differ it is far gentler:
  - `bystanders`: 2 vs 5 inversions;
  - `greedy-trap`: 3 vs 4;
  - `large-heuristic`: 31 vs 153 inversions, 3 vs 17 packs moved.

  A one-click suggestion that reshuffles 17 packs to fix 3 rules is not a
  suggestion a player can review.
- **Disabled packs stay where the player put them** (`disabled-keeps-slot`).
  A sorts them away, so re-enabling one later puts it somewhere new.
- **New packs just work.** A pack dropped into `mods/` whose rules need a
  position is placed silently but visibly (`NewModPlaced`) without touching
  the player's arrangement (`new-dep-placed`, `new-early-patch`). When a new
  pack genuinely conflicts with the player's order
  (`new-mod-splits-player-pair`), B refuses like A. In the matrix A refuses
  every such drop-in, but only because this prototype gives the placement
  step to B alone. A could be given the same step, but placing into the
  player's arrangement is exactly what makes it stop being canonical, its
  one advantage.
- **Better than today's auto-sort too.** Greedy stable Kahn falls into the
  `greedy-trap` (4 inversions vs 3). In `new-early-patch` it reorders the
  player's own `m`/`n` pair, which B never does.
- **Cost is bounded and deterministic.** The exact DP is `O(2^n * n)` for
  n <= 16. Larger sets use a heuristic that matched the optimum in 46 of 48
  measured cases at 17 to 20 packs (worst gap 2 inversions); it is
  unmeasured beyond that. Ties are broken by player position, so the result
  is reproducible.
- **What A offers instead.** Canonical order: the same set always sorts the
  same way. The plan's `entries` already make a shareable, reproducible list,
  so this is not needed.

## E6: pack kinds and saves

`PackKind { Base, Sandbox, TotalConversion, Overlay }` replaces
`replaces_base: bool` and the separate `overlay_tc.rs` path:

- every root kind supplies whole tables;
- every overlay supplies patches and assets;
- the resolver picks the root: an enabled total conversion replaces the
  default root (`RootReplaced`), and two enabled total conversions are a
  `MultipleTotalConversions` error.

An overlay applies over a TC exactly as it does over base
(`total_conversions_are_roots_by_kind_not_a_flag`). A manifest that still
says `replaces_base` is an unknown field at `/replaces_base`.

```rust
pub struct AssetPattern { pub dir: &'static str, pub extensions: &'static [&'static str] }  // "maps/*" style
pub struct PresentationPolicy { pub patterns: &'static [AssetPattern] }
pub enum SaveCause { Root { kind }, Patch { target }, Extra { path }, Asset { target }, GameExtension }
pub enum SaveScope { Vanilla, Profile { slug: String } }
pub struct SavePlan { pub scope: SaveScope, pub art_only: Vec<PackId>, pub affecting: Vec<(PackId, Vec<SaveCause>)> }
pub fn save_plan(content: &Content, policy: &PresentationPolicy) -> SavePlan;
pub fn save_dir(saves_root: &Path, scope: &SaveScope) -> PathBuf;   // Vanilla -> saves_root itself
pub fn profile_slug(ids: &[&PackId]) -> Option<String>;              // PSIV's algorithm, unchanged

pub enum ShareNotice { IdenticalRootAsset { path }, ReplacedRootAsset { path },
                       WholeRootArray { table, key, pointer } }      // is_warning(): only the identical copy
pub fn audit_shareability<Ext: GameExt>(schema, overlay, root, root_content, sources) -> Result<Vec<ShareNotice>, KitError>;
pub fn ensure_shareable<Ext: GameExt>(schema, pack, root, root_content, sources) -> Result<Vec<ShareNotice>, ShareError>;
```

The four invariants, each with its test in
`consumers/psiv/tests/pack_kinds_and_saves.rs`:

1. **The PSIV shareability guard is preserved.**
   - A `Base` pack is never shareable (`ShareError::BaseKind`).
   - A byte-identical copy of a root asset is refused
     (`ShareError::Leaks([IdenticalRootAsset])`).
   - A replaced asset and a wholesale replacement of a non-empty root array
     are notes the author must attest to.

   These match `audit_mod_shareability` and `is_warning` in
   `psiv-data/src/mods/diff.rs`. Test: `shareability_guard_is_preserved`.

   Only that `mod check` audit is ported. The strict `mod diff` refusal
   (unkeyed base arrays, resized grids and changed base binaries need
   `--allow-derived`) is not prototyped: a patch that replaces a whole
   `segments` array passes `ensure_shareable` with only a
   `WholeRootArray` note. The seam for it is the codec: when a `ShorthandCodec`'s
   `encode` returns `None` (`RoundTrip::Declined`), a diff tool would refuse
   there rather than emit raw root data.
2. **The pack descriptor is separate from the build `manifest.json`.** The
   descriptor is always `mod.json`. PSIV's `manifest.json` is an ordinary
   table, with its hash field read-only (`written by the pack builder from
   its input`).
   - A folder with only `manifest.json` is `MissingManifest`.
   - A `mod.json` carrying build-manifest fields is rejected at `/maps`.
   - Patching the hash is `ReadOnlyField`.

   Test: `the_descriptor_is_mod_json_and_never_the_build_manifest`.
3. **Vanilla saves stay in `saves/`.** A `Base` root with only art-only
   overlays gives `SaveScope::Vanilla`, and `save_dir` returns the saves root
   itself. A profile is always `saves/mods/<slug>`. The base id never enters a
   slug, while non-base roots do (`starter`), so sandbox or TC saves never
   share `saves/`. Tests:
   `art_only_packs_keep_vanilla_saves_even_when_they_retire_a_palette_redirect`,
   `non_base_roots_never_share_the_vanilla_folder`.
4. **Art-only is file-verified.** `save_plan` reads the loader's own list of
   files each pack contributed (`Content::packs`, with each file's role),
   never a manifest flag and never a second directory walk. A pack is
   art-only only if every file is an asset matching the game's presentation
   patterns *and* its game extension does not affect saves. Any of the
   following isolates saves:
   - a record patch;
   - an extra-directory file;
   - an asset outside the patterns;
   - a save-affecting game extension (PSIV's `entry_map`).

   The plan lists every cause. A PNG-only pack that retires a live-palette
   redirect keeps vanilla saves, because the redirect is resolved at read
   time, not written. Tests: `any_data_change_isolates_saves_and_says_why`,
   `a_game_extension_that_changes_saves_isolates_an_art_only_pack`.

## E9: unified settings

One layout for every game:

```json
{ "format_version": 3,
  "mods": { "root": null, "entries": [ { "id": "bigger-shops", "enabled": true } ] },
  "game": { "graphics": { }, "audio": { } } }
```

```rust
pub trait GameSettings: Serialize + DeserializeOwned + Default + Clone + 'static {
    const LEGACY_VERSION_KEY: Option<&'static str> = None;   // e.g. Pendulum's "version"
    const MISSING_VERSION: Option<u32> = None;               // Pendulum: a file without a version is v1
    fn migrations() -> Chain<Settings<Self>>;
}
pub struct Settings<G> { format_version: u32, pub mods: ModSettings, pub game: G }  // deny_unknown_fields
pub struct ModSettings { pub root: Option<PackId>, pub entries: Vec<ModEntry> }

// Typed, contiguous-by-construction migrations:
Chain::<V1>::start(1, DecodeMode::Strict)
    .then::<V2>(DecodeMode::Strict, v1_to_v2)                   // fn(V1, &MigrationContext) -> Result<V2, MigrationError>
    .then::<Settings<PsivSettings>>(DecodeMode::Strict, v2_to_unified)
pub struct MigrationContext { pub packs: Vec<KnownPack> }      // KnownPack { id, kind, path, enabled_by_default }

pub fn load<G: GameSettings>(path: &Path, cx: &MigrationContext) -> Loaded<G>;
pub struct Loaded<G> { pub settings: Settings<G>, pub from_file: bool, pub persistence: Persistence, pub notices: Vec<Notice> }
pub enum Persistence { Writable(SettingsFile), Locked(Arc<LockReason>) }
impl SettingsFile { pub fn save<G: GameSettings>(&mut self, settings: &Settings<G>) -> Result<(), SaveError>; }
```

A step whose input type does not match the previous output does not compile,
and versions cannot skip. Saving a locked file is impossible by type: only
`Persistence::Writable` holds a `SettingsFile`, and only `load` creates one.

### Load decisions (PR #51 invariants, re-read at its latest commit)

| File state | Settings | Persistence | Disk |
|---|---|---|---|
| missing | defaults | writable | untouched (not created) |
| unreadable (I/O error) | defaults | locked (`Unreadable`) | untouched |
| newer `format_version` | the parts this build understands (lenient), else defaults | locked (`Newer`), notice lists ignored keys | untouched |
| older than the oldest migration | defaults | locked (`TooOld`) | untouched |
| not UTF-8, not JSON, no usable version, wrong layout, unmigratable | defaults | writable | moved to `settings.json.damaged`, `-2`, `-3`... (never overwriting; dangling symlinks skipped); notice names the backup |
| damaged and the move fails | defaults | locked (`BackupFailed`) | untouched |
| legacy version | migrated in memory | writable; notice `Migrated { from, to, dropped }` | untouched until the first save, which first keeps `settings.json.v<N>.bak` |

A UTF-8 BOM is stripped first.

Saves follow these steps:

1. Follow symlinks and keep the link.
2. Refuse a directory or a read-only target without replacing it.
3. Write a unique `settings.json.<pid>-<seq>.tmp`, opened with `create_new`
   and carrying the existing permissions, then `sync_all` it.
4. Rename it over the target and sync the parent directory.
5. On failure, remove only the temp file. A stale fixed-name
   `settings.json.tmp` is left alone.

Tests: `reborn-kit/src/settings/tests.rs` (toy game, 10 tests) and both
consumers.

### Game migrations

- **PSIV v1 -> v2 -> v3.** v1 (`git show 743c48ac^:rust/psiv-data/src/settings.rs`)
  lacks v2's additive fields, so the step fills defaults. v2's `{enabled,
  disabled, load_order}` becomes explicit entries:
  - listed ids first, in order, then every other known pack by id. PSIV
    sorts unlisted packs by `(manifest.order, id, root)`; `KnownPack` has no
    `order`, so the prototype differs whenever two unlisted packs carry
    different `order` values;
  - a pack is active when it is not disabled and is either explicitly enabled
    or enabled by its legacy descriptor (`KnownPack::enabled_by_default`).

  An id both enabled and disabled was a validation error in PSIV, so it is a
  `MigrationError`: the file is kept aside, not guessed at. Every discovered
  pack gets an explicit entry, so "new packs start enabled" does not switch on
  a pack the player left off. The migrated entries resolve `Ready` with no
  adjustments (`migrated_entries_resolve_without_new_pack_surprises`).
- **Pendulum v1 -> v2.** v1 was written without `deny_unknown_fields`, so it
  decodes leniently, and dropped keys are reported (`/launcher_seen` in the
  fixture). `pack_order` names packs by id *or* folder path, root first:
  - a base or sandbox first entry becomes `mods.root`;
  - a total conversion first entry becomes an enabled entry;
  - the remaining listed overlays become enabled entries;
  - every other discovered overlay or TC becomes a *disabled* entry (it was
    not mounted).

  A name matching no discovered pack, a repeated pack, an overlay in first
  position, or a root after the first is a `MigrationError`. The file is
  kept aside, matching `resolve_saved_pack_order`'s refusal.

The fixtures (`consumers/*/tests/fixtures/settings_v*.json`) are invented
values written to each schema. No real player settings file was available or
copied. Each consumer models a representative subset of the sections (enough
to show additive defaults and the mod-list conversion); a real port would
reuse the full section structs.

## Findings

Defects found in today's code while reading it (not fixed here; this spike
lands nothing outside `experiments/`):

1. PSIV `manager_state.rs`, `prevalidate_and_persist_draft`, does
   `PlayerSettings::load_or_default(path).unwrap_or_default()` and then saves.
   That overwrites a newer-version or corrupt `settings.json`, the exact case
   PR #51 fixed for Pendulum. E9's typed `Persistence` makes it unrepresentable.
2. PSIV's "PSIV today" auto-sort is index-keyed stable Kahn, not
   lexicographic (see E3). It honours only `dependencies`, and it reorders
   unrelated player pairs in `new-early-patch`.
3. PSIV isolates saves for any active mod, art-only or not. E6 keeps art-only
   mods on vanilla saves.
4. The seven Pendulum defects above, plus Pendulum's `pack_order` mixing
   paths and ids (handled by migration).

Kit frictions found while writing the consumers (the real kit should address
these):

1. `KitError` is about 168 bytes, so a consumer function returning
   `Result<_, KitError>` trips `clippy::result_large_err` (Pendulum's `mount`
   allows it with a reason). Box the location and large variants in the real
   kit.
2. `SchemaError::BadLayout` also covers a malformed ref/read-only/budget
   pointer. Pendulum first wrote `fields: &["faction"]` instead of
   `"/faction"`, and schema validation caught it, but under a misleading
   name. Add a `BadPointer` variant.
3. `KeyedArray { at: "/maps" }` reads only the array at `at`, so sibling
   top-level keys in that file are ignored. Not fail-closed: the real kit
   should reject siblings.
4. A read-only field is also refused in `$add`, so code-backed fields must be
   optional in record types (synth `overall: Option<Rating>`). This is
   intended, but it has to be documented for consumers.
5. A composite key is one JSON-pointer token, so its `/` is escaped:
   `/rosters/harbor~1qb1/ratings/arm`. This is correct RFC 6901, but UIs
   should unescape for display.
6. Lenient decoding initially could not read newer files into
   `deny_unknown_fields` types; serde's derive rejects unknown keys before the
   decoder sees them. Fixed before the freeze: lenient `deserialize_struct`
   strips undeclared keys and reports them.
7. `KnownPack::enabled_by_default` was a kit edit the PSIV consumer forced
   (PSIV v2 settings fall back to each descriptor's `enabled`). The
   zero-kit-edit claim holds for the synthetic consumer only.
8. A bad pack id or semver string in `mod.json` surfaces as
   `DecodeErrorKind::Custom(String)`, distinguishable from other custom
   decode errors only by its pointer. The real kit should give these their
   own typed kinds.

## Open questions

1. **Existing PSIV `mod.json` files.** They carry `enabled`, `order` and
   `dependencies`, which this descriptor does not declare, so each one gets
   a generic unknown-field error, and the kit cannot honour a pack shipped
   with `enabled: false`. A real port needs a descriptor migration (or a
   legacy decoder that maps `dependencies` to `requires`) before discovery
   rejects them.
2. **Existing save profiles.** PSIV keys `saves/mods/<slug>` by the full
   active list. E6 keys it by save-affecting packs only, so a player who ran
   art-only packs alongside data packs would not find their saves. Moving
   or aliasing old profile folders needs a decision.
3. **`ModSettings.root` is not read by `resolve`.** The consumer has to map
   it to `ResolveInput::default_root` itself, and no test covers that path.

## Test inventory

Everything below is a local run in this workspace; there is no CI for
`experiments/`.

| Crate | Tests |
|---|---|
| `reborn-kit` unit (json, source, resolver order, saves, settings) | 35 |
| `reborn-kit` `tests/resolver_matrix.rs` (26 scenarios, properties, DESIGN sync) | 11 |
| `consumer-psiv` | 20 |
| `consumer-pendulum` | 12 |
| `consumer-synth` | 8 |
| **Total** | **86** |
