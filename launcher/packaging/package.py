#!/usr/bin/env python3
"""Build a native Rose Portal bootstrap installer, without publishing anything."""

import argparse
import base64
import binascii
from dataclasses import dataclass, field
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
from urllib.parse import urlsplit

from unix import build_linux, build_macos
from windows import build_windows

PLATFORMS = ("windows-x86_64", "linux-x86_64", "macos-aarch64", "macos-x86_64")
LICENSE = Path(__file__).resolve().parents[2] / "LICENSE"


@dataclass(frozen=True)
class Bootstrap:
    platform: str
    version: str
    channel: str
    minimum_revision: int
    manifest_url: str
    public_key: str
    asset_key: bytes = field(repr=False)
    game_ws_url: str | None = None
    game_ws_origin: str | None = None


def cli():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--platform", required=True, choices=PLATFORMS)
    parser.add_argument("--version", required=True, help="Installer version, X.Y.Z")
    parser.add_argument("--channel", default="stable")
    parser.add_argument("--minimum-revision", type=int, default=1)
    parser.add_argument("--launcher", required=True, type=Path, help="Compiled launcher for this platform")
    parser.add_argument("--output-dir", required=True, type=Path)
    parser.add_argument("--updates-base-url", help="HTTPS root before /<channel>/<platform>/manifest.json")
    parser.add_argument("--public-key", type=Path, help="Pinned Ed25519 public key file (hex)")
    parser.add_argument("--asset-key", type=Path, help="Local prototype asset key file (32 raw bytes)")
    parser.add_argument("--game-ws-url", help="Default game WSS URL template with {port} or {wsPort}")
    parser.add_argument("--game-ws-origin", help="Default game WebSocket Origin (HTTPS)")
    parser.add_argument("--mac-sign-identity", help="Optional macOS Developer ID Application identity")
    return parser


def value(option, variable):
    return option if option is not None else os.environ.get(variable, "")


def read_key_file(path, limit):
    if not path.is_file():
        raise ValueError(f"Not a regular key file: {path}")
    with path.open("rb") as file:
        data = file.read(limit + 1)
    if len(data) > limit:
        raise ValueError(f"Unexpected key file size: {path}")
    return data


def validated_url(url, scheme):
    if not url or not url.isascii() or any(ord(char) <= 32 or ord(char) == 127 for char in url):
        raise ValueError(f"Expected a {scheme.upper()} URL")
    if any(char in url for char in "\\?#"):
        raise ValueError("URL must not contain a backslash, query, or fragment")
    parsed = urlsplit(url)
    if parsed.scheme != scheme or not parsed.hostname or parsed.username is not None:
        raise ValueError(f"Expected a {scheme.upper()} URL without credentials")
    # Accessing port also rejects malformed or out-of-range ports.
    if parsed.port == 0:
        raise ValueError("URL port must not be zero")
    if any(part in (".", "..") for part in parsed.path.split("/")):
        raise ValueError("URL path must not contain dot segments")
    return parsed


def load_bootstrap(args):
    if not re.fullmatch(r"(?:0|[1-9][0-9]{0,4})(?:\.(?:0|[1-9][0-9]{0,4})){2}", args.version) or any(
        int(part) > 65535 for part in args.version.split(".")
    ):
        raise ValueError("--version must be X.Y.Z, with each component between 0 and 65535")
    if not re.fullmatch(r"[A-Za-z0-9](?:[A-Za-z0-9_.-]{0,62}[A-Za-z0-9])?", args.channel) or ".." in args.channel:
        raise ValueError("Invalid update channel")
    if not 1 <= args.minimum_revision <= 2**63 - 1:
        raise ValueError("--minimum-revision must be a positive signed 64-bit integer")

    base_url = value(args.updates_base_url, "ROSE_NATIVE_UPDATES_BASE_URL")
    if not base_url:
        raise ValueError("Set --updates-base-url or ROSE_NATIVE_UPDATES_BASE_URL")
    validated_url(base_url, "https")
    manifest_url = f"{base_url.rstrip('/')}/{args.channel}/{args.platform}/manifest.json"

    if args.public_key is not None:
        public_key = read_key_file(args.public_key, 128).decode("ascii").strip()
    else:
        public_key = os.environ.get("ROSE_NATIVE_PUBLIC_KEY", "").strip()
    if not re.fullmatch(r"[0-9a-f]{64}", public_key):
        raise ValueError("Set --public-key or ROSE_NATIVE_PUBLIC_KEY to the 64 lowercase hex digits of the update public key")

    if args.asset_key is not None:
        asset_key = read_key_file(args.asset_key, 32)
    else:
        try:
            asset_key = base64.b64decode(os.environ.get("ROSE_NATIVE_ASSET_KEY_BASE64", "").strip(), validate=True)
        except (binascii.Error, ValueError):
            raise ValueError("ROSE_NATIVE_ASSET_KEY_BASE64 is not valid base64") from None
    if len(asset_key) != 32:
        raise ValueError("Set --asset-key or ROSE_NATIVE_ASSET_KEY_BASE64 to supply the 32-byte asset key")

    ws_url = value(args.game_ws_url, "ROSE_NATIVE_GAME_WS_URL")
    ws_origin = value(args.game_ws_origin, "ROSE_NATIVE_GAME_WS_ORIGIN")
    if bool(ws_url) != bool(ws_origin):
        raise ValueError("Supply both game WebSocket settings or neither")
    if ws_url:
        if "{port}" not in ws_url and "{wsPort}" not in ws_url:
            raise ValueError("Game WSS URL must contain {port} or {wsPort}")
        example = ws_url.replace("{port}", "29000").replace("{wsPort}", "29001").replace("{host}", "example.test")
        if "{" in example or "}" in example:
            raise ValueError("Unknown placeholder in game WSS URL")
        validated_url(example, "wss")
        if validated_url(ws_origin, "https").path not in ("", "/"):
            raise ValueError("Game WebSocket Origin must not contain a path")

    return Bootstrap(args.platform, args.version, args.channel, args.minimum_revision,
                     manifest_url, public_key, asset_key, ws_url or None, ws_origin.rstrip("/") or None)


