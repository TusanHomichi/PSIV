#!/usr/bin/env bash
# Verification run for the PSIV emulator oracle.
#
# Everything the harness claims is re-derived here from the cartridge, so a
# green run means the numbers in oracle/README.md are still true.
#
# Two lanes:
#
#   ./oracle/verify.sh          fast lane - the structural checks and the short
#                               tapes. Well under five minutes; this is what to
#                               run routinely and before handing work over.
#   ./oracle/verify.sh --full   everything, adding the battle tapes and the
#                               level-up grind. Tape 10 alone is ~55k frames,
#                               so the full lane runs for tens of minutes.
#
# The split is by tape cost, not by importance: the fast lane still proves
# determinism, both byte-order accessors, walk timing, talk behaviour, the RNG
# transcription and the wander rule. The full lane adds everything that needs a
# battle, which is where the frames go.
#
# Checks are ordered cheapest-first; any failure aborts.
set -euo pipefail

LANE=fast
case "${1-}" in
	--full) LANE=full ;;
	"") ;;
	*) printf 'usage: %s [--full]\n' "$0" >&2; exit 2 ;;
esac

cd "$(dirname "$(realpath "$0")")/.."
ORACLE=oracle
CORE=$ORACLE/core/genesis_plus_gx_libretro.so
ROM="Phantasy Star IV (USA).md"
ROM_SHA=511f35cc11f88316f8b8940e28ab298bd75a4da193672a80172884d6eb913b6a
OUT=$ORACLE/logs
pass() { printf '  ok    %s\n' "$1"; }
fail() { printf '  FAIL  %s\n' "$1" >&2; exit 1; }

printf '== inputs (%s lane) ==\n' "$LANE"
[ -f "$ROM" ] || fail "ROM not found: $ROM"
got=$(sha256sum "$ROM" | cut -d' ' -f1)
[ "$got" = "$ROM_SHA" ] || fail "ROM sha256 is $got, expected $ROM_SHA"
pass "ROM sha256 matches the dump the RAM map was written against"

[ -f "$CORE" ] || fail "core missing: $CORE (run oracle/build_core.sh)"
pass "Genesis Plus GX core present"

echo "== build =="
mkdir -p "$ORACLE/bin" "$OUT"
# Resolve psiv-oracle once (explicit override, PSIV_NO_CARGO PATH lookup, or cargo build).
if [ -n "${PSIV_ORACLE_BINARY+x}" ]; then
	[ -n "$PSIV_ORACLE_BINARY" ] || fail "PSIV_ORACLE_BINARY is set but empty"
	ORACLE_MANAGER=$PSIV_ORACLE_BINARY
elif [ "${PSIV_NO_CARGO-}" = 1 ]; then
	ORACLE_MANAGER=$(command -v psiv-oracle) \
		|| fail "psiv-oracle not found on PATH (PSIV_NO_CARGO=1)"
