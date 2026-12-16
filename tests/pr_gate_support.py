"""The harness shared by the tests.test_pr_gate_* and tests.test_gate_pr_*
modules: a scratch repository running main's tools/pr_gate.py with stand-ins
for Nix, the gate, systemd and the local inputs.

    PYTHONPATH=. python3 -m unittest discover -s tests -p 'test_pr_gate*.py'

Not a test module itself (its name is not `test*.py`): each case module imports
`ScratchRepo` and the stand-ins it needs. Every case runs main's copy on stdin,
as the steward does, in a scratch repository whose `origin/main` carries this
checkout's `tools/pr_gate.py`, a tagged synthetic ODB descriptor
(`synthetic/main-gate.json`), and poisoned `tools/local_inputs.py` and
`tools/gate_binary.py` scripts (so a run that passes never executed checkout
Python to obtain worktree preparation or local-input linking). The commit under
test carries poisoned copies of the synthetic descriptor, `flake.nix`,
`tools/gate_binary.py`, and `tools/local_inputs.py`, so a run that passes
materialized and ran pinned `origin/main`'s `psiv-gate` from Git ODB alone for
both `worktree` and `local-inputs link`.
The stand-in `nix` (`FAKE_NIX`) checks the exact evaluation flags and Git ODB
URI and materializes a stand-in `psiv-gate` executable behind `--out-link`.
The gate is a stand-in too (`FAKE_GATE`): it writes the receipt a spec asks for
under `build/gate/`, records where it ran, and exits as told. So are the user's
systemd manager's two commands (`FAKE_SYSTEMD_RUN`, `FAKE_SYSTEMCTL`), which
keep a scope by an environment variable its processes inherit, where systemd
keeps one by its cgroup.
"""
import json
import os
import select
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

from tests import scratch_git

ROOT = Path(__file__).resolve().parents[1]

IGNORED = """/rust/target
/build
"""

#: Tagged synthetic ODB spec read only by `FAKE_NIX` via `git --git-dir show`.
MAIN_GATE_SPEC_PATH = "synthetic/main-gate.json"
TRUSTED_MAIN_SPEC = json.dumps({"tag": "trusted-main-v1", "mode": "worktree"}) + "\n"
POISONED_CANDIDATE_SPEC = json.dumps({"tag": "poisoned-candidate", "mode": "worktree_fail"}) + "\n"
POISONED_INPUTS_SPEC = json.dumps({"tag": "poisoned-inputs", "mode": "inputs_fail"}) + "\n"

#: What the commit under test (and unused Python paths on main) carry in place
#: of tools that pr_gate must never execute.
BROKEN_TOOL = "import sys\nsys.exit(9)\n"

