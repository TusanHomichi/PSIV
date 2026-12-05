"""The command line: the arguments, and the process exit status.

`--out` and one of `--formation` / `--event` are required; everything else has a default that the
ledger's captures were taken with. The exit status is the tool's own verdict:
`0` when every check passed, `1` when a required ability never fired or
`python3 -m oracle.rng_trace check` failed on the capture, `2` when the
request itself was refused (`ForceError`) or the parser rejected it.
"""
from __future__ import annotations

import argparse
import sys

from .errors import ForceError
from .phases import run
from .runs import ORACLE, ROOT

DEFAULT_TAPE = ORACLE / "tapes" / "07_first_battle.tape"
DEFAULT_DATA_DIR = ROOT / "runtime-pack"
DEFAULT_RAM_MAP = ORACLE / "ram_map.json"


def parser() -> argparse.ArgumentParser:
    parsed = argparse.ArgumentParser(
        description="Force a formation into a battle and capture it.")
    parsed.add_argument("--formation",
                        help="formation id, decimal or 0x-prefixed")
    parsed.add_argument("--event", default=None,
                        help="an event battle's `Event_Battle_Index` instead "
                             "of a formation: the boss formation "
                             "`battle/formations.json` lists for it, "
                             "forced by writing that byte (no group, no "
                             "draw)")
    parsed.add_argument("--out", required=True, help="output directory")
    parsed.add_argument("--policy", default="attack",
                        choices=("attack", "defend"))
    parsed.add_argument("--party-script", default="",
                        help="JSON per-player-round commands, entered through live menus; "
                             "requires a scout prepared with --prepare-script")
    parsed.add_argument("--prepare-script", action="store_true",
                        help="cache the base tape's actual party/inventory RAM at the "
                             "encounter seam, then stop (no forced fight)")
    parsed.add_argument("--runtime-pack", default=str(ROOT / "runtime-pack"),
                        help="ignored runtime pack: battle command definitions")
    parsed.add_argument("--ram-patch", action="append", default=[],
                        help="explicit party/inventory fixture FRAME:ADDRESS:HEX at "
                             "battle_first+1; never command or cursor RAM")
    parsed.add_argument("--delay", type=int, default=0,
                        help="idle frames between the field prefix and the "
                             "policy; may change rolls, but event/script loading can absorb it")
    parsed.add_argument("--repeats", type=int, default=900,
                        help="policy blocks (attack: one 16-frame press)")
    parsed.add_argument("--max-rounds", type=int, default=0,
                        help="capture up to this many rounds and stop: the "
                             "fixture records outcome `truncated` with the "
                             "rounds captured, and a battle that ends inside "
                             "the cap simply ends (0 = capture the whole "
                             "battle)")
    parsed.add_argument("--durable", action="store_true",
                        help="patch each living party-side fighter's current "
                             "and maximum HP to 999 at the battle's start, so "
                             "a weak tape party survives long enough to show "
                             "the formation's later actions; every other stat "
                             "stays the tape's")
    parsed.add_argument("--vehicle", type=int, default=None,
                        help="which VehicleData record fights the forced "
                             "battle: 1 Land Rover, 2 Ice Digger, "
                             "3 Hydrofoil. Only a formation in one of the "
                             "four vehicle tables (8, 9, 10, 13) has one, and "
                             "the table's own region decides which values it "
                             "can seat")
    parsed.add_argument("--base-tape", default=str(DEFAULT_TAPE))
    parsed.add_argument("--data-dir", default=str(DEFAULT_DATA_DIR),
                        help="the runtime pack directory (its battle/ tables)")
    parsed.add_argument("--ram-map", default=str(DEFAULT_RAM_MAP))
    parsed.add_argument("--require-ability", action="append", default=[],
                        type=lambda v: int(v, 0),
                        help="fail unless this enemy ability id was used")
    parsed.add_argument("--scout", default="", help="scout cache path")
    parsed.add_argument("--refresh-scout", action="store_true")
    parsed.add_argument("--dry-run", action="store_true",
                        help="write the tape and the selector patches, then "
                             "stop (needs scout data, starts no oracle run)")
    return parsed


def main(argv: list[str] | None = None) -> int:
    args = parser().parse_args(argv)
    if (args.formation is None) == (args.event is None):
        parser().error("exactly one of --formation and --event is required")
    try:
        return run(args)
    except ForceError as error:
        print(f"force_battle: {error}", file=sys.stderr)
        return 2
