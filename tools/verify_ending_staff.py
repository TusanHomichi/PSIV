#!/usr/bin/env python3
"""Regenerate six Ending staff oracle and native comparisons in one scene run.

Run in the dev shell: python3 tools/verify_ending_staff.py [--no-build].
Uses the real Ending fixture, empty isolated saves and the shared RunText2
consumer. Acceptance and file identity are owned by psiv-native-verify in Rust.
Rendering pauses between observations; simulation never skips frames.
The oracle recipe is tape 47 plus the two tape-38 RAM patches. Comparison is
psiv-compare's exact staff rectangle (24,64,256,88), at a 1280x800 viewport.
All ROM-derived inputs and outputs stay local, under build/ending-staff/.
"""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from tools.ending_verify import EndingScene, main  # noqa: E402

SCENE = EndingScene(name="staff", output_env="PSIV_STAFF_OUTPUT", quit_after=45200,
                    driver="native_ending_staff.gd")

if __name__ == "__main__":
    sys.exit(main(SCENE, __doc__))
