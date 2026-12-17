# Heavy-run lock

[Build, run and verify](../DEVELOPMENT.md) · [Documentation index](../README.md)

The Linux command `psiv-gate lock` owns the paths, admission rules, queue
and diagnostics. The existing `python3 tools/heavy_lock.py` command starts
that executable with the same arguments. For build details and the order
of the two gate locks, see [gate verification](verification.md). The
[peak-RSS table](../DEVELOPMENT.md#heavy-run-lock) gives the measurements
behind the classes.

The checkout launcher replaces itself with the Rust command. For
`lock run`, that process holds the reservation and supervises the child
until it exits. Nested commands verify the inherited reservation.
Python callers do not receive lock descriptors.

The Rust grant protocol uses a private Unix `SOCK_SEQPACKET` pair.
`SCM_RIGHTS` transfers the locked descriptors alongside the grant
record. The receiver checks the record and count and keeps its
descriptors open for the reservation. The sender closes its copies
without unlocking the shared open file descriptions. Nested grants
transfer no new descriptors. Lane commands never receive them.

## Classes and memory budget

Heavy runs share one machine, so every worktree takes one lock file,
`<main checkout>/build/continuation-heavy.lock` (`PSIV_HEAVY_LOCK` overrides
it). Its classes are split by peak memory.
Shared holders run side by side, and only an exclusive holder holds them apart.
A machine can set a memory budget, `PSIV_LOCK_UNITS` units of 512 MB: each
shared holder then takes its class's units, all or none, so they run side by
side while their units fit. No budget is the default, because a budget idles the
memory it holds back while the kernel would share it; a machine that a full lane
runs out of memory sets one, as the 13.5 GB development host sets 16 (8 GB).
The units, under a budget:

| Class | Holds | Taken by |
| --- | --- | --- |
| `exclusive` | the whole machine | `tools/gate.py` (both tiers, the whole run: its receipt is a timed, reproducible run), and, through `python3 tools/heavy_lock.py run --class exclusive -- <command>`, the opt-level-3 extension build of the [native tape replay](../campaign/CAMPAIGN_RUNNER.md#native-tape-replay) |
| `build` | 7 units | a cargo invocation that does not compile `psiv-godot` (build, test or clippy, whether or not it loads the pack: compilation is its peak): `psiv-check candidate`'s release build and `heavy_lock.py run --class build -- cargo ...` |
| `extension` | 12 units | a dev cargo invocation that compiles `psiv-godot` (`-p psiv-godot`, `--workspace` build, test or clippy, or no `-p` at the workspace root): certify's build and `heavy_lock.py run --class extension -- cargo ...` |
| `godot` | 1 unit and one of `PSIV_GODOT_SLOTS` slots (default 3) per run | `psiv-native-verify certify` via `tools/certify.py` (one slot per `--jobs` worker), `psiv-native-verify tape` via `tools/verify_native_tape.py`, `psiv-native-verify route` (also through `tools/verify_native_route.py`), `psiv-native-verify ending staff`, `psiv-native-verify ending credits`, `psiv-native-verify flash-attack` (also through `tools/verify_native_flash_attack.py`), and `heavy_lock.py run --class godot -- <command>` for any other single Godot/Xvfb run |
| `python` | 3 units | the Python suite or part of it: `heavy_lock.py run --class python -- python3 -m unittest ...` |
| `pack` | 1 unit | a pack build with a built `psiv-pack`: `heavy_lock.py run --class pack -- rust/target/release/psiv-pack ...` (`cargo run`, which may compile it, is `build`) |

The caller declares the class, and the lock trusts it. A wrong declaration, a
`psiv-godot` build in `build`, costs memory headroom, not a crash: every Godot a
repository tool starts runs from a run root with its own copy of the library
(`rust/psiv-native-verify/src/run_root.rs`), cargo replaces the checkout's library
with a new file rather than rewriting it (the linker, mold here, writes a new
inode), and a non-editor Godot never re-reads a loaded extension. So an
extension build shares the machine with Godot runs: under the host's budget, 12
units fit beside three Godot runs (15 of 16). What the one class costs there: it
is sized for its largest job, the cold workspace test build, so an incremental
`cargo build -p psiv-godot` (3.6 GB) reserves 6 GB, and an extension build waits
for any `build` holder (12 + 7) and for a second extension build.

## Atomic pack swaps beside readers

A pack build shares the machine with the runs that read the pack: `psiv-pack`
builds into a sibling directory and swaps it in whole
(`rust/psiv-pack/src/install.rs`), so a reader sees the old pack or the new one,
never a half-written one, and a killed build leaves the old pack in place.
`runtime-pack` becomes a link to the newest of three kept versions,
`.runtime-pack.v<UTC stamp>-<pid>` beside it. A reader that must see one version
for its whole run resolves the link once, as a run root and the game do; one
that reopens `runtime-pack/...` file by file can mix two complete versions
across a swap. On Windows, where an ordinary user cannot make the link,
`runtime-pack` stays a real directory that the swap renames aside and replaces,
and no older version is kept.

## Concurrency, environment, and runner wait reporting

`run` requires `--class`: without one it prints the classes with their units and
exits 2, so no command takes the whole machine by default.

Before creating output, a driver can call `python3 tools/heavy_lock.py check-parent`.
It checks for a raw shared or exclusive flock on the heavy lock by an ancestor.
It names that parent on stderr and exits 2, or succeeds silently under a marked
holder or with no such parent. It neither creates lock files nor joins the queue.

`python3 tools/heavy_lock.py run --class build --log FILE -- <command>` opens
and truncates `FILE` after the grant for the child's combined stdout and stderr.
Lock waits and refusals stay live on stderr. Without `--log`, the child inherits
both streams. Either way, `run` returns the child's exit code or 128 plus the
terminating signal number. A missing command exits 127 and other failures to
start the command exit 126. If the log cannot be opened, `run` exits 1 without
starting the command.

On Linux, `run` remembers the first SIGTERM, SIGINT or SIGHUP. A queued
command leaves the queue without starting. A running command receives the
same signal and has five seconds to finish writing its results. The lock
stays held until the command exits and the supervisor has reaped all its
descendants, including detached processes. Remaining descendants receive
SIGTERM and have two seconds before SIGKILL. A stopped run exits with 128
plus the first signal number, even when cleanup exits successfully.

An exclusive holder excludes every shared holder and they exclude it. Under the
host's budget, a cargo run, two Godot runs, and a Python suite fit together
(12 units); a second cargo run then waits (19), and two cargo runs fit with one
Godot run (15). The entry points in the table take their class themselves: never
wrap them. A headless `psiv-campaign` run takes no lock. `PSIV_GODOT_SLOTS` and
`PSIV_LOCK_UNITS` must be the same for every process, so a machine sets them
where every process inherits them (its login environment and its job runner's),
not in one shell: each holder records them in its slot and unit files, and a
process that finds a held file recording another value refuses with exit 2. A
holder with no budget records its class in a class file (`<lock>.classN`)
instead, for `status` and the waiting lines, and holders with a budget don't
count it.

A waiter, for the heavy lock or a gate for the gate lock, also tells a job
runner that sets `PROJ_WAIT_DIR` that it is waiting in line, so the wait doesn't
count against the job's time limit. That is how a gate proof on the machine can
wait out a long lane run without being stopped. The steward's proof jobs run
under burrow's proj, which sets the variable. `RunnerWait` in
`rust/psiv-gate/src/lock_reporting/channels.rs` holds a locked wait file
until the wait ends. The gate removes `PROJ_WAIT_DIR` from its commands,
so any waits inside them count against the gate's own time.

## Sizing rule

One sizing rule holds for every class: its units are the fewest that keep at
least 15% of the holding above its largest measured peak process-tree RSS,
`ceil(peak / (0.85 × 512 MB))`, the RSS summed over every process of the job.
Measure a job, to size a class or to remeasure a row in
[the measurement table](../DEVELOPMENT.md#heavy-run-lock), with:

```bash
python3 tools/heavy_lock.py run --priority --class exclusive -- cargo run --locked --quiet --manifest-path rust/Cargo.toml --target-dir rust/target/psiv-gate -p psiv-gate -- tree-rss --json <file> -- <job>
```

The separate target directory keeps sampler dependencies out of cold build
measurements. The Linux sampler requires a readable process list in `/proc`.
If enumeration fails it stops the job and reports the error.

`psiv-gate tree-rss` (`rust/psiv-gate/`) samples the job's whole process tree every 0.1 s and reports
its peak, the wall time, the mean and fastest-core live clock, and the highest
1-minute load, and the exclusive hold keeps every other locked job off the
machine while it runs. `build` is sized by the cold
`cargo test --workspace --exclude psiv-godot --no-run` (2,964 MB in 7 units,
17% headroom), `extension` by the cold `cargo test --workspace --no-run` at 8
jobs (4,979 MB in 12, 19%), `godot` by a certify pair (418 MB in 1, 18%),
`python` by the suite (926 MB in one process and 1,256 MB on four workers; 3
units, 18%); the opt-level-3 extension build (5,582 MB, 13 units) is exclusive
and sizes nothing. The full gate's two lanes overlap, so its peak is theirs
together: by the rows in the table, the cold cargo lane (4,979 MB) beside the
four-worker suite (1,256 MB), about 6.2 GB, an estimate not yet measured as one
run. On the 13.5 GB host the budget is the margin: its 16 units leave about
5.5 GB outside the lock for the desktop, the agent sessions, unlocked headless
runs, and any job that peaks above its measurement.

## Lock ordering, priority ranks, and diagnostics

A gate takes the gate lock first and the heavy lock second, as every deployed
gate does; the reverse order deadlocks against them. So never wrap the gate in
`heavy_lock.py run`: the full gate queues first by itself (below), a priority
fast tier is `PSIV_LOCK_PRIORITY=1 python3 tools/gate.py --fast`, and a gate
nested under a heavy holder refuses (exit 2, naming the holder) when the gate
lock is busy instead of waiting.

Waiters queue in arrival order, with two ranks ahead of the rest. The full gate
(`tools/gate.py` without `--fast`), which a pull request waits on to merge, goes
ahead of every other waiter. `--priority` (or `PSIV_LOCK_PRIORITY=1` for an
entry point that takes the lock itself, such as the fast tier) puts a waiter
ahead of every normal waiter, including earlier ones. A holder is never
preempted, so a long run outside the gate (a native replay, a campaign) holds
the machine from every gate until it ends: start one only when no gate is
waiting (`status`). Speedup lanes, whose work makes later runs faster, and the
yield that lets one go ahead use `--priority`; nothing else does. While waiting,
an immediate line reports how many waiters (gates and priority waiters among
them) are ahead, again whenever that changes. Holder diagnostics begin as
pending. Every `WAIT_REPORT_S`, a line says how long it has waited and uses the
latest completed observation of each holder's class, age, and command line. All
diagnostic discovery, including fdinfo, `/proc/locks`, and process metadata,
runs beside the granting loop; formatting never reads `/proc`. Observations
refresh once per minute, and pending discovery is not a free-lock verdict. A
gate waiting for its lock with `--wait` reports the same way, so a job runner
that stops a job gone quiet sees it waiting. Without `--wait`, a held gate still
refuses and names its holder (#387). `python3 tools/heavy_lock.py status` prints
a complete holder/waiter census or an explicit pending notice after one second;
it never publishes a partial census as complete.

The holder exports `PSIV_HEAVY_LOCK_HELD` and its class, so an entry point
nested under an exclusive holder, or under a holder of its own class, takes
nothing new; a request under a shared holder of another class (an exclusive run
or a build under godot, a godot run under a build) exits 2, since that holder
excludes nobody and reserved no units for it. A raw `flock(1)` wrapper sets no
marker: a gate, candidate, certify, or native replay under one exits 2 naming
the parent instead of waiting forever, and `psiv-check candidate` refuses it at
startup, before the build. A shared `lock run` also checks the immediate
parent for an unmarked lock before an uncontested grant, even when the parent
opened it close-on-exec through a hard link. If the parent’s descriptors
are inaccessible, the runner looks for that PID and file in `/proc/locks`.
A waiter checks its own descriptors before it queues,
and its ancestors beside its wait once queued and every `PARENT_RECHECK_S` after,
reading `/proc/locks` each time, so a parent fdinfo can't see (another user's,
or one holding the lock through a hard link) is refused even beside a holder
fdinfo does see, and a slow read holds up neither its waiting line nor its
grant.

## Protocol transitions

A holder started from a checkout older than the budget takes no units, and one
older than no budget being the default takes them under 16 when
`PSIV_LOCK_UNITS` is unset, so a budget counts only the holders that share its
setting; exclusion is unaffected, because every class still holds the lock file
itself. A waiter started from a checkout older than the gate rank writes ranks 0
(priority) and 1 (normal) and ignores rank-2 entries; the current code reads its
priority entries as gates and its normal entries as priority, and an old waiter
may be granted ahead of a current normal waiter. Nobody waits forever and
exclusion is unaffected. Merge main into a lane to bring it onto the current
lock.
