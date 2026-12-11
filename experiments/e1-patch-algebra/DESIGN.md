# Patch engine spike: E1 algebra, E4 provenance, E8 schema equivalence

A standalone prototype of the patch engine for a game-independent modding
kit. It holds no game code and no cartridge data. Every fixture is synthetic,
and the differential tests read local packs only at run time and report
counts. It is deliberately not part of the PSIV workspace (`[workspace]` in
`Cargo.toml`). Every result below is from local runs on one machine; no CI
ran this crate.

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace                       # 59 tests, ~15 s
cargo run --release --bin provenance_bench   # E4 timings
```

## Layers

| Layer | Module | Depends on the base? |
|---|---|---|
| Spec: types, tables, documents, budgets, `validate_spec` | `ty`, `ty/validate` | no |
| Codec: wire JSON ⇄ logical `Node` | `codec`, `node`, `key`, `num` | no |
| Parse: patch JSON → typed `Patch` AST | `patch` | **no** (the fuzz and schema surface) |
| Apply: `Patch` onto a `Node` | `apply` | yes |
| Diff: minimal `Patch` from base to edited | `diff` | yes |
| Compose: mods, load order, history, ledger | `compose`, `provenance` | yes |
| Post-merge constraints: refs, budgets | `constraints` | yes |
| Draft 2020-12 schemas from the same spec | `schema` | no |
| Fuzz entrypoints (`json`, `patch_bytes`, `doc_bytes`) | `fuzz` | no |

Parsing is context-free, so a patch is accepted or rejected without seeing
any base. That property lets the JSON Schema and the parser be compared at
all. Base-dependent failures (`UnknownKey`, `UnknownDeleteKey`,
`FieldNotInVariant`, `ForbiddenResize`, …) are `ErrorClass::Apply`, and a
schema is never expected to catch them.

## E1: the algebra

### Paths, keys and the reserved namespace

- Paths are structured (`Vec<Seg>`: document, file, field, key, cell,
  element, directive) and never dot-joined, because real keys contain dots.
  Errors gain their path while unwinding, and the hot path borrows (`SegRef`).
- Every key starting with `$` is reserved. A data field or record key that
  starts with `$` is `ReservedKey` in base data and in patches. No local pack
  uses one (survey: 0 hits).
- Key atoms have one spelling each. Integers are `0|[1-9][0-9]{0,d-1}`
  (d ≤ 15, so within ±(2^53−1)). Strings are `[a-z0-9_][a-z0-9_.]{0,L-1}`.
  Composite keys join atoms with `:` in names (`bears:2`) and are arrays as
  values (`["bears", 2]`). `007`, `+7`, `7.0` and `Bad` are rejected, so the
  same record cannot be named two ways.

### One table, three encodings

`Table` is one logical form: records by key, plus order and merged-directory
homes. The wire encodings are:

| Encoding | Wire | Order |
|---|---|---|
| Keyed array, stable | `[{"id": 7, …}, …]` | surviving base records in base order, then added records sorted by key |
| Keyed array, dense | `[{…}, {…}]` (key = index, implicit or checked) | positional; delete only at the tail, add only contiguously at the tail (`DenseTail`, `DenseGap`) |
| Map object | `{"<key>": {…}}` | key order |
| Merged directory | many map-object files | key order; each record remembers its home file |

The patch text is identical in every encoding:

```json
{ "<key>": { sparse row edit },
  "$add": { "<key>": complete row },
  "$delete": [ key value, … ] }
