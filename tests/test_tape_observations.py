"""The shared launcher checks the compiled verifier before running a request."""
import hashlib
import json
from pathlib import Path
import tempfile
import unittest


class VerifierBootstrap(unittest.TestCase):
    def test_local_bootstrap_refuses_missing_or_stale_binary_before_validation(self):
        from unittest.mock import patch
        from tools import native_verifier
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name in native_verifier.INPUTS:
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text('current source')
            with patch.object(native_verifier, 'ROOT', root), \
                    patch.dict('os.environ', {}, clear=True), \
                    patch.object(native_verifier.rust_helper, 'exchange', return_value={}) as exchange:
                with self.assertRaisesRegex(ValueError, 'missing or stale'):
                    native_verifier.verify({'operation': 'requests'})
                exchange.assert_not_called()
                binary = root / 'rust/target/debug/psiv-native-verify'
                binary.parent.mkdir(parents=True)
                binary.touch()
                with self.assertRaisesRegex(ValueError, 'missing or stale'):
                    native_verifier.verify({'operation': 'requests'})
                exchange.assert_called_once_with(binary, {'operation': 'identity'}, 'Rust native verifier')

    def test_prepare_rebuilds_cold_and_stale_artifacts_and_checks_result_identity(self):
        import contextlib
        import itertools
        from types import SimpleNamespace
        from unittest.mock import patch
        from tools import native_verifier
        for initial, configured in itertools.product(
                ('cold', 'stale', 'workspace-stale', 'retained-library'), (False, True)):
            with self.subTest(initial=initial, configured=configured), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                expected = {}
                for name in native_verifier.INPUTS:
                    path = root / name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_text('current source')
                    expected[name] = hashlib.sha256(b'current source').hexdigest()
                target = root / ('configured-target' if configured else 'rust/target')
                environment = {'CARGO_TARGET_DIR': str(target)} if configured else {}
                workspace_test = target / 'debug/deps/workspace-test'
                workspace_test.parent.mkdir(parents=True)
                workspace_test.write_bytes(b'workspace executable')
                workspace_binary = target / 'debug/psiv-native-verify'
                if initial == 'workspace-stale':
                    workspace_binary.touch()
                private_target = target / 'rust-helpers'
                binary = private_target / 'debug/psiv-native-verify'
                binary.parent.mkdir(parents=True)
                if initial == 'stale':
                    binary.touch()
                if initial == 'retained-library':
                    library = private_target / 'debug/build/linked/old.rlib'
                    library.parent.mkdir(parents=True)
                    library.write_bytes(b'old code with restored source timestamp')
                fresh = False
                def build(command, **kwargs):
                    nonlocal fresh
                    # A missing/wrong --target-dir reproduces the gate race:
                    # cargo clean would delete the running lane's executables.
                    self.assertIn('--target-dir', command)
                    self.assertEqual(Path(command[command.index('--target-dir') + 1]), private_target)
                    if command[:2] == ['cargo', 'clean']:
                        self.assertFalse(fresh)
                        binary.unlink(missing_ok=True)
                        return SimpleNamespace(returncode=0, stderr='', stdout='')
                    self.assertEqual(command[:3], ['cargo', 'build', '--quiet'])
                    self.assertIn('psiv-native-verify', command)
                    # The verifier records source hashes independent of the
                    # objects Cargo links. Even a missing verifier may have
                    # left a dependency built from another checkout.
                    intermediates = Path(kwargs['env']['CARGO_BUILD_BUILD_DIR'])
                    self.assertEqual(intermediates.parent, target)
                    self.assertEqual(list(intermediates.iterdir()), [])
                    fresh = True
                    binary.touch()
                    return SimpleNamespace(returncode=0, stderr='', stdout=json.dumps({
                        'reason': 'compiler-artifact', 'target': {'name': 'psiv-native-verify'},
                        'executable': str(binary)}))
                with patch.object(native_verifier, 'ROOT', root), \
                        patch.dict('os.environ', environment, clear=True), \
                        patch.object(native_verifier.rust_helper, 'exchange', side_effect=lambda *args: expected if fresh else {}), \
                        patch.object(native_verifier.rust_helper.subprocess, 'run', side_effect=build) as cargo, \
                        patch('tools.heavy_lock.heavy_lock_path', return_value=root / 'lock'), \
                        patch('tools.heavy_lock.hold_heavy_lock', return_value=contextlib.nullcontext()):
                    self.assertEqual(native_verifier.prepare(), binary)
                    expected_calls = 2 if initial in ('stale', 'workspace-stale') else 1
                    self.assertEqual(cargo.call_count, expected_calls)
                    self.assertEqual(native_verifier.prepare(), binary)
                    self.assertEqual(cargo.call_count, expected_calls)  # no second build
                    self.assertEqual(workspace_test.read_bytes(), b'workspace executable')
                    self.assertEqual(workspace_binary.exists(), initial == 'workspace-stale')

    def test_prepare_packaged_override_needs_no_cargo_or_local_source(self):
        from unittest.mock import patch
        from tools import native_verifier
        with patch.dict('os.environ', {'PSIV_NATIVE_VERIFY_BINARY': '/packaged/verifier'}), \
                patch.object(native_verifier.rust_helper, 'source_inputs', side_effect=AssertionError('source lookup')), \
                patch.object(native_verifier.rust_helper.subprocess, 'run', side_effect=AssertionError('cargo')):
            self.assertEqual(native_verifier.prepare(), Path('/packaged/verifier'))

    def test_stale_cleanup_failure_aborts_before_build(self):
        import contextlib
        from types import SimpleNamespace
        from unittest.mock import patch
        from tools import native_verifier
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name in native_verifier.INPUTS:
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                (root / name).write_text('current source')
            binary = root / 'rust/target/rust-helpers/debug/psiv-native-verify'
            binary.parent.mkdir(parents=True)
            binary.touch()
            with patch.object(native_verifier, 'ROOT', root), \
                    patch.dict('os.environ', {}, clear=True), \
                    patch.object(native_verifier.rust_helper, 'exchange', return_value={}), \
                    patch('tools.heavy_lock.heavy_lock_path', return_value=root / 'lock'), \
                    patch('tools.heavy_lock.hold_heavy_lock', return_value=contextlib.nullcontext()), \
                    patch.object(native_verifier.rust_helper.subprocess, 'run', return_value=SimpleNamespace(returncode=1, stderr='clean failed')) as cargo:
                with self.assertRaisesRegex(ValueError, 'cannot clean stale'):
                    native_verifier.prepare()
                cargo.assert_called_once()
                self.assertEqual(cargo.call_args.args[0][:2], ['cargo', 'clean'])
