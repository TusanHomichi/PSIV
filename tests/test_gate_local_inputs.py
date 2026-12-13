"""What `tools/local_inputs.py link` gives a gate worktree, in the flake's
gate-tests.

    PYTHONPATH=. python3 -m unittest tests.test_gate_local_inputs -v

The steward's gate links its worktree's inputs with main's copy of the tool
(`tools/pr_gate.py`), so what that copy builds and links is the gate's input
set. It builds and links the runtime pack alone: the research extract
(`python3 -m psiv_tools extract`, the main checkout's `generated/`) has no
runtime, oracle or test reader, so the gate neither builds it nor links the
main checkout's. Uses the scratch repository of `tests/test_local_inputs.py`
and a builder that only records what it was asked to build; no ROM, no cargo.
"""
import os
import unittest

from tests.test_local_inputs import Builds, ScratchCase
from tools.local_inputs import link


class GateInputs(ScratchCase):
    def test_a_change_to_what_psiv_pack_is_built_from_builds_the_pack(self):
        for relative in ("rust/psiv-pack/src/lib.rs", "rust/psiv-data/src/lib.rs",
                         "rust/psiv-core/src/lib.rs", "rust/psiv-runtime/src/lib.rs",
                         "rust/Cargo.lock", "rust/Cargo.toml"):
            with self.subTest(relative=relative):
                builds = Builds()
                old = self.worktree(f"old-{relative.replace('/', '-')}")
                link(old, build=builds)
                self.commit(relative, (self.main / relative).read_text() + "// 2\n")
                new = self.worktree(f"new-{relative.replace('/', '-')}")
                link(new, build=builds)
                self.assertEqual(builds.calls[-1:], [("runtime-pack", new.name)])
                self.assertNotEqual(self.entry_of(old, "runtime-pack"),
                                    self.entry_of(new, "runtime-pack"))

    def test_the_research_extract_is_neither_built_nor_linked(self):
        (self.main / "generated").mkdir()
        (self.main / "generated" / "enemies.json").write_text("[]\n")
        worktree = self.worktree("gate")
        built = []

        def build(entry, _worktree, _source, output):
            built.append(entry.name)
            output.mkdir(parents=True)

        link(worktree, build=build)
        self.assertEqual(built, ["runtime-pack"])
        self.assertTrue((worktree / "runtime-pack").is_symlink())
        self.assertFalse(os.path.lexists(worktree / "generated"))
        # The cache holds the pack's entry and nothing else.
        self.assertEqual([path.name for path in self.cache.iterdir() if path.is_dir()],
                         [self.entry_of(worktree, "runtime-pack").name])


if __name__ == "__main__":
    unittest.main()
