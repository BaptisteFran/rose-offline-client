import os
from pathlib import Path
import plistlib
import stat
import subprocess
import tarfile
import tempfile
import unittest
from unittest import mock

import unix


@unittest.skipUnless(os.name == "posix", "requires Unix modes and symlinks")
class UnixPackagingTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="rose package tests ")
        self.addCleanup(temp.cleanup)
        base = Path(temp.name)
        self.payload = base / "payload"
        self.work = base / "work"
        self.artifacts = base / "artifacts"
        for path in (self.payload, self.work, self.artifacts):
            path.mkdir()
        self.files = {
            "rose-launcher": b'#!/bin/sh\nprintf "<%s>\\n" "$@"\n',
            "launcher.toml": b'channel = "test"\n',
            "update-public.key": b"public key",
            "asset.key": bytes(32),
            "LICENSE": b"license text",
        }
        for name, contents in self.files.items():
            (self.payload / name).write_bytes(contents)
        (self.payload / "rose-launcher").chmod(0o755)
        (self.payload / "asset.key").chmod(0o600)
        (self.payload / "unrelated.file").write_text("not part of the payload", encoding="utf-8")

    def test_linux_builds_deb_and_portable_tarball(self):
        self.files["game-default.toml"] = b"# game defaults\n"
        (self.payload / "game-default.toml").write_bytes(self.files["game-default.toml"])
        stem = "RosePortalNative-1.2.3-linux-x86_64"

        def fake_dpkg(command):
            self.assertEqual(command[:3], ["dpkg-deb", "--root-owner-group", "--build"])
            root, output = map(Path, command[3:])
            metadata = root / "DEBIAN"
            self.assertEqual(list(metadata.iterdir()), [metadata / "control"])
            control = (metadata / "control").read_text(encoding="utf-8")
            self.assertIn("Package: rose-portal-native\n", control)
            self.assertIn("Version: 1.2.3\n", control)
            self.assertIn("Architecture: amd64\n", control)
            recommends = next(line for line in control.splitlines() if line.startswith("Recommends: "))
            packages = recommends.removeprefix("Recommends: ").split(", ")
            for dependency in (
                "ca-certificates", "libasound2t64 | libasound2", "libgl1", "libegl1",
                "libwayland-client0", "libwayland-egl1", "libxkbcommon-x11-0",
            ):
                self.assertIn(dependency, packages)
            install = root / "usr/lib/rose-portal-native"
            self.assertEqual({p.name for p in install.iterdir()}, self.files.keys())
            for name, contents in self.files.items():
                path = install / name
                self.assertEqual(path.read_bytes(), contents)
                self.assertEqual(stat.S_IMODE(path.stat().st_mode),
                                 0o755 if name == "rose-launcher" else 0o644)

            wrapper = root / "usr/bin/rose-portal-native"
            self.assertEqual(wrapper.read_text(encoding="utf-8"),
                             '#!/bin/sh\nexec /usr/lib/rose-portal-native/rose-launcher "$@"\n')
            self.assertEqual(stat.S_IMODE(wrapper.stat().st_mode), 0o755)
            desktop = root / "usr/share/applications/net.jibestudio.roseportal.native.desktop"
            self.assertIn("Exec=/usr/bin/rose-portal-native\nTerminal=false\n",
                          desktop.read_text(encoding="utf-8"))
            output.write_bytes(b"mock deb")

        with mock.patch.object(unix, "_run", side_effect=fake_dpkg) as run:
            deb, tarball = unix.build_linux(self.payload, self.work, self.artifacts, "1.2.3")
        run.assert_called_once()
        self.assertEqual(deb, self.artifacts / f"{stem}.deb")
        self.assertEqual(deb.read_bytes(), b"mock deb")
        self.assertEqual(tarball, self.artifacts / f"{stem}.tar.gz")
        with tarfile.open(tarball) as archive:
            self.assertTrue(archive.getmember(stem).isdir())
            self.assertEqual(set(archive.getnames()), {stem, *(f"{stem}/{n}" for n in self.files)})
            for name, contents in self.files.items():
                member = archive.getmember(f"{stem}/{name}")
                self.assertEqual(member.mode, 0o755 if name == "rose-launcher" else 0o644)
                with archive.extractfile(member) as file:
                    self.assertEqual(file.read(), contents)

    def test_macos_layout_and_signing(self):
        identity = "Developer ID Application: Example Developer (TESTTEAM)"
        for platform, sign_identity, flags in (
            ("macos-aarch64", None, ["--sign", "-", "--timestamp=none"]),
            ("macos-x86_64", identity, ["--sign", identity, "--options", "runtime", "--timestamp"]),
        ):
            with self.subTest(platform=platform):
                stem = f"RosePortalNative-1.2.3-{platform}"

                def fake_tool(command):
                    if command[:2] != ["hdiutil", "create"]:
                        return
                    image = Path(command[command.index("-srcfolder") + 1])
                    app = image / "Rose Portal Native.app"
                    image_files = {app.name, "Applications"}
                    if sign_identity is None:
                        image_files.add("Read Me.txt")
                        self.assertIn("has not been notarized", (image / "Read Me.txt").read_text())
                    self.assertEqual({p.name for p in image.iterdir()}, image_files)
                    self.assertEqual(os.readlink(image / "Applications"), "/Applications")
                    contents = app / "Contents"
                    with (contents / "Info.plist").open("rb") as file:
                        info = plistlib.load(file)
                    self.assertEqual(info["CFBundleIdentifier"], "net.jibestudio.roseportal.native")
                    self.assertEqual(info["CFBundleExecutable"], "rose-launcher")
                    self.assertEqual(info["CFBundlePackageType"], "APPL")
                    self.assertEqual(info["CFBundleShortVersionString"], "1.2.3")
                    binary = contents / "MacOS/rose-launcher"
                    self.assertEqual(list(binary.parent.iterdir()), [binary])
                    self.assertEqual(binary.read_bytes(), self.files[binary.name])
                    self.assertEqual(stat.S_IMODE(binary.stat().st_mode), 0o755)
                    resources = contents / "Resources"
                    resource_names = self.files.keys() - {binary.name}
                    self.assertEqual({p.name for p in resources.iterdir()}, resource_names)
                    for name in resource_names:
                        self.assertEqual((resources / name).read_bytes(), self.files[name])
                    Path(command[-1]).write_bytes(b"mock dmg")

                with mock.patch.object(unix, "_run", side_effect=fake_tool) as run:
                    outputs = unix.build_macos(
                        self.payload, self.work, self.artifacts, "1.2.3", platform, sign_identity,
                    )
                sign, verify_app, create, verify_disk = [call.args[0] for call in run.call_args_list]
                app = str(Path(create[create.index("-srcfolder") + 1]) / "Rose Portal Native.app")
                self.assertEqual(sign, ["codesign", "--force", *flags, app])
                self.assertEqual(verify_app, ["codesign", "--verify", "--strict", app])
                self.assertEqual(create[-3:-1], ["-format", "UDZO"])
                self.assertEqual(verify_disk, ["hdiutil", "verify", create[-1]])
                self.assertEqual(outputs, [self.artifacts / f"{stem}.dmg"])
                self.assertEqual(outputs[0].read_bytes(), b"mock dmg")

    def test_missing_dpkg_deb_is_reported(self):
        with mock.patch.object(unix.subprocess, "run", side_effect=FileNotFoundError):
            with self.assertRaisesRegex(RuntimeError, "tool not found on PATH: dpkg-deb"):
                unix.build_linux(self.payload, self.work, self.artifacts, "1.2.3")

    def test_failed_image_verification_does_not_publish(self):
        def fake_tool(command, **kwargs):
            self.assertTrue(kwargs["check"])
            if command[:2] == ["hdiutil", "create"]:
                Path(command[-1]).write_bytes(b"mock dmg")
            if command[:2] == ["hdiutil", "verify"]:
                raise subprocess.CalledProcessError(1, command, output="checksum mismatch")

        with mock.patch.object(unix.subprocess, "run", side_effect=fake_tool):
            with self.assertRaisesRegex(RuntimeError, r"hdiutil verify .*\(exit 1\):\nchecksum mismatch"):
                unix.build_macos(self.payload, self.work, self.artifacts, "1.2.3", "macos-aarch64", None)
        self.assertEqual(list(self.artifacts.iterdir()), [])


if __name__ == "__main__":
    unittest.main()