#: Stand-in `psiv-gate` script emitted by `FAKE_NIX` into `<store>/bin/psiv-gate`.
#: Logs its tag, pinned rev, resolved executable path, GC-root liveness, and any
#: leaked `PSIV_*_BINARY` variables, then performs kept-worktree preparation
#: (`worktree DIR COMMIT`) or local-input linking (`local-inputs link`).
FAKE_PSIV_GATE_TEMPLATE = """#!{python}
import json, os, subprocess, sys
from pathlib import Path

TAG = {tag!r}
REV = {rev!r}
MODE = {mode!r}
OUT_LINK = {out_link!r}
MARKER = "psiv-gate-worktree"

log_path = os.environ.get("FAKE_WORKTREE_LOG")
if log_path:
    leaked = {{k: v for k, v in os.environ.items() if k.startswith("PSIV_") and k.endswith("_BINARY")}}
    entry = {{
        "tag": TAG,
        "rev": REV,
        "mode": MODE,
        "exe": os.path.realpath(__file__),
        "argv": sys.argv[1:],
        "cwd": os.getcwd(),
        "out_link": OUT_LINK,
        "out_link_exists": os.path.lexists(OUT_LINK),
        "leaked_binary_env": leaked,
    }}
    with open(log_path, "a") as handle:
        handle.write(json.dumps(entry) + "\\n")

if MODE == "worktree_signal":
    import signal
    os.kill(os.getpid(), signal.SIGTERM)

def git(cwd, *args):
    res = subprocess.run(["git", *args], cwd=cwd, capture_output=True, text=True, check=False)
    if res.returncode != 0:
        print(res.stderr.strip(), file=sys.stderr)
        sys.exit(1)
    return res.stdout.strip()

if len(sys.argv) == 3 and sys.argv[1] == "local-inputs" and sys.argv[2] == "link":
    if MODE == "inputs_fail":
        print(f"poisoned fake psiv-gate local-inputs ({{TAG}}) executed", file=sys.stderr)
        sys.exit(9)
    override = os.environ.get("PR_GATE_TEST_INPUTS", "")
    if override == "fail":
        sys.exit(1)
    if override.isdigit():
        sys.exit(int(override))
    common = Path(git(Path.cwd(), "rev-parse", "--path-format=absolute", "--git-common-dir")).resolve()
    Path("build").symlink_to(common.parent / "build")
    sys.exit(0)

if MODE == "worktree_fail":
    print(f"poisoned fake psiv-gate ({{TAG}}) executed", file=sys.stderr)
    sys.exit(9)

if len(sys.argv) != 4 or sys.argv[1] != "worktree":
    print(f"fake psiv-gate: unexpected args {{sys.argv[1:]!r}}", file=sys.stderr)
    sys.exit(2)

worktree = Path(sys.argv[2]).absolute()
commit = sys.argv[3]

common = Path(git(Path.cwd(), "rev-parse", "--path-format=absolute", "--git-common-dir")).resolve()
repo = common.parent
sha = git(repo, "rev-parse", "--verify", commit + "^{{commit}}")

if not os.path.lexists(worktree):
    git(repo, "worktree", "add", "--force", "--detach", str(worktree), sha)
    wt_git_dir = Path(git(worktree, "rev-parse", "--absolute-git-dir")).resolve()
    (wt_git_dir / MARKER).write_text("the gate's kept worktree: psiv-gate worktree\\n")
else:
    if not worktree.is_dir() or worktree.is_symlink():
        sys.exit(2)
    top = subprocess.run(["git", "rev-parse", "--show-toplevel"], cwd=worktree,
                         capture_output=True, text=True, check=False)
    wt_dir = subprocess.run(["git", "rev-parse", "--absolute-git-dir"], cwd=worktree,
                            capture_output=True, text=True, check=False)
    wt_common = subprocess.run(["git", "rev-parse", "--path-format=absolute", "--git-common-dir"],
                               cwd=worktree, capture_output=True, text=True, check=False)
    if top.returncode != 0 or wt_dir.returncode != 0 or wt_common.returncode != 0:
        sys.exit(2)
    wt_git_dir = Path(wt_dir.stdout.strip()).resolve()
    if (Path(top.stdout.strip()).resolve() != worktree.resolve()
            or Path(wt_common.stdout.strip()).resolve() != common
            or wt_git_dir == common
            or not (wt_git_dir / MARKER).is_file()):
        sys.exit(2)
    git(worktree, "checkout", "--quiet", "--detach", "--force", sha)
    git(worktree, "clean", "-ffdxq", "-e", "/rust/target/")
sys.exit(0)
"""

