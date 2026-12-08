"""The harness shared by the tests.test_pr_gate_* modules: a scratch repository
running main's tools/pr_gate.py with stand-ins for the gate, systemd and the
local inputs.

    PYTHONPATH=. python3 -m unittest discover -s tests -p 'test_pr_gate*.py'

Not a test module itself (its name is not `test*.py`): each case module imports
`ScratchRepo` and the stand-ins it needs. Every case runs main's copy on stdin,
as the steward does, in a scratch repository whose `origin/main` carries this
checkout's `tools/pr_gate.py` and `tools/gate_worktree.py` and a stand-in
`tools/local_inputs.py` that links the main checkout's `build/` into the
worktree, as the real one does. The commit under test carries copies of both
tools that fail, so a run that passes ran main's. The gate is a stand-in too
(`FAKE_GATE`): it writes the receipt a spec asks for under `build/gate/`, records
where it ran, and exits as told. So are the user's systemd manager's two commands
(`FAKE_SYSTEMD_RUN`, `FAKE_SYSTEMCTL`), which keep a scope by an environment
variable its processes inherit, where systemd keeps one by its cgroup.
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

from tests import scratch_git
from tests.test_heavy_lock import read_until

ROOT = Path(__file__).resolve().parents[1]

IGNORED = """/rust/target
/build
"""

#: The stand-in for main's `tools/local_inputs.py link`: links the main
#: checkout's build/ in, or fails when the environment asks it to.
LOCAL_INPUTS = """import os, subprocess, sys
from pathlib import Path
if os.environ.get("PR_GATE_TEST_INPUTS") == "fail":
    sys.exit(1)
common = subprocess.run(["git", "rev-parse", "--path-format=absolute", "--git-common-dir"],
                        capture_output=True, text=True, check=True).stdout.strip()
Path("build").symlink_to(Path(common).parent / "build")
"""

#: What the commit under test carries in place of both tools.
BROKEN_TOOL = "import sys\nsys.exit(9)\n"

#: The stand-in gate: `python3 FAKE_GATE SPEC`. It records where it ran in the
#: main checkout's build/ran.json, then writes the receipt SPEC describes where
#: tools/gate.py would: the directory PSIV_GATE_RECEIPT names, or (`old`, a gate
#: from before it) one under build/gate/. With `hold`, it first starts a child
#: (its pid in `child`), and with `detach` another that keeps none of its
#: descriptors, in a session of its own (its pid there), and waits for the file
#: `hold` names; `me` gets its own pid, and `mark` and `ended` name files it
#: writes as it starts and ends.
FAKE_GATE = """import json, os, signal, subprocess, sys, time
from pathlib import Path
spec = json.loads(Path(sys.argv[1]).read_text())
head = subprocess.run(["git", "rev-parse", "HEAD"], capture_output=True, text=True,
                      check=True).stdout.strip()
Path("build/ran.json").write_text(json.dumps({"cwd": os.getcwd(), "head": head}))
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


class ScratchRepo(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="pr-gate-")
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name).resolve()
        self.repo = self.tmp / "repo"
        (self.repo / "tools").mkdir(parents=True)
        scratch_git.init(self.repo)
        git(self.repo, "config", "user.email", "test@example.invalid")
        git(self.repo, "config", "user.name", "test")
        git(self.repo, "config", "commit.gpgsign", "false")
        (self.repo / ".gitignore").write_text(IGNORED)
        for tool in ("pr_gate.py", "gate_worktree.py"):
            shutil.copy(ROOT / "tools" / tool, self.repo / "tools" / tool)
        (self.repo / "tools" / "local_inputs.py").write_text(LOCAL_INPUTS)
        git(self.repo, "add", "-A")
        git(self.repo, "commit", "-q", "-m", "main")
        git(self.repo, "update-ref", "refs/remotes/origin/main", "HEAD")
        for tool in ("gate_worktree.py", "local_inputs.py"):
            (self.repo / "tools" / tool).write_text(BROKEN_TOOL)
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
        for name, source in (("systemd-run", FAKE_SYSTEMD_RUN), ("systemctl", FAKE_SYSTEMCTL)):
            (self.bin / name).write_text(f"#!{sys.executable}\n{source}")
            (self.bin / name).chmod(0o755)
        self.systemd_log = self.tmp / "systemd.log"

    def gate(self, **spec):
        """The stand-in gate's command for a spec."""
        path = self.tmp / f"spec-{len(list(self.tmp.glob('spec-*')))}.json"
        path.write_text(json.dumps(spec))
        return [sys.executable, str(self.fake), str(path)]

    def start(self, gate, commit=None, directory=None, env=None, summary=None):
        """main's copy on stdin in the main checkout, as the steward runs it."""
        source = self.tmp / "pr_gate-main.py"
        source.write_text(git(self.repo, "show", "origin/main:tools/pr_gate.py") + "\n")
        args = [sys.executable, "-", str(directory or self.gate_dir), commit or self.head,
                "--summary", str(summary or self.summary_file), "--", *gate]
        with open(source) as stdin:
            return subprocess.Popen(args, cwd=self.repo, stdin=stdin, stdout=subprocess.PIPE,
                                    stderr=subprocess.STDOUT, text=True,
                                    env={**os.environ, "PATH": f"{self.bin}:{os.environ['PATH']}",
                                         "FAKE_SYSTEMD_LOG": str(self.systemd_log), **(env or {})})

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
