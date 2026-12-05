"""The runtime pack's battle tables (`runtime-pack/`) and `oracle/ram_map.json`'s fields.

`psiv-pack` writes the cartridge's battle tables into the pack:
`battle/formations.json` holds each formation's enemy slots and their ids
(`formations`, and `boss_formations` by `Event_Battle_Index`), the 68 x 32
table of formation ids per group (`encounter_groups`), which group a map's
`Battle_EnemyFormationIndexes` byte holds (`map_bindings`) and each position
grid's cells (`position_grids`); `battle/enemies.json` holds the enemy
records, including the ability ids its AI can roll. `oracle/ram_map.json` is
the source of truth for addresses; `oracle/ram_map.tsv`, which the C host
reads, is generated from it and checked for drift by `oracle/verify.sh`.
"""
from __future__ import annotations

import dataclasses
import json
import pathlib

from .errors import ForceError


#: An event battle's formation, as this tool numbers it: the regular
#: formations are `0..503`, and `battle/formations.json`'s boss block is
#: reached by `Event_Battle_Index`, not by a group, so boss formation `N` is
#: `EVENT_BASE + N` here and nowhere else.
EVENT_BASE = 0x1000

#: Cells the tool writes that no capture ever reads back, so the RAM map the
#: log is built from has no column for them: `Event_Battle_Index`
#: (`ps4.constants.asm:2262`, `$FFFFECFC`), the byte `Battle_SetupEnemyData`
#: tests before it looks at any group (`ps4.asm:11815-11819`).
EXTRA_CELLS = {
    "event_battle_index": {"name": "event_battle_index", "addr": "FFFFECFC",
                           "size": 1},
}


def field_layout(ram_map: pathlib.Path) -> dict[str, dict]:
    """{name: field} from ram_map.json, the source of truth for addresses."""
    try:
        document = json.loads(ram_map.read_text())
    except (OSError, ValueError) as error:
        raise ForceError(f"cannot read {ram_map}: {error}")
    layout = {field["name"]: field for field in document["fields"]}
    for name, field in EXTRA_CELLS.items():
        layout.setdefault(name, field)
    return layout


def patch_spec(frame: int, layout: dict[str, dict], name: str,
               value: int) -> str:
    """One `--ram-patch` spec (`<frame>:<address>:<hex>`) for a named cell.

    The one place a patch is spelled, so a cell's address, width and rendering
    are decided once, from `oracle/ram_map.json`: the group selector, the seed
    word and the durable party patch all write through it.
    """
    field = layout.get(name)
    if field is None:
        raise ForceError(f"oracle/ram_map.json has no field {name}: the patch "
                         "needs it")
    size = int(field["size"])
    if not 0 <= value < 1 << (size * 8):
        raise ForceError(f"{name} = {value} does not fit {size} byte(s)")
    return f"{frame}:{field['addr']}:{value:0{size * 2}X}"


def cell_from_row(row: dict, layout: dict[str, dict], name: str) -> int:
    """One selector cell as the log renders it (ram_map's hex/decimal flag)."""
    field = layout.get(name)
    if field is None:
        raise ForceError(f"oracle/ram_map.json has no {name} field")
    if name not in row:
        raise ForceError(
            f"the scout log has no {name} column; the scout runs with "
            "`--groups` (see oracle/force/scout.py, SCOUT_GROUPS)")
    return int(row[name], 16) if field.get("hex") else int(row[name])