#: Stand-in `nix` command validating restricted evaluation flags, absence of
#: `--offline`, `--out-link`, and exact `git+file://<common>?rev=<sha>&allRefs=1#psiv-gate`
#: URI, reading only from the target Git ODB revision.
FAKE_NIX = f"""import json, os, subprocess, sys, time
from pathlib import Path
from urllib.parse import parse_qs, urlsplit
from urllib.request import url2pathname

TEMPLATE = {FAKE_PSIV_GATE_TEMPLATE!r}
SPEC_PATH = {MAIN_GATE_SPEC_PATH!r}

args = sys.argv[1:]
leaked = {{k: v for k, v in os.environ.items() if k.startswith("PSIV_") and k.endswith("_BINARY")}}

def die(msg, code=1):
    print(f"fake nix: {{msg}}", file=sys.stderr, flush=True)
    sys.exit(code)

if "--offline" in args:
    die("--offline must not be passed to nix build")
if "build" not in args:
    die(f"expected build subcommand in {{args!r}}")

options = []
out_link = None
idx = 0
while idx < len(args):
    token = args[idx]
    if token == "--option" and idx + 2 < len(args):
        options.append((args[idx + 1], args[idx + 2]))
        idx += 3
        continue
    if token == "--out-link" and idx + 1 < len(args):
        out_link = Path(args[idx + 1])
        idx += 2
        continue
    idx += 1

for required in ("--no-write-lock-file", "--no-update-lock-file"):
    if required not in args:
        die(f"missing required flag {{required}}")
for opt in (("allow-import-from-derivation", "false"),
            ("accept-flake-config", "false"),
            ("pure-eval", "true")):
    if opt not in options:
        die(f"missing required option {{opt!r}} in {{options!r}}")
if out_link is None:
    die("missing --out-link")

installable = args[-1]
if not installable.startswith("git+file://"):
    die(f"unexpected installable {{installable!r}}")
parsed = urlsplit(installable[4:])
if parsed.scheme != "file" or parsed.fragment != "psiv-gate":
    die(f"unexpected flake URI parts {{parsed!r}}")
query = parse_qs(parsed.query, strict_parsing=True)
if query.get("allRefs") != ["1"] or len(query.get("rev", [])) != 1:
    die(f"unexpected flake query {{query!r}}")
rev = query["rev"][0]
if not (40 <= len(rev) <= 64 and all(c in "0123456789abcdef" for c in rev)):
    die(f"invalid rev {{rev!r}}")
common_dir = Path(url2pathname(parsed.path))

log_path = os.environ.get("FAKE_NIX_LOG")
def record(extra=None):
    if not log_path:
        return
    entry = {{
        "argv": args,
        "cwd": os.getcwd(),
        "common_dir": str(common_dir),
        "rev": rev,
        "out_link": str(out_link),
        "installable": installable,
        "leaked_binary_env": leaked,
    }}
    if extra:
        entry.update(extra)
    with open(log_path, "a") as handle:
        handle.write(json.dumps(entry) + "\\n")

if os.environ.get("FAKE_NIX_HOLD"):
    record({{"held": True}})
    child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(300)"])
    if os.environ.get("FAKE_NIX_CHILD"):
        Path(os.environ["FAKE_NIX_CHILD"]).write_text(str(child.pid))
    if os.environ.get("FAKE_NIX_PID"):
        Path(os.environ["FAKE_NIX_PID"]).write_text(str(os.getpid()))
    hold = Path(os.environ["FAKE_NIX_HOLD"])
    deadline = time.monotonic() + 60
    while not hold.exists() and time.monotonic() < deadline:
        time.sleep(0.05)
    child.kill()

if os.environ.get("FAKE_NIX_FAIL"):
    record({{"failed": True}})
    die("simulated nix build failure", int(os.environ["FAKE_NIX_FAIL"]))

shown = subprocess.run(["git", "--git-dir", str(common_dir), "show", f"{{rev}}:{{SPEC_PATH}}"],
                       capture_output=True, text=True, check=False)
if shown.returncode != 0:
    record({{"odb_error": shown.stderr.strip()}})
    die(f"missing {{SPEC_PATH}} at {{rev}} in {{common_dir}}: {{shown.stderr.strip()}}")
spec = json.loads(shown.stdout)
tag = spec["tag"]
mode = spec["mode"]
record({{"tag": tag, "mode": mode}})

if mode == "build_fail":
    die(f"simulated poisoned flake build failure ({{tag}})")

if os.environ.get("FAKE_NIX_NO_LINK"):
    sys.exit(0)

store = Path(os.environ["FAKE_NIX_STORE"])
pkg = store / f"{{rev[:12]}}-{{tag}}"
bin_dir = pkg / "bin"
bin_dir.mkdir(parents=True, exist_ok=True)
bad_bin = os.environ.get("FAKE_NIX_BAD_BIN", "")
exe = bin_dir / "psiv-gate"
if bad_bin == "missing":
    if exe.exists():
        exe.unlink()
else:
    exe.write_text(TEMPLATE.format(
        python=sys.executable, tag=tag, rev=rev, mode=mode, out_link=str(out_link),
    ))
    exe.chmod(0o644 if bad_bin == "nonexec" else 0o755)
if os.path.lexists(out_link):
    out_link.unlink()
out_link.symlink_to(pkg)
sys.exit(0)
"""

