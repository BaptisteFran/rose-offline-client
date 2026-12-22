import base64
import os
from pathlib import Path
import tempfile
import tomllib
import unittest
from unittest.mock import patch

from package import cli, executable_platform, export_artifacts, load_bootstrap, write_payload


def pe_header():
    dos = bytearray(64)
    dos[:2] = b"MZ"
    dos[60:64] = (len(dos)).to_bytes(4, "little")
    pe = bytearray(24)
    pe[:6] = b"PE\0\0\x64\x86"
    pe[22] = 2
    return dos + pe


def elf_header():
    data = bytearray(64)
    data[:6] = b"\x7fELF\x02\x01"
    data[16] = 3
    data[18] = 62
    return data


def macho_header(cpu):
    return b"\xcf\xfa\xed\xfe" + cpu.to_bytes(4, "little") + b"\0" * 4 + b"\x02\0\0\0"


class PackagingTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.launcher = self.root / "compiled-launcher"
        self.launcher.write_bytes(elf_header())
        self.output = self.root / "out"
        self.required = ["--platform", "linux-x86_64", "--version", "1.2.3", "--channel", "test",
                         "--launcher", str(self.launcher), "--output-dir", str(self.output)]
        self.environment = {
            "ROSE_NATIVE_UPDATES_BASE_URL": "https://downloads.example.test/native/",
            "ROSE_NATIVE_PUBLIC_KEY": "3a" * 32,
            "ROSE_NATIVE_ASSET_KEY_BASE64": base64.b64encode(b"s" * 32).decode("ascii"),
        }

    def bootstrap(self, *args, environment=None):
        with patch.dict(os.environ, self.environment if environment is None else environment, clear=True):
            return load_bootstrap(cli().parse_args([*self.required, *args]))

    def test_builds_pinned_https_configuration_without_publication_key(self):
        bootstrap = self.bootstrap("--game-ws-url", "wss://game.example.test/ws/{port}",
                                   "--game-ws-origin", "https://example.test/")
        payload = self.root / "bootstrap"
        write_payload(payload, self.launcher, bootstrap)
        config = tomllib.loads((payload / "launcher.toml").read_text())
        self.assertEqual(config, {
            "channel": "test",
            "manifest_url": "https://downloads.example.test/native/test/linux-x86_64/manifest.json",
            "public_key_file": "update-public.key",
            "asset_key_file": "asset.key",
            "minimum_revision": 1,
            "client_config_template": "game-default.toml",
            "game_ws_url": "wss://game.example.test/ws/{port}",
            "game_ws_origin": "https://example.test",
        })
        game = tomllib.loads((payload / "game-default.toml").read_text())
        self.assertEqual(game["server"], {"ws_url": "wss://game.example.test/ws/{port}",
                                          "ws_origin": "https://example.test"})
        self.assertEqual((payload / "asset.key").read_bytes(), b"s" * 32)
        self.assertEqual({file.name for file in payload.iterdir()}, {
            "rose-launcher", "launcher.toml", "update-public.key", "asset.key", "game-default.toml", "LICENSE",
        })

    def test_requires_trusted_bootstrap_inputs(self):
        for overrides in (
            {"ROSE_NATIVE_PUBLIC_KEY": "not-hex"},
            {"ROSE_NATIVE_ASSET_KEY_BASE64": "not+valid!"},
            {"ROSE_NATIVE_ASSET_KEY_BASE64": "YQ=="},
            {"ROSE_NATIVE_UPDATES_BASE_URL": "http://example.test/native"},
            {"ROSE_NATIVE_UPDATES_BASE_URL": "https://user@example.test/native"},
        ):
            with self.subTest(overrides=overrides), self.assertRaises(ValueError):
                self.bootstrap(environment=self.environment | overrides)
        for extra in (("--channel", "../test"), ("--version", "0.01.0"),
                      ("--minimum-revision", str(2**63)), ("--game-ws-url", "wss://example.test/{port}")):
            with self.subTest(extra=extra), self.assertRaises(ValueError):
                self.bootstrap(*extra)

    def test_requires_correct_binary_format_for_each_platform(self):
        for platform, data in (
            ("windows-x86_64", pe_header()),
            ("linux-x86_64", elf_header()),
            ("macos-aarch64", macho_header(0x0100000C)),
            ("macos-x86_64", macho_header(0x01000007)),
        ):
            with self.subTest(platform=platform):
                self.launcher.write_bytes(data)
                self.assertEqual(executable_platform(self.launcher), platform)
        with self.assertRaisesRegex(ValueError, "expected linux-x86_64"):
            write_payload(self.root / "rejected", self.launcher, self.bootstrap())
        self.launcher.write_bytes(b"not an executable")
        with self.assertRaises(ValueError):
            executable_platform(self.launcher)

    def test_export_never_overwrites_an_existing_installer(self):
        self.output.mkdir()
        source = self.root / "installer"
        source.write_bytes(b"new")
        installed = self.output / source.name
        installed.write_bytes(b"existing")
        with self.assertRaises(FileExistsError):
            export_artifacts([source], self.output)
        self.assertEqual(installed.read_bytes(), b"existing")


if __name__ == "__main__":
    unittest.main()
