import re
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

if __package__:
    from . import windows
else:
    import windows


PAYLOAD_FILES = ("rose-launcher.exe", "launcher.toml", "update-public.key", "asset.key", "LICENSE")
SCRIPT = Path(__file__).with_name("installer.nsi")
VERSION = "1.2.3"
ARTIFACT = "RosePortalNative-1.2.3-windows-x86_64-setup.exe"


class WindowsBuildTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.payload = self.root / "prévalidated payload ${local}"
        self.work = self.root / "working space"
        self.artifacts = self.root / "build output"
        for directory in (self.payload, self.work, self.artifacts):
            directory.mkdir()
        for name in PAYLOAD_FILES:
            (self.payload / name).write_bytes(name.encode("ascii"))

    def build(self):
        return windows.build_windows(self.payload, self.work, self.artifacts, VERSION)

    def test_stages_allowlisted_inputs_and_uses_host_options(self):
        compiler = self.root / "NSIS tools" / "makensis"
        (self.payload / "unrelated.txt").write_bytes(b"not for distribution")
        game_default = self.payload / "game-default.toml"
        for platform, prefix, include_default in (("linux", "-", False), ("win32", "/", True)):
            with self.subTest(platform=platform):
                inputs = set(PAYLOAD_FILES)
                defines = [f"{prefix}DBOOTSTRAP_VERSION={VERSION}"]
                if include_default:
                    game_default.write_bytes(b"bootstrap template")
                    inputs.add(game_default.name)
                    defines.append(f"{prefix}DWITH_GAME_DEFAULT")

                def fake_compile(argv, *, cwd, **kwargs):
                    self.assertEqual(argv, [str(compiler), f"{prefix}V2", *defines, SCRIPT.name])
                    self.assertNotIn("shell", kwargs)
                    self.assertEqual(cwd.parent, self.work)
                    self.assertEqual({path.name for path in cwd.iterdir()}, inputs | {SCRIPT.name})
                    self.assertEqual((cwd / SCRIPT.name).read_bytes(), SCRIPT.read_bytes())
                    for name in inputs:
                        self.assertEqual((cwd / name).read_bytes(), (self.payload / name).read_bytes())
                    (cwd / "setup.exe").write_bytes(b"stub installer")

                with (
                    mock.patch.object(windows.sys, "platform", platform),
                    mock.patch.object(windows.shutil, "which", return_value=str(compiler)),
                    mock.patch.object(windows.subprocess, "run", side_effect=fake_compile),
                ):
                    self.assertEqual(self.build(), [self.artifacts / ARTIFACT])
                self.assertEqual((self.artifacts / ARTIFACT).read_bytes(), b"stub installer")
                self.assertEqual(list(self.work.iterdir()), [])

    def test_windows_program_files_fallback(self):
        program_files = self.root / "Program Files"
        program_files_x86 = self.root / "Program Files (x86)"
        with (
            mock.patch.object(windows.sys, "platform", "win32"),
            mock.patch.object(windows.shutil, "which", return_value=None),
            mock.patch.dict(windows.os.environ, {
                "ProgramFiles": str(program_files),
                "ProgramFiles(x86)": str(program_files_x86),
            }),
        ):
            for root in (program_files_x86, program_files):
                compiler = root / "NSIS" / "makensis.exe"
                compiler.parent.mkdir(parents=True)
                compiler.touch()
                self.assertEqual(windows._find_makensis(), compiler)

    def test_missing_compiler_reports_how_to_make_it_available(self):
        with (
            mock.patch.object(windows.sys, "platform", "linux"),
            mock.patch.object(windows.shutil, "which", return_value=None),
        ):
            with self.assertRaisesRegex(RuntimeError, r"NSIS 3.*PATH"):
                self.build()

    def test_compiler_failure_reports_diagnostics_and_leaves_existing_artifact(self):
        destination = self.artifacts / ARTIFACT
        destination.write_bytes(b"previous build")
        error = subprocess.CalledProcessError(1, ["makensis"], output="error: NSIS stub missing")
        with (
            mock.patch.object(windows.shutil, "which", return_value="makensis"),
            mock.patch.object(windows.subprocess, "run", side_effect=error),
        ):
            with self.assertRaisesRegex(RuntimeError, r"(?s)exit code 1.*NSIS stub missing"):
                self.build()
        self.assertEqual(destination.read_bytes(), b"previous build")
        self.assertEqual(list(self.work.iterdir()), [])

    def test_success_without_compiler_output_is_an_error(self):
        with (
            mock.patch.object(windows.shutil, "which", return_value="makensis"),
            mock.patch.object(windows.subprocess, "run"),
        ):
            with self.assertRaisesRegex(RuntimeError, r"nonempty setup\.exe"):
                self.build()
        self.assertEqual(list(self.artifacts.iterdir()), [])

    def test_real_compiler_when_available(self):
        try:
            windows._find_makensis()
        except RuntimeError as error:
            self.skipTest(str(error))
        (self.payload / "game-default.toml").write_bytes(b"# bootstrap template\n")
        self.assertEqual(self.build(), [self.artifacts / ARTIFACT])
        with (self.artifacts / ARTIFACT).open("rb") as installer:
            self.assertEqual(installer.read(2), b"MZ")


class InstallerScriptTests(unittest.TestCase):
    def test_install_is_per_user_and_namespaced(self):
        script = SCRIPT.read_text(encoding="utf-8")
        self.assertIn("Unicode true\nRequestExecutionLevel user\n", script)
        self.assertIn('!define PRODUCT_ID "RosePortalNative"', script)
        self.assertIn(r'!define INSTALL_DIR "$LOCALAPPDATA\Programs\${PRODUCT_NAME}"', script)
        self.assertIn(r'\CurrentVersion\Uninstall\${PRODUCT_ID}"', script)
        self.assertNotRegex(script, r"\bHKLM\b")
        self.assertIn('WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${BOOTSTRAP_VERSION}"', script)
        self.assertIn(
            r'CreateShortCut "${SHORTCUT}" "$INSTDIR\rose-launcher.exe"' + "\n", script,
        )

    def test_uninstall_has_only_explicit_bootstrap_deletions(self):
        script = SCRIPT.read_text(encoding="utf-8")
        uninstall = script.split('Section "Uninstall"', 1)[1].split("SectionEnd", 1)[0]
        self.assertCountEqual(
            re.findall(r"(?m)^\s*((?:Delete(?:RegKey)?|RMDir) .+)$", uninstall),
            [
                *(rf'Delete "$INSTDIR\{name}"' for name in (*PAYLOAD_FILES, "game-default.toml")),
                r'Delete "$INSTDIR\${UNINSTALL_EXE}"',
                'Delete "${SHORTCUT}"',
                'RMDir "${SHORTCUT_DIR}"',
                'RMDir "$INSTDIR"',
                'DeleteRegKey HKCU "${UNINSTALL_KEY}"',
            ],
        )


if __name__ == "__main__":
    unittest.main()
