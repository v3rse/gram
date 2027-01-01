"""Retain the tested image on an existing private draft. Never create a release."""

import hashlib
from http.client import HTTPSConnection
import json
import os
from pathlib import Path
import re
import subprocess
import sys

REPO = "v3rse/gram"


def source(env, head, remote):
    sha = env["GITHUB_SHA"]
    if env["GITHUB_REPOSITORY"] != REPO or not re.fullmatch("[0-9a-f]{40}", sha) or head != sha or remote != sha:
        raise SystemExit("The checkout or current ref does not match the canonical event commit.")
    ref = env["GITHUB_REF"]
    if env["GITHUB_EVENT_NAME"] == "workflow_dispatch":
        if ref != "refs/heads/main" or env["SOURCE_SHA"] != sha or not re.fullmatch("[1-9][0-9]*", env["DRAFT_ID"]):
            raise SystemExit("Select main and supply the reviewed main SHA and numeric draft ID.")
        version = env["VERSION"]
    elif env["GITHUB_EVENT_NAME"] == "push" and ref.startswith("refs/tags/v"):
        version = ref[len("refs/tags/v"):]
    else:
        raise SystemExit("Unexpected release trigger.")
    if not re.fullmatch(r"(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}", version):
        raise SystemExit("Expected a release version in X.Y.Z form.")
    return version


def request(token, path, file=None):
    # Fixed hosts, no redirects and no delete or replacement operation.
    host = "uploads.github.com" if file else "api.github.com"
    headers = {"Authorization": f"Bearer {token}", "User-Agent": "gram-macos-release"}
    url = f"/repos/{REPO}/{path}"
    conn = HTTPSConnection(host, timeout=300)
    try:
        if file:
            headers.update({"Content-Type": "application/octet-stream", "Content-Length": str(file.stat().st_size)})
            with file.open("rb") as stream:
                conn.request("POST", url, stream, headers)
        else:
            conn.request("GET", url, headers=headers)
        response = conn.getresponse()
        if response.status != (201 if file else 200):
            raise SystemExit(f"GitHub returned HTTP {response.status}. Inspect the draft before retrying.")
        return json.load(response)
    finally:
        conn.close()


def matches(item, version, development=False):
    tag = item["tag_name"]
    title = "macOS development" if development else "beta for Linux and macOS"
    return (
        item["draft"] is True and item["prerelease"] is True and item["published_at"] is None
        and item["target_commitish"] == "main"
        and item["name"] == f"Gram {version} {title}"
        and ((not development and tag == f"v{version}") or re.fullmatch(r"untagged-[a-zA-Z0-9_-]+", tag or ""))
    )


def draft_id(env, version, api):
    if env["GITHUB_EVENT_NAME"] == "workflow_dispatch":
        return int(env["DRAFT_ID"])
    ids = []
    page = 1
    while True:
        releases = api(f"releases?per_page=100&page={page}")
        ids.extend(item["id"] for item in releases if matches(item, version))
        if len(releases) < 100:
            break
        page += 1
    if len(ids) != 1 or type(ids[0]) is not int or ids[0] <= 0:
        raise SystemExit("Expected one matching unpublished beta draft.")
    return ids[0]


def digest(file):
    sha = hashlib.sha256()
    with file.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            sha.update(chunk)
    return sha.hexdigest()


def upload(env, version, directory, api):
    dmg = directory / f"gram-{version}-arm64.dmg"
    if dmg.is_symlink() or not dmg.is_file() or not dmg.stat().st_size:
        raise SystemExit("Missing or empty release image.")
    checksum = dmg.with_suffix(".dmg.sha256")
    proof = dmg.with_suffix(".dmg.provenance.json")
    sha256 = digest(dmg)
    development = env["GITHUB_EVENT_NAME"] == "workflow_dispatch"
    if not development and sha256 != env.get("GRAM_STAPLED_SHA256"):
        raise SystemExit("Missing or changed stapled disk image.")
    checksum.write_text(f"{sha256}  {dmg.name}\n")
    proof.write_text(json.dumps({
        "repository": REPO, "sha": env["GITHUB_SHA"], "ref": env["GITHUB_REF"],
        "run_id": env["GITHUB_RUN_ID"], "run_attempt": env["GITHUB_RUN_ATTEMPT"],
        "version": version, "filename": dmg.name, "sha256": sha256,
    }, indent=2) + "\n")

    release_id = draft_id(env, version, api)
    path = f"releases/{release_id}"
    # Check every remaining name before each POST. Only attach the DMG after both sidecars.
    pending = {checksum.name, proof.name, dmg.name}
    for file in (checksum, proof, dmg):
        item = api(path)
        if item["id"] != release_id or not matches(item, version, development):
            raise SystemExit("The selected release is not the expected unpublished draft.")
        if pending.intersection(asset["name"] for asset in item["assets"]):
            raise SystemExit("A macOS file already exists. Inspect the draft before retrying.")
        expected = sha256 if file == dmg else digest(file)
        asset = api(f"{path}/assets?name={file.name}", file)
        if (asset["name"] != file.name or asset["state"] != "uploaded"
                or asset["size"] != file.stat().st_size or asset["digest"] != f"sha256:{expected}"):
            raise SystemExit("GitHub did not confirm the expected file and checksum. Inspect the draft.")
        pending.remove(file.name)


def check_app(app):
    """Inspect the signed app, including the copy mounted from a release image."""
    repo = Path(__file__).resolve().parents[1]
    contents = app / "Contents"
    for name in ("LICENSE", "NOTICE"):
        if (contents / "Resources" / name).read_bytes() != (repo / name).read_bytes():
            raise SystemExit(f"Incorrect bundled {name}.")
    for path in contents.rglob("*"):
        if re.search(r"proofbird|onnxruntime|\.onnx$", path.name, re.I):
            raise SystemExit(f"Unexpected legacy asset: {path.name}")


def main():
    env = os.environ
    token = env.pop("GH_TOKEN", None)
    ref = env["GITHUB_REF"]
    subprocess.run(["git", "fetch", "--no-tags", "origin", ref], check=True)
    head, remote = subprocess.check_output(
        ["git", "rev-parse", "HEAD", "FETCH_HEAD^{commit}"], text=True
    ).splitlines()
    version = source(env, head, remote)
    if env["GITHUB_EVENT_NAME"] == "push":
        subprocess.run(["git", "fetch", "--no-tags", "origin", "refs/heads/main"], check=True)
        subprocess.run(["git", "merge-base", "--is-ancestor", head, "FETCH_HEAD"], check=True)
    if sys.argv[1:] == ["check"]:
        with open(env["GITHUB_ENV"], "a") as output:
            print(f"GRAM_EXPECTED_VERSION={version}", file=output)
    elif sys.argv[1:] == ["upload"] and token and version == env["GRAM_EXPECTED_VERSION"]:
        upload(env, version, Path(env["RUNNER_TEMP"]), lambda *args: request(token, *args))
    else:
        raise SystemExit("Missing upload credentials or unexpected release arguments.")


if __name__ == "__main__":
    if sys.argv[1:2] == ["check-app"]:
        check_app(Path(sys.argv[2]))
    else:
        main()
