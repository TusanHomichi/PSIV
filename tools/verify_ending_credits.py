#!/usr/bin/env python3
"""Regenerate eight Ending credits oracle and native comparisons in one scene run.

Run in the dev shell: python3 tools/verify_ending_credits.py [--no-build].
Uses the real Ending fixture, empty isolated saves and the live credits planes
compositor. Acceptance and file identity are owned by psiv-native-verify in Rust.
Rendering pauses between observations; simulation never skips frames.
The oracle recipe is tape 48 plus the two tape-38 RAM patches. Comparison is
the full 320x224 retail frame (0,0,320,224), at a 1280x800 viewport.
All ROM-derived inputs and outputs stay local, under build/ending-credits/.
"""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from tools.ending_verify import EndingScene, main  # noqa: E402

SCENE = EndingScene(name="credits", output_env="PSIV_CREDITS_OUTPUT", quit_after=62200,
                    driver="native_ending_credits.gd")

if __name__ == "__main__":
    sys.exit(main(SCENE, __doc__))