```

The alternative is `{"$replace": whole table}`. In a merged directory, a
record added by `mods/x.json` lives in `x.json`, while edits and deletes go
to the record's base file. Two base files defining one key are a hard error
(`DuplicateKeyAcrossFiles`), not "later file wins".

### Patch forms

| Form | Meaning |
|---|---|
| `{"field": …}` on a struct | sparse edit; other fields untouched |
| scalar, list, `Any`, `Ref` value | whole write |
| `{"$replace": v}` | whole replacement of a composite; must be the only key (see below) |
| `{"$unset": true}` | removes an **optional** field |
| `null` | a **value**, legal only for `Nullable` fields; never means "remove" |
| `{"$add": [...], "$remove": [...]}` on a set | element add/remove; overlap is `AddRemoveOverlap`; removing an absent element is `UnknownSetElement` unless an earlier mod removed it |
| `{"cells": [[r, c, v], …]}` on a grid | sparse cell writes; out of bounds is `CellOutOfBounds`, a repeated cell is `DuplicateCell` |
| tagged union, tag named | whole replacement by the named variant; must be complete |
| tagged union, tag absent | sparse edit; must fit one variant statically (`FieldsSpanVariants`) **and** the current variant at apply time (`FieldNotInVariant`) |

A sparse edit of an absent or `null` composite is `SparseOnAbsent`. Use
`$replace` or a complete value. A spec that would make union bleed possible
is rejected: variant fields must be plain writable, and a field name shared
by two variants must have one definition.

**Whole replacements and unwritable fields** (`tests/replace.rs`):

- A `$replace`, `$add` row or new composite never holds a read-only or
  ungated-capability field; the parser rejects one.
- Apply restores such fields from the value being replaced, at every depth
  where a counterpart exists: the same field, the same union variant, or the
  same table key. A required one with no counterpart is `MissingField`.
- A table replacement obeys the table's add/delete rules
  (`ForbiddenResize`). The keys it drops or adds enter the history, so a
  later `$delete` of a dropped key is a `RedundantDelete` and an edit of one
  is `EditOfDeletedRecord`.
- List items may not contain unwritable fields (`UnwritableInList`), because
  a list is written whole and could never keep them.

### Number policy (per document)

- `IntegerStrict` (default): no float fields. `1.0`, `1e2`, `-0` and `-0.0`
  in integer fields are `IntegralFloat`. serde_json reads `-0` as the float
  −0.0, so it cannot be told apart from `-0.0`.
- `Lenient { width: F32 | F64 }`: float fields canonicalize to the shortest
  decimal that round-trips at that width, and −0 folds to 0. Integral floats
  are accepted in integer fields.
- Integer bounds are limited to ±(2^53−1). Larger literals
  (`9007199254740993`, `18446744073709551615`) are `OutOfRange`, never
  silently rounded.

### Two-tier deletes

History (always kept, even with provenance off) records deleted keys, added
keys, removed set elements and added set elements by mod position.

| Case | Result |
|---|---|
| delete a key that never existed | `UnknownDeleteKey` (fails closed: a typo cannot pass silently) |
| delete a key an earlier mod deleted (or dropped with `$replace`) | `RedundantDelete` conflict (default `Warn`), no error |
| edit a record an earlier mod deleted | `EditOfDeletedRecord { deleted_by }` |
| add a key an earlier mod added | `AddExisting { added_by }` |
| re-add after delete | allowed; it clears the delete history, and in stable order the key moves to the added section |
| one patch edits+deletes, edits+adds or adds+deletes one key | `EditAndDelete` / `EditAndAdd` / `AddAndDelete` |

### Diff

`diff(base, x)` returns the smallest patch, or `None` when nothing changed:

- sparse struct and table edits;
- `$replace` when a union's tag changes;
- `$replace` when grid dimensions change, otherwise `cells`;
- set `$add`/`$remove`;
- `$unset` for a removed optional field;
- `$replace` for a stable table whose new order a sparse patch cannot
  reproduce. The sparse diff still runs first, so its resize and
  writability checks hold.

Every whole-value payload is cut down to what the patch may write. Diff
then checks that applying it onto the base reproduces x exactly. Changes no
patch can make are typed `ErrorClass::Diff` errors:

- a changed read-only or ungated-capability field (`UnwritableChanged`),
  including one a replacement could not restore;
- a merged-directory record that moved files (`HomeMoved`).

A forbidden resize is `ForbiddenResize`, the same kind apply reports.

## Laws proved

All laws are `proptest` properties (persistence off) over packs from the
synthetic fixture spec. The fixture covers every construct: stable, dense,
map and directory tables, composite keys, unions, nullable unions, sets,
grids, nested dense tables, `Any`, read-only fields (one in the stable
table's rows) and capability fields, a ladder, refs and a budget. Each law
runs under both number policies and, where it matters, both capability sets.

| Law | Cases | Result |
|---|---|---|
| `codec_roundtrip`: decode(encode(n)) = n | 384 | pass |
| `apply_diff_is_identity_on_x`: apply(base, parse(wire(diff(base, x)))) = x, and the AST round-trips through its wire form | 384 | pass |
| `identity_patch`: diff(x, x) = None; an empty patch is a no-op | 384 | pass |
| `composition_is_deterministic`: same mods in any input order → same pack and conflicts, or the same error | 384 | pass |
| `commute_or_conflict`: if two unrelated mods' orders disagree (different result or one fails), an order hazard is reported | 384 | pass |
| `set_ops_commute_or_conflict`: two unrelated mods' random `$add`/`$remove` on one set; disjoint elements give the same outcome in both orders with no hazard, otherwise any order dependence is reported | 384 (input space 27×27) | pass |
| `unions_never_bleed`: every composed union decodes under its own variant | 384 | pass |
| `float_canon_idempotent` | 384 | pass |
| `key_spellings_roundtrip` + `key_atoms_reject_noncanonical_spellings` | 384 + table | pass |
| `delete_history_matches_model` (two-tier delete invariants against a reference model) | 512 | pass |
| `same_patch_same_result_in_every_encoding` (keyed array, map, merged dir) | 256 | pass |

`laws_are_not_vacuous` takes a census over 400 seeds so the laws cannot pass
on empty patches:

- Patch forms: set 2469, fields 2254, table add 1368, table delete 584,
  unset 286, replace 118, variant switch 113, cells 103, set add 96, set
  null 79, set remove 78.
- Conflicts: UnorderedFieldConflict 111, DeleteVsEditHazard 48,
  RedundantDelete 42, RedundantIdenticalWrite 2.
- Order-dependent pairs: 122.

`IntentionalOverride` comes only from explicit tests and the E4 workload,
because generated mods have no dependencies.

### Bugs found and fixed while building the spike

1. **Home leak.** In a merged directory, the patch file's home also went to
   records added to tables nested inside a record. Found by
   `same_patch_same_result_in_every_encoding`.
2. **Unexpressible nested reorder.** A dense table re-adds a deleted tail
   slot, so diff treats it as an edit. A stable table inside that slot then
   gets a fresh order. Found by the PSIV-sandbox differential. Diff now
   replaces such a table whole. The `Reorder` error kind is gone, and the
   generator shuffles stable tables (6%) so the laws cover this path.
3. **Read-only fields lost or rejected in whole replacements.** Restoring
   ran only on a replaced struct's top-level fields. A diff-built
   `$replace` of rows with a read-only field would carry that field and be
   rejected. A table `$replace` also skipped the add/delete rules and the
   history. Found in review; fixed as described under "Whole replacements"
   and pinned by `tests/replace.rs`.
4. **Redundant set add invisible to the ledger.** Mod a adds an element the
   base already has and unrelated mod b removes it, so the result depends on
   load order, but no hazard was reported: the no-op add was not recorded as
   a write. Found by `set_ops_commute_or_conflict`.

The new checks were tested against the bugs they target, by temporarily
breaking the code each one guards:

- Forcing the reorder fallback off fails `apply_diff_is_identity_on_x`.
- Disabling the table arm of the restore fails five laws.
- Skipping the replacement bookkeeping fails two `replace.rs` tests.
- Dropping the re-add filter in `Table::order` fails
  `a_re_added_base_key_moves_to_the_added_section`.

## TSB shapes as generic constraints

These are Section 4 shapes from a sports-roster cartridge, expressed with
nothing roster-specific. Every value in `tests/tsb_shapes.rs` is invented.

| Shape | Kit construct | Enforcement |
|---|---|---|
| Slot-keyed dense arrays with per-slot schemas | `Rows::BySlot(Vec<SlotClass{first,last,row}>)` on a dense table | slot classes must be contiguous from 0, with no add or delete; a field from another slot's schema is `UnknownField`; an unknown slot is `NoSuchSlot`; the base schema uses `prefixItems` |
| Closed 16-step ladder | `Ty::Ladder(steps)` | `NotOnLadder { value, below, above }` names both neighbours; the schema uses `enum` |
| Cross-record aggregate byte budget | `Budget { table, field, per_record, max_bytes }` | post-merge `BudgetExceeded { total, max, contributors }`; contributors sorted by bytes, then key, each naming its writing mod (from the ledger) or base |
| Post-merge typed references | `Ty::Ref { table, key }` | checked once after every mod applies, so a later mod can repair an earlier break; `DanglingRef` names the mod that deleted the target |
| Read-only and capability fields | `Access::ReadOnly`, `Access::Capability(c)` | never in a patch (including `$replace`/`$add`, where they are restored); a capability field needs the mod to `require` c **and** the host to provide it, else `MissingHostCapability` at compose time; schemas are generated per capability set |

## Differential results (local packs)

`tests/differential.rs` skips a missing path but fails if a present path
holds no JSON. It follows symlinks, prints counts only, and its failure
messages name only an error kind and a document index. Each document's spec
is inferred from that document (`infer`), because a real game declares its
own. This run had all four corpora present (4 ran, 0 skipped).

| Corpus | Files | Docs | Lenient docs | Round trip equal | Mutations (changed) | Patch files schema-checked |
|---|---|---|---|---|---|---|
| PSIV sandbox | 31 | 31 | 0 | 31/31 | 248 (223) | 223 |
| PSIV runtime pack | 400 | 400 | 1 | 400/400 | 3200 (3196) | 3196 |
| Pendulum sandbox | 19 | 19 (1 dir) | 6 | 19/19 | 152 (142) | 142 |
| Pendulum base `data/` | 23 | 11 (1 dir of 13 files) | 0 | 11/11 | 88 (84) | 180 |

Each corpus passes four checks:

- Every inferred spec passes `validate_spec`.
- Every base validates against its generated value schema, and decodes and
  re-encodes to an equal JSON value. Key order and formatting are not
  compared.
- Every changed mutation satisfies apply(base, diff) = x through the wire
  form.
- Every patch file validates against the patch schema.

Pendulum's base dialogue directory merges 13 files with no cross-file
duplicate keys. The kit's stricter `DuplicateKeyAcrossFiles` therefore costs
nothing on current data.

### Against Pendulum's merge rule

Pendulum's data tables were also run through Pendulum's own rule, modelled in
the test: whole-record replacement, and `{"_delete": true}` tombstones that
ignore missing keys. The results were compared with the kit:

| | Pendulum sandbox | Pendulum base `data/` |
|---|---|---|
| Tables / edits where both rules produce x | 10 / 76 | 10 / 76 |
| Patch bytes, kit (sparse) vs Pendulum (whole records) | 46,140 vs 69,679 (66%) | 478,852 vs 1,032,645 (46%) |
| Tombstone for a missing key: Pendulum ignores / kit rejects (`UnknownDeleteKey`) | 76 / 76 | 76 / 76 |

### PSIV modding guide examples (a report, not a check)

The guide's five fenced `json` blocks are read from the local guide at run
time with a Markdown parser. Each is tried against every runtime-pack
document. One type-directed rewrite is applied first: an array-form `$add`
becomes the kit's object form. The test prints the outcomes and asserts
nothing about them.

| Block | What it is | Kit result |
|---|---|---|
| 1 | mod manifest | not a patch (parses for 0 documents) |
| 2 | sparse keyed-record edit | parses unchanged for 1 document and applies |
| 3 | dialogue text find/replace | no kit equivalent (by design; see trade-offs) |
| 4 | grid `cells` edit | parses unchanged for 361 documents and applies to all 361 |
| 5 | array-form `$add` | rewritten for 1 document, then `MissingField` for a nested field the example omits; the inferred spec requires every always-present field, and whether PSIV supplies a default for it was not checked |

The PSIV `psiv-pack` binary was not driven. It has `mod diff` and
`mod check` but no apply entrypoint, and random edits of inferred types are
not PSIV-type-safe. The comparison below therefore comes from reading the
source (`rust/psiv-data/src/mods/`) and from the guide examples.

### Deliberate departures from current PSIV and Pendulum behaviour

| Current behaviour | Kit | Why |
|---|---|---|
| PSIV: `null` in a patch removes a field | `$unset: true` removes; `null` is a value of `Nullable` fields only | unset and null were conflated; a nullable field could not be set to null |
| PSIV: deleting any absent record errors "cannot delete missing record" | two tiers: never existed → `UnknownDeleteKey`; deleted earlier → `RedundantDelete` warning | stacking two mods that both remove one record should not be fatal |
| Pendulum: tombstones for missing keys are ignored | `UnknownDeleteKey` | 76/76 typo tombstones above pass silently today |
| PSIV: recursive merge into a tagged union bleeds old-variant fields, then fails with an unknown-field error | naming a tag replaces the whole value; untagged edits must fit the current variant | variant safety is a law, not a convention |
| PSIV and the kit/pack-engine prototype: string errors, conflict code matches substrings | `ErrorKind` with a structured path; `ConflictKind` enum | the "parse, don't regex" bar |
| PSIV: `$add` is an array of records carrying their key field | `$add` is an object keyed by key name, rows without the key | one spelling per key, the same in every encoding |
| Pendulum: whole-record replacement only | sparse edits; `$replace` when whole replacement is meant | patches 46–66% of the size above, and two mods editing different fields of one record no longer conflict |
| Pendulum dialogue: later file overrides an earlier file's key | `DuplicateKeyAcrossFiles` in base; mod additions keep their own home | no silent shadowing |

Kept as-is: dense tables change only at the tail (PSIV's rule).

## E4: conflict provenance

- Base values carry no metadata. A `Recorder` sees each write as (mod
  position, path, op, value). `Off` is a zero-sized type with
  `ENABLED = false`, so the engine does not even build paths for it.
  `Ledger` keeps, per written path only, the writes in sequence plus the
  dependency reach matrix.
- Classification of a later write against earlier overlapping writes (the
  same path, an ancestor or a descendant):

| Kind | When | Default severity |
|---|---|---|
| `UnorderedFieldConflict` | different writes, neither mod depends on the other | Error |
| `DeleteVsEditHazard` | a delete overlaps an unrelated mod's edit | Error |
| `RedundantDelete` | a delete of a key an earlier mod deleted (from history, so also with provenance off) | Warn |
| `RedundantIdenticalWrite` | same path, op and value (a set add of a present element still counts as a write) | Info |
| `IntentionalOverride` | the later mod depends (transitively) on the earlier one | Info |

- Load order is a topological sort with ties broken by mod id, so it does
  not depend on input order (proved by `composition_is_deterministic`).

### Measurements

The workload (`src/workload.rs`) is one stable keyed table and six mods with
dependencies and overlaps. They touch 64 base records and add 50, whatever
the base size. The composition produces DeleteVsEditHazard 2,
IntentionalOverride 20, RedundantIdenticalWrite 1 and UnorderedFieldConflict
5. Load order: balance, polish, purge, rares, additions, rebalance.

**Allocation counts.** These are exact and deterministic. They come from a
thread-local counting global allocator, with the base clone excluded.
`tests/alloc_overhead.rs` asserts that on − off is identical at 1k and 100k
records:

| Records | Off: allocs / bytes | On: allocs / bytes | Overhead | Ledger paths |
|---|---|---|---|---|
| 1,000 | 1,979 / 698,223 | 3,513 / 1,009,967 | **+1,534 / +311,744 B** | 161 |
| 10,000 | 1,980 / 699,911 | 3,514 / 1,011,655 | **+1,534 / +311,744 B** | 161 |
| 100,000 | 1,979 / 698,223 | 3,513 / 1,009,967 | **+1,534 / +311,744 B** | 161 |

The single extra allocation at 10k appears in both modes, so it is not
provenance. It is consistent with B-tree node splits during the 50 inserts,
though that was not traced. A mutation check that makes the ledger path
clone the touched table's keys fails the test (overhead 7,578 at 1k vs
601,578 at 100k).

**Time.** Median of 31 runs, release build, on a shared 6-core desktop CPU
under the host's heavy-job slot:

| Records | Off (µs) | On (µs) | On − off |
|---|---|---|---|
| 1,000 | 193.2 | 400.5 | +207 |
| 10,000 | 228.8 | 441.3 | +213 |
| 100,000 | 241.8 | 444.1 | +202 |

Individual medians moved by up to about 7% between runs. Before this spike
made stable-table deletes O(log n) (removed base keys are now skipped when
`order()` is derived instead of `Vec::retain`), off took 1,621.9 µs at 100k.
`a_re_added_base_key_moves_to_the_added_section` pins the order semantics
that change relies on.

Provenance costs about 9.5 allocations and 1.9 KB per written path, from
owned paths and cloned values. It does not depend on base size.

## E8: schema equivalence and fuzz readiness

`schema::patch_schema(doc, caps)` and `schema::value_schema(doc)` generate
Draft 2020-12 schemas from the same spec the parser uses. Every generated
schema passes `jsonschema::meta::validate`. Directories are checked one
patch file at a time.

**Rule checked** (`tests/schema_equiv.rs`, independent `jsonschema` 0.61
validator):

1. Runtime accepts ⇒ schema accepts.
2. Runtime rejects ⇒ schema rejects, unless the error's class is
   `ShapeGap`. That is a closed list of static rules Draft 2020-12 cannot
   express.

Neither rule was ever violated. Loosening one generated constraint (dropping
integer `maximum`) makes the test fail on rule 2 (`OutOfRange`).

**Results** over 600 seeds per number policy. Valid patches are diffs of
generated mutations. Invalid ones are single random structural mutations of
them, six per patch file, checked under both capability sets.

| | Strict | Lenient (F32) |
|---|---|---|
| Generated patches accepted by both | 5,047 | 5,067 |
| Generated patches rejected by either | 0 | 0 |
| Mutants both accept / both reject | 7,319 / 34,182 | 7,834 / 34,063 |
| Mutants in a gap (runtime stricter) | IntegralFloat 552, DuplicateKey 16, DenseKeyMismatch 7, DuplicateCell 1 | DuplicateKey 8, EditAndDelete 6, DenseKeyMismatch 5, DuplicateCell 1 |

Base documents (300 seeds × 2 policies) all validate against their value
schemas. `every_gap_kind_is_a_real_gap` provokes each of the nine gap kinds
directly, including the four random mutation never hit. In each case the
schema accepts and the runtime returns exactly that kind.

**The gap list**, each a deliberate runtime-only rule:

- `IntegralFloat`: Draft 2020-12 `integer` accepts `1.0`, `1e2` and `-0`.
- `DuplicateKey`: a keyed array repeats a key. `uniqueItems` compares whole
  items, not one field.
- `DuplicateKeyAcrossFiles`: base data only; needs cross-file knowledge.
- `DenseKeyMismatch`: an explicit index field that differs from the
  position.
- `AddRemoveOverlap`, `DuplicateCell`, `EditAndDelete`, `EditAndAdd`,
  `AddAndDelete`: relations between members.

**Number probes** (patch to `stats.atk: 0..=999` and to a ladder field;
lexical forms kept by parsing from text):

| Literal | Strict runtime / schema | Lenient runtime / schema |
|---|---|---|
| `10` | ok / ok | ok / ok |
| `10.0`, `1e2`, `-0`, `-0.0` | `IntegralFloat` / **accepts** (gap) | ok / ok |
| `0.5` | `NotAnInteger` / rejects | same |
| `1000` | `OutOfRange` / rejects | same |
| `9007199254740993`, `18446744073709551615` | `OutOfRange` / rejects | same |
| `"10"`, `null` | `WrongType` / rejects | same |
| ladder `9` / `9.0` / `10` | ok / `IntegralFloat` (gap) / `NotOnLadder{below 9, above 15}` | ok / ok / `NotOnLadder` |

**Fuzz readiness.** `fuzz::json`, `fuzz::patch_bytes(doc, caps, bytes)` and
`fuzz::doc_bytes(doc, bytes)` are ready to use as `cargo fuzz` targets.
`tests/fuzz_nopanic.rs` drives them on stable, and none of these runs
panicked:

- 512 arbitrary byte strings and 512 JSON-alphabet byte strings, each
  against every fixture document under both policies.
- 512 arbitrary recursive JSON values over the spec's vocabulary, through
  decode (plus a re-encode round trip), parse, compose and post-merge
  checks.
- Mutated real patches: 400 seeds × 2 policies, 8 mutants per patch file,
  giving 3,341 mutants that parsed and 5,415 compositions that applied. Each
  mutant was composed onto its own base and onto an unrelated base, and
  every composed pack re-decodes to itself.

## Open trade-offs

- **Reorder means replace.** A reordered stable table becomes a whole-table
  `$replace`. It overlaps every other mod's edit in that table, and the
  ledger reports each overlap. The alternative is a typed reorder directive
  (for example `$order: [keys]`) with its own conflict kind; that can wait
  until a real pack needs reordering.
- **Duplicate JSON object keys.** serde_json keeps the last of two equal
  object keys, so a map-object edit or `$add` naming one key twice collapses
  before the parser sees it. A production reader should reject duplicates at
  the JSON layer; it can return `NotJson`-class errors with a position.
- **Defaults for complete rows.** `$add` and `$replace` require complete
  values. The real spec should declare per-field defaults (or optionality)
  rather than relax completeness. Guide example 5 shows how strict
  "complete" is under inferred specs.
- **Text patches.** PSIV's dialogue find/replace (guide example 3) has no
  kit form. A list write replaces whole lines. If kept, it belongs in a
  typed text-edit directive with its own conflict kind, not in the
  structural algebra.
- **Sets are unordered.** Sets are stored sorted, so an order-meaningful
  list (a shop's stock order) must be a `List`, which is written whole.
  Keyed sub-tables are the alternative when per-element edits matter.
- **`UnorderedFieldConflict` defaults to Error.** This is safe but strict.
  Mods must declare dependencies to stack edits on one field. The policy is
  configurable per kind.
- **Edit after delete is a hard error** (`EditOfDeletedRecord`) rather than
  a conflict. A later mod editing a record removed by an earlier one almost
  always targets the wrong pack.
- **History is always kept.** Two-tier deletes need it, so "provenance off"
  turns off only the ledger. History cost scales with deletes and adds, not
  with base size.
- **Ledger cost.** Interning paths and storing value hashes (comparing
  values only on a hash match) would cut the ~9.5 allocations per written
  path. It is not needed at these sizes.
- **Inference is a test tool.** `infer` exists only so the differential
  tests can read packs whose types this crate does not link. Its "always
  present means required" rule is what example 5 hit.
- **Integral floats under Strict** are a schema gap. Editors that validate
  with the schema alone will accept `1.0` and only the runtime rejects it.
  Shipping a tiny custom keyword (or a lint) would close it.