@dataclasses.dataclass
class Pack:
    formations: dict[int, dict]
    enemies: dict[int, dict]
    groups: dict[int, list[int]]
    maps: dict[int, dict]
    grids: dict[int, dict]

    @property
    def formation_ids(self) -> set[int]:
        return set(self.formations)

    @classmethod
    def load(cls, data_dir: pathlib.Path) -> "Pack":
        """The battle tables of the runtime pack at `data_dir`."""
        try:
            forms = json.loads((data_dir / "battle" / "formations.json").read_text())
            enemies = json.loads((data_dir / "battle" / "enemies.json").read_text())
            formations = {f["id"]: f for f in forms["formations"]}
            formations.update({EVENT_BASE + f["event_battle_index"]: f
                               for f in forms.get("boss_formations", [])})
            return cls(
                formations=formations,
                enemies={e["id"]: e for e in enemies["enemies"]},
                groups={g["group"]: g["formation_ids"]
                        for g in forms["encounter_groups"]["groups"]},
                maps={m["map_id"]: m for m in forms["map_bindings"]},
                grids={g["map"]["id"]: g for g in forms["position_grids"]},
            )
        except (OSError, KeyError, ValueError) as exc:
            raise ForceError(f"cannot read the pack in {data_dir}: {exc}")

    def group_entries(self, group: int) -> list[int]:
        try:
            return self.groups[group]
        except KeyError:
            raise ForceError(f"group {group} is not in battle/formations.json's "
                             "encounter_groups")

    def entries_for(self, formation: int) -> dict[int, list[int]]:
        """{group: [entry index, ...]} for every group holding a formation."""
        out: dict[int, list[int]] = {}
        for group, ids in sorted(self.groups.items()):
            hits = [i for i, fid in enumerate(ids) if fid == formation]
            if hits:
                out[group] = hits
        return out

    def enemies_of(self, formation: int) -> list[dict]:
        record = self.formations[formation]
        return [{"slot": entry["slot"], "id": entry["enemy_id"],
                 "maxhp": self.enemies[entry["enemy_id"]]["hp"]}
                for entry in record["enemies"]]

    def ability_ids(self, enemy_id: int) -> list[int]:
        """Every ability id this enemy can roll, regular and conditional."""
        ai = self.enemies[enemy_id].get("ai", {})
        ids = list(ai.get("regular_ability_ids", []))
        ids += list(ai.get("conditional_ability_ids", []))
        return sorted({value for value in ids if value})

    def grid_cell(self, world: int, group: int) -> tuple[int, int] | None:
        grid = self.grids.get(world)
        if grid is None:
            return None
        for y, row in enumerate(grid["cells"]):
            for x, value in enumerate(row):
                if value == group:
                    return x, y
        return None


def parse_formation(text: str, pack: Pack) -> int:
    """A `--formation` value, checked against the pack's own ids."""
    try:
        value = int(text, 0)
    except ValueError:
        raise ForceError(f"--formation {text!r} is not a number (try 0x5E)")
    regular = {fid for fid in pack.formation_ids if fid < EVENT_BASE}
    if value not in regular:
        raise ForceError(
            f"formation {value} (#${value:02X}) is not in "
            f"battle/formations.json, whose ids run "
            f"{min(regular)}..{max(regular)} (a boss formation is "
            "`--event`)")
    return value


def parse_event(text: str, pack: Pack) -> int:
    """An `--event` value as this tool numbers its formation."""
    try:
        value = int(text, 0)
    except ValueError:
        raise ForceError(f"--event {text!r} is not a number (try 8)")
    if EVENT_BASE + value not in pack.formation_ids:
        indexes = sorted(fid - EVENT_BASE for fid in pack.formation_ids
                         if fid >= EVENT_BASE)
        raise ForceError(
            f"event battle {value} has no boss formation in "
            f"battle/formations.json (indexes {indexes[0]}..{indexes[-1]})")
    return EVENT_BASE + value


def describe(pack: Pack, formation: int) -> str:
    """`formation 83 (#$53) = 1:DesrtLeach(id 81, hp 1040)`, from the pack."""
    parts = [f"{entry['slot']}:{pack.enemies[entry['id']]['symbol']}"
             f"(id {entry['id']}, hp {entry['maxhp']})"
             for entry in pack.enemies_of(formation)]
    if formation >= EVENT_BASE:
        return (f"event battle {formation - EVENT_BASE} (boss formation) = "
                + ", ".join(parts))
    return f"formation {formation} (#${formation:02X}) = " + ", ".join(parts)
