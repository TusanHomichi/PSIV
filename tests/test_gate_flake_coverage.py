"""The asset-free CI lanes execute the test modules their checks name.

`platform-tests` runs the shared `platformTests` list, the one its
`passthru.testFiles` is derived from, so the negative check's map from a test
file to the check that runs it is the list the check executes; `gate-tests`
names only the directly discovered modules and the adapter suites it runs.
"""
import re
import unittest
from pathlib import Path


def platform_modules(flake):
    block = flake.split('platform-tests =', 1)[1].split('touch $out', 1)[0]
    command = re.search(r"python3 -m unittest ([^\n]+)", block)
    if command is None or command[1] != '${lib.concatStringsSep " " platformTests}':
        raise AssertionError("platform check must execute the shared platformTests list")
    declared = re.search(r'platformTests = \[(.*?)\];', flake, re.S)
    if declared is None:
        raise AssertionError("missing platformTests list")
    return re.findall(r'"([^"\n]+)"', declared[1])


class FlakeCoverage(unittest.TestCase):
    def setUp(self):
        self.flake = (Path(__file__).resolve().parents[1] / "flake.nix").read_text()

    def test_platform_check_lists_only_modules_that_exist(self):
        modules = platform_modules(self.flake)
        self.assertTrue(modules)
        root = Path(__file__).resolve().parents[1]
        for name in modules:
            with self.subTest(module=name):
                self.assertTrue((root / (name.replace(".", "/") + ".py")).is_file(),
                                f"{name} is listed but there is no such module")

    def test_not_executing_shared_list_fails(self):
        for command in ('tests.test_native_rss', '${lib.concatStringsSep " " anotherList}'):
            with self.subTest(command=command), self.assertRaises(AssertionError):
                platform_modules(self.flake.replace(
                    '${lib.concatStringsSep " " platformTests}', command,
                ))

    def test_gate_coverage_names_direct_modules_and_adapter_suites_only(self):
        block = self.flake.split('gate-tests =', 1)[1].split("} ''", 1)[0]
        declared = re.search(r'passthru.testFiles = \[(.*?)\];', block, re.S)
        self.assertIsNotNone(declared)
        self.assertEqual(set(re.findall(r'"([^"\n]+)"', declared[1])), {
            'tests/test_gate*.py',
            'tests/test_heavy_lock.py',
            'tests/test_heavy_lock_runner_wait.py',
        })


if __name__ == "__main__":
    unittest.main()
