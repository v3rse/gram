#!/usr/bin/env python3
# /// script
# requires-python = "==3.12.*"
# dependencies = [
#     "flatbuffers==25.12.19",
#     "ml-dtypes==0.7.0",
#     "numpy==2.5.5",
#     "onnx==1.21.0",
#     "onnxruntime==1.32.0",
#     "packaging==26.4",
#     "protobuf==7.36.2",
#     "typing-extensions==4.16.0",
# ]
# ///
"""Prepare Proofbird's pinned assets and print the model or runtime path."""

import argparse
import hashlib
from importlib.metadata import distribution
import os
from pathlib import Path
import platform
import shutil
import stat
import tempfile
import urllib.request

REVISION = "1b999f25dd798388efa517dd0ab7c8746b90b75c"
BASE_URL = f"https://huggingface.co/proofbird/gector-bert-en/resolve/{REVISION}"
CHECKSUMS = {
    "config.json": "4d9c202b274e63a583bdb0911f36e59efdbe3ac46ac3b6508eb174221f37b9e7",
    "tokenizer.json": "343989712a36cd8b253efeaf8baf6a08b9d2583f78e395e83832e8ee9f8d8ee1",
    "verb-form-vocab.txt": "5906804ec8a1acd8cbfc2918522bf429ce5edded8bbc46ffc2be861d280d3abf",
    "NOTICE": "b1db6f06881c41881f7defbde425122f6c4c29c1eaec33fea7c43bde4170e7a3",
    "model.onnx": "4c495ec456d66705bd8720ea1d3cb61641b80841bcde648ca0661014cc64dbf5",
    "model.per-tensor.onnx": "5526337897d5a46a24843f72044354441f78a0f183fecbb9e9bbcd3b40e64bf5",
}
RUNTIME_PINS = {
    "x86_64-unknown-linux-gnu": {
        "library": "libonnxruntime.so.1.32.0",
        "size": 34_824_680,
        "sha256": "6c1585d1bbf45b0712ea4a21b705c5fcb4ba04ff2e30f1fbf81a49faf658638f",
    },
    # Keep Microsoft's embedded ad-hoc signature and hash the dylib as shipped.
    "aarch64-apple-darwin": {
        "library": "libonnxruntime.1.32.0.dylib",
        "size": 35_272_344,
        "sha256": "fa585fabbea65b823b9a8f7e27d46aee3989d1be7e36b528203d3a1fd613aae7",
    },
}


def detect_target():
    system = platform.system()
    machine = platform.machine().lower()
    if system == "Linux" and machine == "x86_64":
        return "x86_64-unknown-linux-gnu"
    if system == "Darwin" and machine in ("arm64", "aarch64"):
        return "aarch64-apple-darwin"
    missing_runtime_pin(f"{system} {machine}")


def missing_runtime_pin(platform_name):
    supported = ", ".join(sorted(RUNTIME_PINS))
    raise SystemExit(
        f"The ONNX Runtime asset manifest has no entry for {platform_name}. "
        f"Supported targets: {supported}."
    )


def resolve_runtime_pin(target):
    if target not in RUNTIME_PINS:
        missing_runtime_pin(target)
    return RUNTIME_PINS[target]


def file_sha256(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def verify_file(path, sha256, *, size=None):
    metadata = path.lstat()
    if not stat.S_ISREG(metadata.st_mode):
        raise ValueError(f"Expected a regular file: {path}")
    if size is not None and metadata.st_size != size:
        raise ValueError(f"Size mismatch for {path}: expected {size}, got {metadata.st_size}")
    actual = file_sha256(path)
    if actual != sha256:
        raise ValueError(f"SHA-256 mismatch for {path}: expected {sha256}, got {actual}")


def verify_proofbird(path):
    verify_file(path, CHECKSUMS[path.name])


def stage(destination, write, verify=verify_proofbird):
    try:
        verify(destination)
    except (FileNotFoundError, ValueError):
        pass
    else:
        return
    with tempfile.TemporaryDirectory(dir=destination.parent) as temp:
        staging = Path(temp) / destination.name
        write(staging)
        verify(staging)
        staging.replace(destination)


def fetch(destination):
    with (
        urllib.request.urlopen(f"{BASE_URL}/{destination.name}?download=true", timeout=60) as source,
        destination.open("wb") as target,
    ):
        shutil.copyfileobj(source, target)


def runtime_path(target):
    pin = resolve_runtime_pin(target)
    package = distribution("onnxruntime").locate_file("onnxruntime")
    library = package / "capi" / pin["library"]
    try:
        verify_file(library, pin["sha256"], size=pin["size"])
    except (OSError, ValueError) as error:
        raise SystemExit(f"Cannot use the ONNX Runtime CPU library for {target}. {error}") from None
    return library


def prepare():
    from onnxruntime.quantization import QuantType, quantize_dynamic

    cache = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache")
    cache = (cache / "gram" / "proofbird" / REVISION).resolve()
    if cache.is_relative_to(Path(__file__).resolve().parents[1]):
        raise ValueError("Proofbird assets require a cache outside the repository")
    cache.mkdir(parents=True, exist_ok=True)
    for name in ("config.json", "tokenizer.json", "verb-form-vocab.txt"):
        stage(cache / name, fetch)

    def convert(destination):
        fp32 = cache / "model.onnx"
        stage(fp32, fetch)
        quantize_dynamic(fp32, destination, weight_type=QuantType.QInt8, per_channel=False)

    stage(cache / "model.per-tensor.onnx", convert)
    return cache


def stage_macos_bundle(contents):
    target = detect_target()
    if target != "aarch64-apple-darwin":
        raise SystemExit("Staging macOS Correction assets requires Apple Silicon macOS")
    pin = resolve_runtime_pin(target)
    library = runtime_path(target)
    prepared = prepare()
    resources = contents / "Resources"
    model = resources / "proofbird"
    frameworks = contents / "Frameworks"
    for folder in (contents, resources, model, frameworks):
        if folder.is_symlink():
            raise SystemExit(f"Cannot stage Correction assets in a symlinked directory: {folder}")
        folder.mkdir(parents=folder == contents, exist_ok=True)

    stage(model / "NOTICE", fetch)
    for name in ("config.json", "tokenizer.json", "verb-form-vocab.txt", "model.per-tensor.onnx"):
        stage(model / name, lambda staging: shutil.copyfile(prepared / name, staging))

    staged_library = frameworks / library.name
    stage(
        staged_library,
        lambda staging: shutil.copyfile(library, staging),
        lambda path: verify_file(path, pin["sha256"], size=pin["size"]),
    )
    for name in ("LICENSE", "ThirdPartyNotices.txt"):
        shutil.copyfile(library.parent.parent / name, resources / f"ONNXRuntime-{name}")
    print(staged_library)


def main():
    # The official wheel reads this before loading its native library.
    os.environ["ORT_DISABLE_TELEMETRY"] = "1"
    parser = argparse.ArgumentParser(description=__doc__)
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--runtime", action="store_true", help="print the CPU runtime library path")
    action.add_argument(
        "--stage-macos-bundle",
        type=Path,
        metavar="CONTENTS",
        help="stage verified Correction assets inside a macOS app and print the dylib path",
    )
    parser.add_argument(
        "--target",
        help="target triple for --runtime (defaults to host platform)",
    )
    args = parser.parse_args()
    if args.runtime:
        print(runtime_path(args.target or detect_target()))
    elif args.stage_macos_bundle is not None:
        stage_macos_bundle(args.stage_macos_bundle)
    else:
        print(prepare())


if __name__ == "__main__":
    main()