#: The stand-in gate: `python3 FAKE_GATE SPEC`. It records where it ran in the
#: main checkout's build/ran.json, then writes the receipt SPEC describes where
#: tools/gate.py would: the directory PSIV_GATE_RECEIPT names, or (`old`, a gate
#: from before it) one under build/gate/. With `hold`, it first starts a child
#: (its pid in `child`), and with `detach` another that keeps none of its
#: descriptors, in a session of its own (its pid there), and waits for the file
#: `hold` names; `me` gets its own pid, and `mark` and `ended` name files it
#: writes as it starts and ends. With `env_out`, it records any inherited
#: `PSIV_*_BINARY` env vars seen by the candidate gate.
FAKE_GATE = """import json, os, signal, subprocess, sys, time
from pathlib import Path
spec = json.loads(Path(sys.argv[1]).read_text())
head = subprocess.run(["git", "rev-parse", "HEAD"], capture_output=True, text=True,
                      check=True).stdout.strip()
Path("build/ran.json").write_text(json.dumps({"cwd": os.getcwd(), "head": head}))
if spec.get("env_out"):
    binary_env = {k: v for k, v in os.environ.items() if k.startswith("PSIV_") and k.endswith("_BINARY")}
    Path(spec["env_out"]).write_text(json.dumps({
        "binary_env": binary_env,
        "has_receipt_env": bool(os.environ.get("PSIV_GATE_RECEIPT")),
    }))
if spec.get("me"):
    Path(spec["me"]).write_text(str(os.getpid()))
if spec.get("mark"):
    Path(spec["mark"]).write_text(str(time.monotonic()))
if spec.get("hold"):
    child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(300)"])
    if spec.get("detach"):
        # One that keeps none of the gate's descriptors, in a session of its own.
        detached = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(300)"],
                                    start_new_session=True, close_fds=True)
        Path(spec["detach"]).write_text(str(detached.pid))
    Path(spec["child"]).write_text(str(child.pid))
    deadline = time.monotonic() + 60
    while not Path(spec["hold"]).exists() and time.monotonic() < deadline:
        time.sleep(0.05)
    child.kill()
if spec.get("signal"):
    os.kill(os.getpid(), spec["signal"])
for other in spec.get("others", []):
    # Another run's receipt for this commit, newer than this one's, in the shared directory.
    out = Path("build/gate") / other["name"]
    out.mkdir(parents=True)
    (out / "receipt.json").write_text(json.dumps({**other["receipt"], "candidate_sha": head}))
if spec.get("write", True):
    commands = spec.get("commands", [{"command": "cargo fmt --all --check", "exit_code": 0,
                                      "duration_s": 1.5, "counts": {}}])
    receipt = {"candidate_sha": spec.get("sha", head), "dirty": spec.get("dirty", False),
               "tier": spec.get("tier", "full"), "duration_s": 754.2,
               "exit_code": 1 if any(c["exit_code"] for c in commands) else 0,
               "commands": commands}
    if "missing" in spec:
        receipt["missing_inputs"] = spec["missing"]
    receipt.update(spec.get("extra", {}))
    asked = os.environ.get("PSIV_GATE_RECEIPT")
    if spec.get("old") or not asked:
        asked = Path("build/gate") / (time.strftime("%Y%m%dT%H%M%SZ", time.gmtime()) + "-" + head[:7])
    out = Path(asked)
    out.mkdir(parents=True)
    (out / "receipt.json").write_text(json.dumps(receipt))
if spec.get("ended"):
    Path(spec["ended"]).write_text(str(time.monotonic()))
sys.exit(spec.get("exit", 0))
"""


