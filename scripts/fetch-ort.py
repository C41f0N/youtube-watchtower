#!/usr/bin/env python3
"""Fetch the pinned ONNX Runtime CPU shared library for this build host.

The desktop app loads ONNX Runtime dynamically (`ort` feature `load-dynamic`,
API level 31) and discovers the library next to the executable or in Tauri's
resource directory. This script downloads the official Microsoft CPU release
package for the current OS/architecture, verifies its SHA-256, and copies the
shared library into `src-tauri/resources/ort/` for Tauri to bundle.

Usage:
    python3 scripts/fetch-ort.py            # fetch if missing (idempotent)
    python3 scripts/fetch-ort.py --force    # replace an existing library
"""
from __future__ import annotations

import argparse
import hashlib
import platform
import shutil
import sys
import tarfile
import tempfile
import urllib.request
import zipfile
from pathlib import Path

ORT_VERSION = "1.31.0"
# Pinned official Microsoft release assets + their GitHub-published SHA-256
# digests. Version 1.31.0 matches the `ort` api-31 feature and produces
# embedding parity with the Python ONNX Runtime path used by existing DBs.
ASSETS = {
    ("linux", "x86_64"): (
        "onnxruntime-linux-x64-1.31.0.tgz",
        "cc5c72baf5ae5c8238a6841f0897227be2d02826b9cf98eaf02fdefaeeb03a57",
        "libonnxruntime.so",
    ),
    ("linux", "aarch64"): (
        "onnxruntime-linux-aarch64-1.31.0.tgz",
        "c5b8b3cca31f3d643a3b313b8f42e2d0f16a4fcefd02cda343d97bd5306afaab",
        "libonnxruntime.so",
    ),
    ("darwin", "arm64"): (
        "onnxruntime-osx-arm64-1.31.0.tgz",
        "1031b36dd3bdaa8d976a6130d9cf2a05e9be320b93ae804f8427b91dc3432afc",
        "libonnxruntime.dylib",
    ),
    ("windows", "amd64"): (
        "onnxruntime-win-x64-1.31.0.zip",
        "3958d8a44984160692c1b4ffd0de3cb48f8c39f9d34bb31e433db06e30b82195",
        "onnxruntime.dll",
    ),
    ("windows", "arm64"): (
        "onnxruntime-win-arm64-1.31.0.zip",
        "ef6206fa8d6975878d93a97035d280240ce5764c126a7430e5427e18923316d5",
        "onnxruntime.dll",
    ),
}

ROOT = Path(__file__).resolve().parent.parent
OUT_DIR = ROOT / "src-tauri" / "resources" / "ort"
RELEASE_URL = "https://github.com/microsoft/onnxruntime/releases/download/v{ORT_VERSION}/{name}"


def host_key() -> tuple[str, str]:
    system = platform.system().lower()
    machine = platform.machine().lower()
    if system == "linux":
        if machine in ("x86_64", "amd64"):
            return ("linux", "x86_64")
        if machine in ("aarch64", "arm64"):
            return ("linux", "aarch64")
    elif system == "darwin":
        if machine in ("arm64", "aarch64"):
            return ("darwin", "arm64")
        if machine in ("x86_64", "amd64"):
            raise SystemExit(
                "ONNX Runtime 1.31 no longer publishes an Intel macOS build. "
                "Use an Apple Silicon Mac/runner, or provide a compatible "
                "libonnxruntime.dylib via WATCHTOWER_ORT_LIB."
            )
    elif system == "windows":
        if machine in ("amd64", "x86_64"):
            return ("windows", "amd64")
        if machine in ("arm64", "aarch64"):
            return ("windows", "arm64")
    raise SystemExit(f"unsupported host for ONNX Runtime CPU bundle: {system}/{machine}")


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def download(url: str, destination: Path) -> None:
    print(f"downloading {url}")
    request = urllib.request.Request(url, headers={"User-Agent": "watchtower-fetch-ort"})
    with urllib.request.urlopen(request, timeout=120) as response, destination.open("wb") as out:
        shutil.copyfileobj(response, out, length=1 << 20)


def extract_library(archive: Path, library_name: str, destination: Path) -> None:
    if archive.name.endswith(".zip"):
        with zipfile.ZipFile(archive) as zf:
            members = [
                info
                for info in zf.infolist()
                if not info.is_dir()
                and info.filename.replace("\\", "/").rsplit("/", 1)[-1] == library_name
            ]
            if not members:
                raise RuntimeError(f"{library_name} not found in {archive.name}")
            member = max(members, key=lambda info: info.file_size)
            with zf.open(member) as src, destination.open("wb") as dst:
                shutil.copyfileobj(src, dst, length=1 << 20)
        return
    with tarfile.open(archive, "r:gz") as tf:
        members = []
        for info in tf.getmembers():
            base = info.name.rsplit("/", 1)[-1]
            if not info.isfile():
                continue
            if base == library_name:
                members.append(info)
            elif library_name == "libonnxruntime.so" and base.startswith("libonnxruntime.so.1"):
                members.append(info)
            elif library_name == "libonnxruntime.dylib" and base.startswith("libonnxruntime.") and base.endswith(".dylib"):
                members.append(info)
        if not members:
            raise RuntimeError(f"{library_name} not found in {archive.name}")
        member = max(members, key=lambda info: info.size)
        src = tf.extractfile(member)
        if src is None:
            raise RuntimeError(f"could not extract {member.name}")
        with src, destination.open("wb") as dst:
            shutil.copyfileobj(src, dst, length=1 << 20)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--force", action="store_true", help="replace an existing library")
    args = parser.parse_args()

    key = host_key()
    filename, expected_archive_sha, library_name = ASSETS[key]
    target = OUT_DIR / library_name
    if target.is_file() and target.stat().st_size > 1_000_000 and not args.force:
        print(f"{target} already present ({target.stat().st_size} bytes); use --force to replace")
        return 0

    OUT_DIR.mkdir(parents=True, exist_ok=True)
    archive_url = RELEASE_URL.format(ORT_VERSION=ORT_VERSION, name=filename)
    with tempfile.TemporaryDirectory(prefix="watchtower-ort-") as temp_dir:
        archive = Path(temp_dir) / filename
        download(archive_url, archive)
        actual = sha256_file(archive)
        if actual != expected_archive_sha:
            raise SystemExit(
                f"SHA-256 mismatch for {filename}: expected {expected_archive_sha}, got {actual}"
            )
        staging = OUT_DIR / f".{library_name}.tmp-{__import__('os').getpid()}"
        extract_library(archive, library_name, staging)
        staging.replace(target)

    print(f"installed {target} ({target.stat().st_size} bytes, sha256 {sha256_file(target)})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
