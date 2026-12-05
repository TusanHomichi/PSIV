"""How tools/certify.py spreads its captures over Godot launches and workers.

A pair's clone environment fixes the run it captures from: the clone is
deterministic, so pairs with identical environments replay the same run and
share one Godot launch (`group_tasks`), whose capture schedule saves each
pair's frame at its own tick. The launches run across N workers
(`run_captures`, N from `job_count`), the longest first, each worker holding
one display and one project copy for its life.
"""
import queue
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from pathlib import Path
from typing import NamedTuple

#: Workers when `--jobs` is not given, before the godot slot cap applies.
DEFAULT_JOBS = 3


def job_count(requested, cap):
    """Workers for a run: `requested` (default min(DEFAULT_JOBS, cap)), or a
    ValueError when it is not 1..cap, since more could never be granted."""
    if requested is None:
        return min(DEFAULT_JOBS, cap)
    if not 1 <= requested <= cap:
        raise ValueError(f"--jobs {requested}: the godot slot cap is {cap} "
                         "(PSIV_GODOT_SLOTS raises it)")
    return requested


class Group(NamedTuple):
    """One Godot launch: named for its first pair in table order, the
    environment its pairs share, and their `(pair, tick)` captures in tick
    order."""
    name: str
    env: dict
    items: tuple

    @property
    def last_tick(self):
        return self.items[-1][1]


class Capture(NamedTuple):
    """One pair's capture: its PNG, then its launch's Godot exit, seconds,
    group name, captured output and `--log-file`."""
    shot: Path
    code: int
    seconds: float
    group: str
    run_log: Path
    godot_log: Path


def group_tasks(tasks):
    """The `(name, env, tick)` tasks as launches: one `Group` per distinct
    `env`, captures in tick order, groups by descending last tick so the
    longest launch starts first. Ties keep the order of `tasks`."""
    members = {}
    for name, env, tick in tasks:
        members.setdefault(tuple(sorted(env.items())), []).append((name, env, tick))
    groups = [Group(same[0][0], same[0][1],
                    tuple(sorted(((name, tick) for name, _, tick in same),
                                 key=lambda item: item[1])))
              for same in members.values()]
    return sorted(groups, key=lambda group: -group.last_tick)


def run_captures(groups, jobs, receipt, display, take, results=None, *, projects):
    """Launch every `Group` across `jobs` workers in the order given
    (`group_tasks` puts the longest first); fills and returns `results`,
    `{pair: Capture}`.

    Each worker owns one display from `display(log)` (certify's
    `xvfb_display`) and one of `projects` (the run root's project copies, at
    least `jobs` of them) for its life. `take(name, env, items, receipt,
    display, project)` makes one launch and returns `({pair: shot}, godot
    exit, run log, godot log)`: certify's `capture_group` with the run root
    bound, which `main` passes; it has no default, since `capture_group` alone
    cannot run without that run root. When a launch raises or the wait is
    interrupted (Ctrl-C), the queued launches are cancelled, the running ones
    finish, and the exception propagates with `results` holding every capture
    that finished.
    """
    jobs = min(jobs, len(groups))
    if len(projects) < jobs:
        raise ValueError(f"{jobs} workers need {jobs} projects, not {len(projects)}")
    workers = queue.Queue()
    results = {} if results is None else results
    with ExitStack() as stack:
        for worker in range(jobs):
            workers.put((stack.enter_context(display(receipt / f"xvfb-{worker}.log")),
                         projects[worker]))

        stop = threading.Event()  # set by the first failure; a worker checks it first

        def run(group):
            if stop.is_set():
                return
            screen, project = workers.get()
            try:
                start = time.monotonic()
                shots, code, run_log, godot_log = take(group.name, group.env, group.items,
                                                       receipt, screen, project)
                seconds = round(time.monotonic() - start, 1)
                for pair, shot in shots.items():
                    results[pair] = Capture(shot, code, seconds, group.name, run_log, godot_log)
            except BaseException:
                stop.set()
                raise
            finally:
                workers.put((screen, project))

        pool = ThreadPoolExecutor(max_workers=max(jobs, 1))
        try:
            for future in [pool.submit(run, group) for group in groups]:
                future.result()
        except BaseException:
            stop.set()
            raise
        finally:
            pool.shutdown(wait=True, cancel_futures=True)
    return results