else
	cargo build --locked --quiet --manifest-path rust/Cargo.toml -p psiv-oracle
	case "${CARGO_TARGET_DIR-}" in
		"") ORACLE_TARGET=$PWD/rust/target ;;
		/*) ORACLE_TARGET=$CARGO_TARGET_DIR ;;
		*) ORACLE_TARGET=$PWD/$CARGO_TARGET_DIR ;;
	esac
	ORACLE_MANAGER=$ORACLE_TARGET/debug/psiv-oracle
fi
[ -f "$ORACLE_MANAGER" ] && [ -x "$ORACLE_MANAGER" ] \
	|| fail "psiv-oracle binary must be an executable file: $ORACLE_MANAGER"
export PSIV_ORACLE_BINARY="$ORACLE_MANAGER"
psiv-oracle() { "$ORACLE_MANAGER" "$@" --repo-root "$PWD"; }
psiv-oracle build
BIN=$(psiv-oracle --path)
pass "host builds clean; build-id $(psiv-oracle --build-id)"

# The C host reads ram_map.tsv, but ram_map.json is the source of truth. If the
# generated file were allowed to drift, the logs would silently describe the
# wrong addresses, so regenerate and demand no diff.
cp "$ORACLE/ram_map.tsv" "$ORACLE/ram_map.tsv.check"
psiv-oracle gen-ram-map >/dev/null
if ! diff -q "$ORACLE/ram_map.tsv" "$ORACLE/ram_map.tsv.check" >/dev/null; then
	mv "$ORACLE/ram_map.tsv.check" "$ORACLE/ram_map.tsv"
	fail "ram_map.tsv is stale; regenerate it with psiv-oracle gen-ram-map and re-run"
fi
rm -f "$ORACLE/ram_map.tsv.check"
pass "ram_map.tsv matches ram_map.json"

# Each run logs only the groups its checks read: the full 656-column map makes
# 60MB logs per tape for no benefit here.
run() { "$BIN" --core "$CORE" --rom "$ROM" --map "$ORACLE/ram_map.tsv" \
                --tape "$1" --out "$2" "${@:3}"; }

echo "== determinism =="
# The whole point of the harness: same tape in, same log out, bit for bit.
run "$ORACLE/tapes/01_newgame_to_first_control.tape" "$OUT/verify_run1.csv" \
    --groups core,pos,input,party,collision
run "$ORACLE/tapes/01_newgame_to_first_control.tape" "$OUT/verify_run2.csv" \
    --groups core,pos,input,party,collision
cmp -s "$OUT/verify_run1.csv" "$OUT/verify_run2.csv" \
	|| fail "two runs of tape A differ - the harness is not deterministic"
pass "tape A replays byte-identically ($(sha256sum <"$OUT/verify_run1.csv" | cut -c1-16)...)"

# --- fast lane tapes -------------------------------------------------------
run "$ORACLE/tapes/02_walk_timing.tape" "$OUT/verify_walk.csv" \
    --groups core,pos,collision
run "$ORACLE/tapes/03_npc_talk.tape" "$OUT/verify_talk.csv" \
    --groups core,pos,window
run "$ORACLE/tapes/08_rng_characterization.tape" "$OUT/verify_rng.csv" \
    --groups core,rng
run "$ORACLE/tapes/08_rng_characterization.tape" "$OUT/verify_objects.csv" \
    --groups core,rng,objects
run "$ORACLE/tapes/04_alys_joins.tape" "$OUT/verify_alys.csv" \
    --groups core,party
run "$ORACLE/tapes/11_beside_press.tape" "$OUT/verify_beside.csv" \
    --groups core,pos,window,text
run "$ORACLE/tapes/16_page_boundary.tape" "$OUT/verify_page.csv" \
    --groups core,window,text
run "$ORACLE/tapes/17_flag_alias.tape" "$OUT/verify_flags.csv" \
    --groups core,flagbytes
run "$ORACLE/tapes/18_flag_round_trip.tape" "$OUT/verify_roundtrip.csv" \
    --groups core,objects,flagbytes
run "$ORACLE/tapes/19_chest_map_objects.tape" "$OUT/verify_chestmap.csv" \
    --groups core,pos,window,objects,flagbytes,chars
run "$ORACLE/tapes/20_chest_round_trip.tape" "$OUT/verify_chesttrip.csv" \
    --groups core,pos,window,objects,flagbytes,chars
run "$ORACLE/tapes/21_second_chest.tape" "$OUT/verify_chest2.csv" \
    --groups core,pos,window,objects,flagbytes,chars,party

echo "== findings =="
psiv-oracle verify-checks findings "$OUT"

if [ "$LANE" = fast ]; then
	echo
	echo "fast lane passed (run with --full for the battle tapes)"
	exit 0
fi

# --- full lane tapes -------------------------------------------------------
echo "== full lane tapes =="
run "$ORACLE/tapes/07_first_battle.tape" "$OUT/verify_battle.csv" \
    --groups core,battle,bhit,enemy,chars,rng
run "$ORACLE/tapes/09_second_battle.tape" "$OUT/verify_battle2.csv" \
    --groups core,battle,bhit,enemy,chars,rng
run "$ORACLE/tapes/10_levelup.tape" "$OUT/verify_levelup.csv" \
    --groups core,battle,bhit,enemy,chars,rng
run "$ORACLE/tapes/12_escape.tape" "$OUT/verify_escape.csv" \
    --groups core,battle,chars
run "$ORACLE/tapes/14_defend.tape" "$OUT/verify_defend.csv" \
    --groups core,battle,bcmd,chars

echo "== battle findings =="
psiv-oracle verify-checks battle-findings "$OUT"

echo
echo "full lane passed"
