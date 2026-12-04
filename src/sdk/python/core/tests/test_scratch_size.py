"""Tests for scratch memory configuration in the public API."""

import importlib
import unittest
from unittest.mock import patch

import hyperlight_sandbox as api


class _FakeNativeSandbox:
    def __init__(self, *, scratch_size, module_path=None):
        self.scratch_size = scratch_size
        self.module_path = module_path


class TestScratchSize(unittest.TestCase):
    def test_size_strings_are_forwarded_to_both_backends(self):
        for backend in ("wasm", "hyperlight-js"):
            for size in ("1048576", "64Ki", "128Mi", "1Gi"):
                with (
                    self.subTest(backend=backend, size=size),
                    patch(
                        "hyperlight_sandbox._load_backend",
                        return_value=(backend, _FakeNativeSandbox),
                    ),
                    patch("hyperlight_sandbox.resolve_module_path", return_value="/guest.wasm"),
                ):
                    sandbox = api.Sandbox(backend=backend, scratch_size=size)
                    self.assertEqual(sandbox._inner.scratch_size, size)

    def test_platform_defaults_apply_to_sandbox_and_environment(self):
        try:
            for system, expected in (("Windows", "600Mi"), ("Linux", "60Mi"), ("Darwin", "60Mi")):
                with self.subTest(system=system), patch("platform.system", return_value=system):
                    importlib.reload(api)
                    with patch(
                        "hyperlight_sandbox._load_backend",
                        return_value=("hyperlight-js", _FakeNativeSandbox),
                    ):
                        self.assertEqual(api.Sandbox()._inner.scratch_size, expected)
                        self.assertEqual(api.Sandbox(scratch_size=None)._inner.scratch_size, expected)
                        self.assertEqual(api.SandboxEnvironment().scratch_size, expected)
        finally:
            importlib.reload(api)

    def test_environment_forwards_custom_scratch_size(self):
        tool = api.CodeExecutionTool(environment=api.SandboxEnvironment(scratch_size="96Mi"))
        with patch(
            "hyperlight_sandbox._load_backend",
            return_value=("hyperlight-js", _FakeNativeSandbox),
        ):
            sandbox = tool._get_sandbox()

        self.assertEqual(sandbox._inner.scratch_size, "96Mi")
        self.assertIs(tool._get_sandbox(), sandbox)

    def test_removed_settings_are_rejected(self):
        for constructor in (api.Sandbox, api.SandboxEnvironment):
            for setting in ("heap_size", "stack_size"):
                with self.subTest(constructor=constructor.__name__, setting=setting):
                    with self.assertRaisesRegex(TypeError, setting):
                        constructor(**{setting: "32Mi"})


if __name__ == "__main__":
    unittest.main()