def executable_platform(path):
    if not path.is_file():
        raise ValueError(f"Compiled launcher not found: {path}")
    with path.open("rb") as file:
        data = file.read(64)
        if len(data) >= 64 and data.startswith(b"MZ"):
            file.seek(int.from_bytes(data[60:64], "little"))
            header = file.read(24)
            if len(header) == 24 and header[:6] == b"PE\0\0\x64\x86":
                flags = int.from_bytes(header[22:24], "little")
                if flags & 0x0002 and not flags & 0x2000:
                    return "windows-x86_64"
        if len(data) >= 20 and data[:6] == b"\x7fELF\x02\x01" and data[18:20] == b"\x3e\x00":
            if int.from_bytes(data[16:18], "little") in (2, 3):
                return "linux-x86_64"
        if len(data) >= 16 and data[:4] == b"\xcf\xfa\xed\xfe" and data[12:16] == b"\x02\0\0\0":
            arch = int.from_bytes(data[4:8], "little")
            if arch == 0x0100000C:
                return "macos-aarch64"
            if arch == 0x01000007:
                return "macos-x86_64"
    raise ValueError(f"Launcher is not a supported native executable: {path}")


def write_payload(destination, launcher, bootstrap):
    platform = executable_platform(launcher)
    if bootstrap.platform != platform:
        raise ValueError(f"Launcher is for {platform}, expected {bootstrap.platform}")
    destination.mkdir()
    basename = "rose-launcher.exe" if platform.startswith("windows-") else "rose-launcher"
    binary = destination / basename
    shutil.copyfile(launcher, binary)
    binary.chmod(0o755)
    settings = [
        f"channel = {json.dumps(bootstrap.channel)}",
        f"manifest_url = {json.dumps(bootstrap.manifest_url)}",
        'public_key_file = "update-public.key"',
        'asset_key_file = "asset.key"',
        f"minimum_revision = {bootstrap.minimum_revision}",
    ]
    if bootstrap.game_ws_url is not None:
        settings.extend([
            'client_config_template = "game-default.toml"',
            f"game_ws_url = {json.dumps(bootstrap.game_ws_url)}",
            f"game_ws_origin = {json.dumps(bootstrap.game_ws_origin)}",
        ])
        (destination / "game-default.toml").write_text(
            f"[server]\nws_url = {json.dumps(bootstrap.game_ws_url)}\n"
            f"ws_origin = {json.dumps(bootstrap.game_ws_origin)}\n", encoding="utf-8"
        )
    (destination / "launcher.toml").write_text("\n".join(settings) + "\n", encoding="utf-8")
    (destination / "update-public.key").write_text(bootstrap.public_key + "\n", encoding="ascii")
    (destination / "asset.key").write_bytes(bootstrap.asset_key)
    shutil.copyfile(LICENSE, destination / "LICENSE")


def export_artifacts(artifacts, output):
    paths = [output / artifact.name for artifact in artifacts]
    for path in paths:
        if path.exists() or path.is_symlink():
            raise FileExistsError(f"Refusing to overwrite {path}")
    created = []
    try:
        for artifact, path in zip(artifacts, paths):
            with artifact.open("rb") as source, path.open("xb") as destination:
                created.append(path)
                shutil.copyfileobj(source, destination)
    except BaseException:
        for path in created:
            path.unlink(missing_ok=True)
        raise
    return paths


def main(argv=None):
    parser = cli()
    args = parser.parse_args(argv)
    try:
        bootstrap = load_bootstrap(args)
        if args.mac_sign_identity and not args.platform.startswith("macos-"):
            raise ValueError("--mac-sign-identity is only for macOS")
        output = args.output_dir.resolve()
        output.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix="rose-bootstrap-") as temporary:
            work = Path(temporary)
            payload = work / "bootstrap"
            staged = work / "artifacts"
            staged.mkdir()
            write_payload(payload, args.launcher, bootstrap)
            if args.platform == "windows-x86_64":
                artifacts = build_windows(payload, work, staged, bootstrap.version)
            elif args.platform == "linux-x86_64":
                artifacts = build_linux(payload, work, staged, bootstrap.version)
            else:
                artifacts = build_macos(payload, work, staged, bootstrap.version, args.platform, args.mac_sign_identity)
            for path in export_artifacts(artifacts, output):
                print(f"Created {path}")
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        parser.exit(1, f"Packaging failed: {error}\n")


if __name__ == "__main__":
    sys.exit(main())
