"""Build the per-user Windows bootstrap for the native Rose Portal launcher."""

import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


_REQUIRED_PAYLOAD = (
    "rose-launcher.exe",
    "launcher.toml",
    "update-public.key",
    "asset.key",
    "LICENSE",
)
_GAME_DEFAULT = "game-default.toml"


def _find_makensis() -> Path:
    found = shutil.which("makensis")
    if found:
        return Path(found).absolute()

    if sys.platform == "win32":
        for variable in ("ProgramFiles", "ProgramFiles(x86)"):
            if root := os.environ.get(variable):
                candidate = Path(root) / "NSIS" / "makensis.exe"
                if candidate.is_file():
                    return candidate.absolute()

    raise RuntimeError(
        "makensis was not found. Make NSIS 3 available on PATH or in its "
        "default Windows Program Files location (NSIS\\makensis.exe)."
    )


def build_windows(payload: Path, work: Path, artifacts: Path, version: str) -> list[Path]:
    """Compile a prevalidated bootstrap payload and return its installer path.

    `work` and `artifacts` must exist; `version` is a validated numeric X.Y.Z.
    """
    makensis = _find_makensis()
    option = "/" if sys.platform == "win32" else "-"
    command = [str(makensis), f"{option}V2", f"{option}DBOOTSTRAP_VERSION={version}"]
    files = _REQUIRED_PAYLOAD
    if (payload / _GAME_DEFAULT).is_file():
        files += (_GAME_DEFAULT,)
        command.append(f"{option}DWITH_GAME_DEFAULT")
    command.append("installer.nsi")

    destination = artifacts / f"RosePortalNative-{version}-windows-x86_64-setup.exe"
    with tempfile.TemporaryDirectory(prefix="nsis-", dir=work) as directory:
        stage = Path(directory)
        # NSIS sees only fixed relative script and input filenames, never source paths.
        shutil.copyfile(Path(__file__).with_name("installer.nsi"), stage / "installer.nsi")
        for name in files:
            shutil.copyfile(payload / name, stage / name)

        try:
            subprocess.run(
                command,
                cwd=stage,
                check=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                errors="replace",
            )
        except subprocess.CalledProcessError as error:
            details = (error.stdout or "").strip()
            message = f"makensis failed with exit code {error.returncode}"
            raise RuntimeError(f"{message}:\n{details}" if details else message) from error
        except OSError as error:
            raise RuntimeError(f"Could not run makensis at {makensis}: {error}") from error

        setup = stage / "setup.exe"
        if not setup.is_file() or setup.stat().st_size == 0:
            raise RuntimeError("makensis reported success but did not produce a nonempty setup.exe")
        shutil.copyfile(setup, destination)
    return [destination]