#: systemd-run --scope, as the step runs it: fails before the command with
#: FAKE_SCOPE_FAILS, expands `${VAR}` and `$VAR` in it unless told not to, as
#: systemd does, refuses a scope still running, else marks the command as its
#: (FAKE_SCOPE) and becomes it.
FAKE_SYSTEMD_RUN = """import os, re, sys
args = sys.argv[1:]
split = args.index("--")
unit = next(a.split("=", 1)[1] for a in args[:split] if a.startswith("--unit="))
with open(os.environ["FAKE_SYSTEMD_LOG"], "a") as log:
    log.write(" ".join(["run", *args[:split]]) + "\\n")
if os.environ.get("FAKE_SCOPE_FAILS"):
    sys.exit("Failed to start transient scope unit: Access denied")
command = args[split + 1:]
if "--expand-environment=no" not in args[:split]:
    expand = lambda m: os.environ.get(m.group(1) or m.group(2), "")
    command = [re.sub(r"\\$\\{(\\w+)\\}|\\$(\\w+)", expand, a) for a in command]
for pid in os.listdir("/proc"):
    try:
        if pid.isdigit() and f"FAKE_SCOPE={unit}".encode() in open(f"/proc/{pid}/environ", "rb").read().split(b"\\0"):
            sys.exit(f"Failed to start transient scope unit: Unit {unit} already exists.")
    except OSError:
        pass
os.environ["FAKE_SCOPE"] = unit
os.execvp(command[0], command)
"""

#: systemctl --user stop and show, for a scope FAKE_SYSTEMD_RUN keeps: stop
#: ends once every process of it has (SIGTERM, then SIGKILL), and show says
#: whether it runs and what its cgroup is, as systemd's properties do.
FAKE_SYSTEMCTL = """import os, signal, sys, time
if os.environ.get("FAKE_NO_MANAGER"):
    sys.exit("Failed to connect to bus: No medium found")
verb, unit = sys.argv[2], sys.argv[-1]
def members():
    found = []
    for pid in os.listdir("/proc"):
        try:
            if not pid.isdigit() or open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()[0] == "Z":
                continue
            if f"FAKE_SCOPE={unit}".encode() in open(f"/proc/{pid}/environ", "rb").read().split(b"\\0"):
                found.append(int(pid))
        except OSError:
            pass
    return found
if verb == "show":
    left = members()
    print(f"ActiveState={'active' if left else 'inactive'}")
    print(f"ControlGroup={'/fake/' + unit if left else ''}")
    sys.exit(0)
with open(os.environ["FAKE_SYSTEMD_LOG"], "a") as log:
    log.write(f"stop {unit} {len(members())}\\n")
for signum in (signal.SIGTERM, signal.SIGKILL):
    for pid in members():
        try:
            os.kill(pid, signum)
        except OSError:
            pass
    deadline = time.monotonic() + 10
    while members() and time.monotonic() < deadline:
        time.sleep(0.05)
sys.exit(0 if not members() else 1)
"""


def git(cwd, *args):
    return subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True,
                          text=True).stdout.strip()


