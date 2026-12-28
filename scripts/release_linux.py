"""Attach the verified Linux release to an existing beta draft, without replacing files."""

import base64
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile

TARGET = "x86_64-unknown-linux-gnu"
RELEASES = "/repos/v3rse/gram/releases"


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def api(path, upload=None):
    host = "api.github.com" if upload is None else "uploads.github.com"
    headers = {
        "Authorization": "Bearer " + os.environ["GH_TOKEN"],
        "User-Agent": "gram-linux-release",
        "Accept": "application/vnd.github+json",
    }
    conn = http.client.HTTPSConnection(host, timeout=600)
    try:
        if upload is None:
            conn.request("GET", RELEASES + path, headers=headers)
        else:
            headers["Content-Type"] = "application/octet-stream"
            headers["Content-Length"] = str(upload.stat().st_size)
            with upload.open("rb") as stream:
                conn.request("POST", RELEASES + path, stream, headers)
        response = conn.getresponse()
        require(response.status == (200 if upload is None else 201),
                f"GitHub release request failed (HTTP {response.status})")
        return json.load(response)
    finally:
        conn.close()


def pages(path):
    page = 1
    while True:
        items = api(f"{path}?per_page=100&page={page}")
        require(isinstance(items, list), "Invalid GitHub list")
        yield from items
        if len(items) < 100:
            return
        page += 1


def draft(version):
    title = f"Gram {version} beta for Linux and macOS"
    tag = "v" + version
    matches = [r for r in pages("") if r["name"] == title or r["tag_name"] == tag]
    require(len(matches) == 1, "Expected exactly one matching beta draft")
    release = matches[0]
    actual = release["tag_name"]
    require(release["name"] == title and release["target_commitish"] == "main"
            and release["draft"] is True and release["prerelease"] is True
            and release["published_at"] is None
            and (actual == tag or re.fullmatch(r"untagged-[\w-]+", actual)),
            "Refusing a published or mismatched release")
    return {"id": release["id"], "tag": actual}


def check_asset(asset, name, digest, size):
    require(asset["name"] == name and asset["state"] == "uploaded"
            and asset["size"] == size and asset["digest"] == "sha256:" + digest,
            f"Incomplete or conflicting asset: {name}")


def attach(version, pin, files, required=None):
    # Compare against local hashes, never against a checksum from the draft.
    expected = dict(required or {})
    present = set(expected)
    for path in files:
        with path.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        expected[path.name] = (digest, path.stat().st_size)

    def recheck():
        assets = {a["name"]: a for a in pages(f"/{pin['id']}/assets")}
        require(draft(version) == pin, "The beta draft changed")
        require(present <= assets.keys(), "A Linux asset disappeared")
        for name in assets.keys() & expected.keys():
            check_asset(assets[name], name, *expected[name])
            present.add(name)

    recheck()
    for path in files:
        if path.name not in present:
            result = api(f"/{pin['id']}/assets?name={path.name}", path)
            check_asset(result, path.name, *expected[path.name])
            present.add(path.name)
            recheck()
    return expected


def manifest(version, digest):
    require(re.fullmatch(r"[0-9a-f]{64}", digest), "Invalid bundle digest")
    return f"gram-release-v2\n{version}\n{TARGET}\n{digest}\n".encode()


def sidecars(directory, version, name, digest, signature):
    message = directory / (name + ".manifest")
    message.write_bytes(manifest(version, digest))
    sig = directory / (name + ".manifest.sig")
    sig.write_bytes(base64.b64decode(signature, validate=True))
    require(sig.stat().st_size == 64, "Invalid signature size")
    key = "data/update-public-key"
    subprocess.run(["openssl", "pkeyutl", "-verify", "-pubin", "-inkey", key,
                    "-rawin", "-in", message, "-sigfile", sig], check=True)
    public = subprocess.check_output(["openssl", "pkey", "-pubin", "-in", key]).strip()
    installer = directory / "install.sh"
    source = Path("scripts/install.sh").read_bytes()
    for field, value in [(b"EMBEDDED_RELEASE_VERSION", version.encode()),
                         (b"EMBEDDED_UPDATE_PUBLIC_KEY", public)]:
        marker = field + b"=''"
        require(source.count(marker) == 1, "Unexpected installer template")
        source = source.replace(marker, field + b"='" + value + b"'")
    installer.write_bytes(source)

    checksum = directory / (name + ".sha256")
    line = f"{digest}  {name}\n"
    checksum.write_text(line)
    sums = directory / "SHA256SUMS"
    sums.write_text(line + "".join(
        f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.name}\n"
        for p in (message, sig, installer)))
    return [checksum, message, sig, installer, sums]


def output(name, value):
    with open(os.environ["GITHUB_OUTPUT"], "a") as stream:
        print(f"{name}={json.dumps(value, separators=(',', ':'))}", file=stream)


def check_archive(archive):
    """Check the packaged tree inside the build environment before signing."""
    prefix = archive.name.removesuffix(".tar.gz") + "/"
    files = set()
    with tarfile.open(archive, "r:gz") as bundle:
        for member in bundle:
            require(not re.search(r"proofbird|onnxruntime|\.onnx$", member.name, re.I),
                    f"Unexpected legacy asset: {member.name}")
            if member.isfile():
                files.add(member.name)
    for path in ("gram", "VERSION", "TARGET", "lib/libgramaddon.so", "share/SHA256SUMS",
                 "share/gram.desktop", "share/gram.service", "share/gram-addon.conf.in",
                 "share/LICENSE", "share/NOTICE", "share/THIRD_PARTY_LICENSES.txt"):
        require(prefix + path in files, f"Missing release file: {path}")


def main(command):
    tag = os.environ["GITHUB_REF_NAME"]
    require(re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+", tag) and len(tag) <= 65,
            "Expected a numeric vMAJOR.MINOR.PATCH tag")
    version = tag[1:]
    name = f"gram-{version}-{TARGET}.tar.gz"
    if command == "select":
        output("draft", draft(version))
    elif command == "stage":
        pin = json.loads(os.environ["DRAFT"])
        archive = Path(os.environ["RUNNER_TEMP"]) / name
        assets = attach(version, pin, [archive])
        output("bundle", assets[name])
    elif command == "manifest":
        digest, _ = json.loads(os.environ["BUNDLE"])
        Path("release.manifest").write_bytes(manifest(version, digest))
    elif command == "finish":
        pin = json.loads(os.environ["DRAFT"])
        digest, size = json.loads(os.environ["BUNDLE"])
        with tempfile.TemporaryDirectory() as tmp:
            files = sidecars(Path(tmp), version, name, digest, os.environ["SIGNATURE"])
            attach(version, pin, files, {name: (digest, size)})
    else:
        raise SystemExit("Expected select, stage, manifest or finish")


if __name__ == "__main__":
    if sys.argv[1:2] == ["check-archive"]:
        check_archive(Path(sys.argv[2]))
    else:
        main(sys.argv[1])
