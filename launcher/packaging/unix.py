"""Build native Unix installers from a prevalidated launcher payload."""

from pathlib import Path
import plistlib
import re
import shlex
import shutil
import subprocess
import tarfile
import tempfile


_PACKAGE_ID = "rose-portal-native"
_BUNDLE_ID = "net.jibestudio.roseportal.native"
_APP_NAME = "Rose Portal Native"
_LAUNCHER = "rose-launcher"
_RESOURCES = ("launcher.toml", "update-public.key", "asset.key", "LICENSE")
_OPTIONAL_RESOURCE = "game-default.toml"


def _artifact_stem(version: str, platform: str) -> str:
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._+~-]*", version):
        raise ValueError(f"invalid package version: {version!r}")
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]*", platform):
        raise ValueError(f"invalid package platform: {platform!r}")
    return f"RosePortalNative-{version}-{platform}"


def _directories(root: Path, relative: str) -> Path:
    for component in Path(relative).parts:
        root /= component
        root.mkdir(exist_ok=True)
        root.chmod(0o755)
    return root


def _write_text(path: Path, contents: str, mode: int = 0o644) -> None:
    path.write_text(contents, encoding="utf-8", newline="\n")
    path.chmod(mode)


def _stage_payload(payload: Path, executable_dir: Path, resources_dir: Path) -> None:
    launcher = executable_dir / _LAUNCHER
    shutil.copyfile(payload / _LAUNCHER, launcher)
    launcher.chmod(0o755)
    names = _RESOURCES
    if (payload / _OPTIONAL_RESOURCE).is_file():
        names += (_OPTIONAL_RESOURCE,)
    for name in names:
        destination = resources_dir / name
        shutil.copyfile(payload / name, destination)
        destination.chmod(0o644)


def _run(command: list[str]) -> None:
    try:
        subprocess.run(
            command,
            check=True,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            errors="replace",
        )
    except FileNotFoundError as error:
        raise RuntimeError(f"required packaging tool not found on PATH: {command[0]}") from error
    except subprocess.CalledProcessError as error:
        message = f"{shlex.join(command)} failed (exit {error.returncode})"
        output = (error.stdout or "").strip()
        raise RuntimeError(f"{message}:\n{output}" if output else message) from error
    except OSError as error:
        raise RuntimeError(f"could not run {shlex.join(command)}: {error}") from error


def _publish(artifacts: Path, *products: Path) -> list[Path]:
    destinations = []
    for product in products:
        destination = artifacts / product.name
        shutil.move(product, destination)
        destinations.append(destination)
    return destinations


def _tar_root_owner(member: tarfile.TarInfo) -> tarfile.TarInfo:
    member.uid = member.gid = 0
    member.uname = member.gname = "root"
    return member


def build_linux(payload: Path, work: Path, artifacts: Path, version: str) -> list[Path]:
    """Build an amd64 Debian package and portable tarball; requires dpkg-deb."""
    stem = _artifact_stem(version, "linux-x86_64")
    with tempfile.TemporaryDirectory(prefix="rose-native-linux-", dir=work.resolve()) as tmp:
        scratch = Path(tmp)
        root = _directories(scratch, "deb")
        install = _directories(root, f"usr/lib/{_PACKAGE_ID}")
        control = _directories(root, "DEBIAN") / "control"
        wrapper = _directories(root, "usr/bin") / _PACKAGE_ID
        desktop_entry = _directories(root, "usr/share/applications") / f"{_BUNDLE_ID}.desktop"

        _stage_payload(payload, install, install)
        _write_text(
            control,
            f"Package: {_PACKAGE_ID}\n"
            f"Version: {version}\n"
            "Architecture: amd64\n"
            "Section: games\n"
            "Priority: optional\n"
            "Maintainer: JibeStudio\n"
            "Recommends: ca-certificates, libasound2t64 | libasound2, libudev1, libfreetype6, "
            "libgl1, libegl1, libwayland-client0, libwayland-egl1, "
            "libx11-6, libxcursor1, libxrandr2, libxi6, libxkbcommon0, libxkbcommon-x11-0\n"
            "Description: Rose Portal Native launcher\n"
            " Verifies, updates, and launches the native Rose Portal client.\n",
        )
        _write_text(
            wrapper,
            f'#!/bin/sh\nexec /usr/lib/{_PACKAGE_ID}/{_LAUNCHER} "$@"\n',
            0o755,
        )
        _write_text(
            desktop_entry,
            "[Desktop Entry]\n"
            "Type=Application\n"
            f"Name={_APP_NAME}\n"
            f"Exec=/usr/bin/{_PACKAGE_ID}\n"
            "Terminal=false\n"
            "Categories=Game;\n",
        )

        deb = scratch / f"{stem}.deb"
        _run(["dpkg-deb", "--root-owner-group", "--build", str(root), str(deb)])
        tarball = scratch / f"{stem}.tar.gz"
        with tarfile.open(tarball, "w:gz") as archive:
            archive.add(install, arcname=stem, filter=_tar_root_owner)
        return _publish(artifacts, deb, tarball)


def build_macos(
    payload: Path,
    work: Path,
    artifacts: Path,
    version: str,
    platform: str,
    sign_identity: str | None,
) -> list[Path]:
    """Build a signed app in a verified DMG; requires codesign and hdiutil."""
    stem = _artifact_stem(version, platform)
    with tempfile.TemporaryDirectory(prefix="rose-native-macos-", dir=work.resolve()) as tmp:
        scratch = Path(tmp)
        image = _directories(scratch, "image")
        app = image / f"{_APP_NAME}.app"
        contents = _directories(image, f"{app.name}/Contents")
        executables = _directories(contents, "MacOS")
        resources = _directories(contents, "Resources")
        _stage_payload(payload, executables, resources)

        info = contents / "Info.plist"
        with info.open("wb") as file:
            plistlib.dump(
                {
                    "CFBundleName": _APP_NAME,
                    "CFBundleIdentifier": _BUNDLE_ID,
                    "CFBundleExecutable": _LAUNCHER,
                    "CFBundlePackageType": "APPL",
                    "CFBundleShortVersionString": version,
                    "CFBundleVersion": version,
                },
                file,
            )
        info.chmod(0o644)
        (image / "Applications").symlink_to("/Applications", target_is_directory=True)

        identity = "-" if sign_identity is None else sign_identity
        sign = ["codesign", "--force", "--sign", identity]
        if identity == "-":
            sign.append("--timestamp=none")
            _write_text(
                image / "Read Me.txt",
                "This Rose Portal Native launcher is ad-hoc signed and has not been notarized by Apple.\n"
                "macOS may warn or block the first launch. Only install it from a download source you trust.\n"
                "The launcher verifies the signature of game updates separately.\n",
            )
        else:
            sign.extend(["--options", "runtime", "--timestamp"])
        _run([*sign, str(app)])
        _run(["codesign", "--verify", "--strict", str(app)])

        dmg = scratch / f"{stem}.dmg"
        _run(["hdiutil", "create", "-volname", _APP_NAME, "-srcfolder", str(image),
              "-format", "UDZO", str(dmg)])
        _run(["hdiutil", "verify", str(dmg)])
        return _publish(artifacts, dmg)
