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
import os
from pathlib import Path
import shutil
import tempfile
import urllib.request

REVISION = "1b999f25dd798388efa517dd0ab7c8746b90b75c"
BASE_URL = f"https://huggingface.co/proofbird/gector-bert-en/resolve/{REVISION}"
CHECKSUMS = {
    "config.json": "4d9c202b274e63a583bdb0911f36e59efdbe3ac46ac3b6508eb174221f37b9e7",
    "tokenizer.json": "343989712a36cd8b253efeaf8baf6a08b9d2583f78e395e83832e8ee9f8d8ee1",
    "verb-form-vocab.txt": "5906804ec8a1acd8cbfc2918522bf429ce5edded8bbc46ffc2be861d280d3abf",
    "model.onnx": "4c495ec456d66705bd8720ea1d3cb61641b80841bcde648ca0661014cc64dbf5",
    "model.per-tensor.onnx": "5526337897d5a46a24843f72044354441f78a0f183fecbb9e9bbcd3b40e64bf5",
}


def verified(path, name):
    if not path.is_file():
        return False
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest() == CHECKSUMS[name]


def stage(destination, write):
    if verified(destination, destination.name):
        return
    with tempfile.TemporaryDirectory(dir=destination.parent) as temp:
        staging = Path(temp) / destination.name
        write(staging)
        if not verified(staging, destination.name):
            raise ValueError(f"SHA-256 mismatch for {destination.name}")
        staging.replace(destination)


def fetch(destination):
    with (
        urllib.request.urlopen(f"{BASE_URL}/{destination.name}?download=true", timeout=60) as source,
        destination.open("wb") as target,
    ):
        shutil.copyfileobj(source, target)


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


def main():
    # The official Linux wheel reads this before loading its native library.
    os.environ["ORT_DISABLE_TELEMETRY"] = "1"
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runtime", action="store_true", help="print the CPU runtime library path")
    args = parser.parse_args()
    if args.runtime:
        import onnxruntime

        capi = Path(onnxruntime.__file__).resolve().parent / "capi"
        library = capi / "libonnxruntime.so.1.32.0"
        if not library.is_file():
            raise SystemExit("The Linux ONNX Runtime CPU library is missing")
        print(library)
    else:
        print(prepare())


if __name__ == "__main__":
    main()