def read_until(stream, needle, timeout=30):
    """Read an unbuffered pipe through `needle`, failing on EOF or timeout."""
    deadline = time.monotonic() + timeout
    seen = b""
    while needle.encode() not in seen:
        remaining = deadline - time.monotonic()
        ready, _, _ = select.select([stream], [], [], max(remaining, 0))
        if not ready:
            raise AssertionError(f"{needle!r} did not arrive in {timeout} s; got {seen!r}")
        chunk = os.read(stream.fileno(), 4096)
        if not chunk:
            raise AssertionError(f"{needle!r} never arrived before EOF; got {seen!r}")
        seen += chunk
    return seen.decode()


class ScratchRepo(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="pr-gate-")
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name).resolve()
        self.repo = self.tmp / "repo"
        (self.repo / "tools").mkdir(parents=True)
        (self.repo / "synthetic").mkdir(parents=True)
        scratch_git.init(self.repo)
        git(self.repo, "config", "user.email", "test@example.invalid")
        git(self.repo, "config", "user.name", "test")
        git(self.repo, "config", "commit.gpgsign", "false")
        (self.repo / ".gitignore").write_text(IGNORED)
        shutil.copy(ROOT / "tools" / "pr_gate.py", self.repo / "tools" / "pr_gate.py")
        (self.repo / "tools" / "local_inputs.py").write_text(BROKEN_TOOL)
        (self.repo / "tools" / "gate_binary.py").write_text(BROKEN_TOOL)
        (self.repo / "flake.nix").write_text("{ description = \"trusted main\"; }\n")
        (self.repo / MAIN_GATE_SPEC_PATH).write_text(TRUSTED_MAIN_SPEC)
        git(self.repo, "add", "-A")
        git(self.repo, "commit", "-q", "-m", "main")
        self.main_sha = git(self.repo, "rev-parse", "HEAD")
        git(self.repo, "update-ref", "refs/remotes/origin/main", "HEAD")
        (self.repo / "tools" / "local_inputs.py").write_text(BROKEN_TOOL)
        (self.repo / "tools" / "gate_binary.py").write_text(BROKEN_TOOL)
        (self.repo / "flake.nix").write_text("throw \"poisoned candidate flake\"\n")
        (self.repo / MAIN_GATE_SPEC_PATH).write_text(POISONED_CANDIDATE_SPEC)
        (self.repo / "change.txt").write_text("the pull request\n")
        git(self.repo, "add", "-A")
        git(self.repo, "commit", "-q", "-m", "head")
        self.head = git(self.repo, "rev-parse", "HEAD")
        (self.repo / "build").mkdir()
        self.gate_dir = self.tmp / "gate"
        self.fake = self.tmp / "fake_gate.py"
        self.fake.write_text(FAKE_GATE)
        self.summary_file = self.tmp / "summary.md"
        self.bin = self.tmp / "bin"
        self.bin.mkdir()
        for name, source in (("systemd-run", FAKE_SYSTEMD_RUN),
                             ("systemctl", FAKE_SYSTEMCTL),
                             ("nix", FAKE_NIX)):
            (self.bin / name).write_text(f"#!{sys.executable}\n{source}")
            (self.bin / name).chmod(0o755)
        self.systemd_log = self.tmp / "systemd.log"
        self.nix_log = self.tmp / "nix.log"
        self.worktree_log = self.tmp / "worktree.log"
        self.fake_store = self.tmp / "fake-store"
        self.fake_store.mkdir()
        self.isolated_tmp = self.tmp / "tmp"
        self.isolated_tmp.mkdir()

    def advance_main(self, name, text):
        """Move origin/main on by a commit that writes `name`, leaving HEAD where it is."""
        main = git(self.repo, "rev-parse", "origin/main")
        env = {**os.environ, "GIT_INDEX_FILE": str(self.tmp / "main-index")}
        blob = subprocess.run(["git", "hash-object", "-w", "--stdin"], cwd=self.repo, input=text,
                              capture_output=True, text=True, check=True).stdout.strip()
        for args in (["read-tree", main], ["update-index", "--add", "--cacheinfo", f"100644,{blob},{name}"]):
            subprocess.run(["git", *args], cwd=self.repo, env=env, check=True, capture_output=True)
        tree = subprocess.run(["git", "write-tree"], cwd=self.repo, env=env, capture_output=True,
                              text=True, check=True).stdout.strip()
        moved = git(self.repo, "commit-tree", tree, "-p", main, "-m", "main moves on")
        git(self.repo, "update-ref", "refs/remotes/origin/main", moved)
        return moved

    def gate(self, **spec):
        """The stand-in gate's command for a spec."""
        path = self.tmp / f"spec-{len(list(self.tmp.glob('spec-*')))}.json"
        path.write_text(json.dumps(spec))
        return [sys.executable, str(self.fake), str(path)]

    def start(self, gate, commit=None, directory=None, env=None, summary=None, cwd=None):
        """main's copy on stdin in `cwd` (default main checkout), as the steward runs it."""
        source = self.tmp / "pr_gate-main.py"
        source.write_text(git(self.repo, "show", "origin/main:tools/pr_gate.py") + "\n")
        args = [sys.executable, "-", str(directory or self.gate_dir), commit or self.head,
                "--summary", str(summary or self.summary_file), "--", *gate]
        run_env = {
            **os.environ,
            "PATH": f"{self.bin}:{os.environ['PATH']}",
            "TMPDIR": str(self.isolated_tmp),
            "FAKE_SYSTEMD_LOG": str(self.systemd_log),
            "FAKE_NIX_LOG": str(self.nix_log),
            "FAKE_WORKTREE_LOG": str(self.worktree_log),
            "FAKE_NIX_STORE": str(self.fake_store),
            **(env or {}),
        }
        with open(source) as stdin:
            return subprocess.Popen(args, cwd=cwd or self.repo, stdin=stdin, stdout=subprocess.PIPE,
                                    stderr=subprocess.STDOUT, text=True, env=run_env)

    def start_at_lock(self, gate, **kwargs):
        """`start` while the test holds the worktree's lock: (the run, what it
        has printed). Returns once the run says it waits for the lock, which it
        says only after resolving the commit and main (#388: a fixed sleep
        before moving main let a run slowed by load resolve the moved main),
        and checks it has not got past the lock a second later."""
        process = self.start(gate, **kwargs)
        printed = read_until(process.stdout, "pr gate: waiting for ", timeout=120)
        time.sleep(1)
        self.assertIsNone(process.poll(), printed)
        return process, printed

    def run_pr_gate(self, gate, **kwargs):
        """(exit, summary, output) of one run."""
        process = self.start(gate, **kwargs)
        output, _ = process.communicate(timeout=120)
        code = process.returncode
        said = self.summary_file.read_text() if self.summary_file.exists() else None
        return code, said, output

    def ran(self):
        """Where the stand-in gate ran, or None if it never did."""
        path = self.repo / "build" / "ran.json"
        return json.loads(path.read_text()) if path.exists() else None

    def nix_calls(self):
        """Structured invocations recorded by `FAKE_NIX`."""
        if not self.nix_log.exists():
            return []
        return [json.loads(line) for line in self.nix_log.read_text().splitlines() if line.strip()]

    def main_gate_calls(self):
        """All structured invocations recorded by the fake `psiv-gate` binary."""
        if not self.worktree_log.exists():
            return []
        return [json.loads(line) for line in self.worktree_log.read_text().splitlines() if line.strip()]

    def worktree_calls(self):
        """Structured `worktree` invocations recorded by the fake `psiv-gate` binary."""
        return [entry for entry in self.main_gate_calls() if entry["argv"][:1] == ["worktree"]]

    def local_inputs_calls(self):
        """Structured `local-inputs` invocations recorded by the fake `psiv-gate` binary."""
        return [entry for entry in self.main_gate_calls() if entry["argv"][:1] == ["local-inputs"]]
