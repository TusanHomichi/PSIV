"""Command-line parsing and presentation for heavy_lock.py."""

import argparse
import subprocess
import sys


def run_parser(lock):
    parser = argparse.ArgumentParser(
        prog="python3 tools/heavy_lock.py run",
        description="Run a command holding the heavy lock.")
    parser.add_argument("--priority", action="store_true",
                        help="go ahead of every normal waiter (speedup lanes, a yield)")
    parser.add_argument("--class", dest="lock_class", choices=lock.LOCK_CLASSES,
                        help="required; see CLASS_HELP")
    parser.add_argument("--log", metavar="FILE",
                        help="write the command's stdout and stderr together to FILE")
    return parser


#: What `run` prints when no class is given, one line per class.
CLASS_HELP = {
    'exclusive': "the whole machine: the opt-level-3 extension build",
    'build': "a cargo build, test or clippy run that does not compile psiv-godot",
    'extension': "a cargo build, test or clippy run that compiles psiv-godot (or the workspace)",
    'godot': "one Godot/Xvfb run",
    'python': "the Python suite, or part of it",
    'pack': "a pack build with a built psiv-pack (`cargo run` is build)",
}


def class_usage(lock):
    """`run`'s usage line and one line per class with its units."""
    lines = ["usage: python3 tools/heavy_lock.py run [--priority] --class CLASS "
             "[--log FILE] -- <command...>", "classes (docs/DEVELOPMENT.md, \"Heavy-run lock\"):"]
    for name in lock.LOCK_CLASSES:
        units = "every unit" if name == lock.EXCLUSIVE else f"{lock.CLASS_UNITS[name]} unit(s)"
        lines.append(f"  {name:<9} {units:<12} {CLASS_HELP[name]}")
    return "\n".join(lines)


def run_command(command, output=None):
    """Run the child with inherited or merged streams and return a shell exit code."""
    try:
        code = subprocess.run(command, stdout=output,
                              stderr=subprocess.STDOUT if output is not None else None).returncode
    except OSError as error:
        print(f"heavy_lock.py: {error}", file=sys.stderr)
        return 127 if isinstance(error, FileNotFoundError) else 126
    return 128 - code if code < 0 else code


def main(lock, argv=None):
    """Print a lock path or status, check the parent, or run a command under the lock."""
    argv = list(sys.argv[1:] if argv is None else argv)
    if argv == ["check-parent"]:
        path = lock.heavy_lock_path()
        parent = lock.raw_flock_parent(path)
        if parent is not None:
            print(lock.refuse_message(path, parent), file=sys.stderr, flush=True)
            return lock.EXIT_HELD_BY_PARENT
        return 0
    if argv[:1] == ["run"]:
        options, command = (argv[1:argv.index("--")], argv[argv.index("--") + 1:]) \
            if "--" in argv else ([], argv[1:])
        args = run_parser(lock).parse_args(options)
        if not command or args.lock_class is None:
            print(class_usage(lock), file=sys.stderr)
            return 2
        with lock.hold_heavy_lock(lock_class=args.lock_class, priority=args.priority or None):
            if args.log is None:
                return run_command(command)
            try:
                with open(args.log, "wb") as output:
                    return run_command(command, output)
            except OSError as error:
                print(f"heavy_lock.py: {error}", file=sys.stderr)
                return 1
    if argv[:1] == ["status"]:
        lock.status()
        return 0
    parser = argparse.ArgumentParser(
        prog="python3 tools/heavy_lock.py",
        description="Print the repository-wide heavy-run lock path. Use `status` for its "
                    "holders and waiters, `check-parent` to refuse a raw flock parent, or "
                    "`run --class CLASS [--log FILE] -- <command>` to hold it.")
    parser.add_argument("--gate", action="store_true",
                        help="print the gate lock instead of the heavy lock")
    args = parser.parse_args(argv)
    print(lock.gate_lock_path() if args.gate else lock.heavy_lock_path())
    return 0

