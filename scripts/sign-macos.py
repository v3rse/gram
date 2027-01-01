"""Private Developer ID operations for approved macOS release tags only."""

import base64
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import shlex
import subprocess
import sys
import tempfile

OPENSSL = "/opt/homebrew/opt/openssl@3/bin/openssl"
BUNDLE = "io.github.v3rse.gram"
# Apple's Developer ID CA and Developer ID Application extensions (TN3127).
DEVELOPER_ID = (
    "anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists "
    "and certificate leaf[field.1.2.840.113635.100.6.1.13] exists"
)


def run(*args, **kwargs):
    # Both streams and exceptions can include credentials or certificate names.
    result = subprocess.run(args, capture_output=True, **kwargs)
    if result.returncode:
        raise SystemExit(f"{Path(args[0]).name} {args[1]} failed.")
    return result


def take(name):
    value = os.environ.pop(name, "")
    if not value.strip():
        raise SystemExit(f"Missing {name}.")
    return value


def repackage(archive, password, path, temporary_password):
    # macOS security import can reject PBES2. Keep the whole chain, including G2.
    # Export reopens the input for certificates. Keep the temporary PEM key encrypted.
    pem = path.with_suffix(".pem")
    run(OPENSSL, "pkcs12", "-passin", "env:SOURCE", "-passout", "env:TEMPORARY", "-out", pem,
        input=base64.b64decode("".join(archive.split()), validate=True),
        env={"SOURCE": password, "TEMPORARY": temporary_password})
    run(OPENSSL, "pkcs12", "-export", "-passin", "env:TEMPORARY", "-passout", "env:TEMPORARY",
        "-keypbe", "PBE-SHA1-3DES", "-certpbe", "PBE-SHA1-3DES", "-macalg", "sha1",
        "-in", pem, "-out", path, env={"TEMPORARY": temporary_password})
    pem.unlink()


def verify(path, team=None):
    app = path.suffix == ".app"
    identifier = BUNDLE if app else BUNDLE + ".dmg"
    requirement = f'{DEVELOPER_ID} and identifier "{identifier}"'
    if team:
        requirement += f' and certificate leaf[subject.OU] = "{team}"'
    run("codesign", "--verify", "--deep", "--strict", "-R=" + requirement, path)
    details = run("codesign", "--display", "--verbose=4", path).stderr
    if not re.search(rb"^Timestamp=.+$", details, re.M):
        raise SystemExit("Missing secure timestamp.")
    if app and not re.search(rb"flags=0x[0-9a-f]+\([^)]*\bruntime\b", details):
        raise SystemExit("Missing hardened runtime.")


def sign(stage, dmg, team):
    archive = take("MACOS_CERTIFICATE_P12_BASE64")
    password = take("MACOS_CERTIFICATE_PASSWORD")
    app = stage / "gram.app"
    (stage / "Applications").symlink_to("/Applications")
    with tempfile.TemporaryDirectory(dir=dmg.parent) as private:
        keychain = Path(private) / "signing.keychain-db"
        p12 = Path(private) / "import.p12"
        key = secrets.token_hex(32)
        repackage(archive, password, p12, key)
        search = ("security", "list-keychains", "-d", "user")
        previous = shlex.split(run(*search).stdout.decode())
        run("security", "create-keychain", "-p", key, keychain)
        try:
            # Make the imported intermediate available for chain building.
            run(*search, "-s", keychain)
            run("security", "unlock-keychain", "-p", key, keychain)
            run("security", "import", p12, "-k", keychain, "-P", key, "-x", "-T", "/usr/bin/codesign")
            p12.unlink()
            run("security", "set-key-partition-list", "-S", "apple-tool:,apple:,codesign:", "-s", "-k", key, keychain)
            found = run("security", "find-identity", "-v", "-p", "codesigning", keychain).stdout
            identities = re.findall(rb'\) ([0-9A-Fa-f]{40}) "Developer ID Application:', found)
            if len(identities) != 1:
                raise SystemExit("Expected one valid Developer ID Application identity.")
            options = ("--keychain", keychain, "--sign", identities[0].decode(), "--timestamp")
            run("codesign", "--force", *options, "--options", "runtime", app)
            verify(app, team)
            run("scripts/hdiutil-retry.sh", "create", "-volname", "gram", "-srcfolder", stage,
                "-format", "UDZO", dmg)
            run("codesign", "--identifier", BUNDLE + ".dmg", *options, dmg)
            verify(dmg, team)
        finally:
            try:
                run(*search, "-s", *previous)
            finally:
                run("security", "delete-keychain", keychain)


def notarize(dmg, team):
    account = take("APPLE_ID")
    password = take("APPLE_APP_SPECIFIC_PASSWORD")
    verify(dmg, team)
    result = run("xcrun", "notarytool", "submit", dmg, "--apple-id", account, "--team-id", team,
                 "--password", password, "--wait", "--output-format", "json")
    if json.loads(result.stdout).get("status") != "Accepted":
        raise SystemExit("Apple did not accept the disk image.")
    run("xcrun", "stapler", "staple", dmg)
    run("xcrun", "stapler", "validate", dmg)
    verify(dmg, team)
    run("spctl", "--assess", "--type", "open", "--context", "context:primary-signature", dmg)
    with dmg.open("rb") as stream, open(os.environ["GITHUB_OUTPUT"], "a") as output:
        digest = hashlib.sha256()
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
        print("sha256=" + digest.hexdigest(), file=output)


def main(args):
    version = os.environ["GRAM_EXPECTED_VERSION"]
    if (os.environ["GITHUB_REPOSITORY"] != "v3rse/gram" or os.environ["GITHUB_EVENT_NAME"] != "push"
            or os.environ["GITHUB_REF"] != "refs/tags/v" + version
            or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version)):
        raise SystemExit("Expected a checked release tag.")
    if len(args) == 2 and args[0] == "verify-app":
        app = Path(args[1])
        verify(app)
        run("spctl", "--assess", "--type", "execute", app)
        return
    team = take("APPLE_TEAM_ID")
    if not re.fullmatch("[A-Z0-9]{10}", team):
        raise SystemExit("Invalid team identifier.")
    directory = Path(os.environ["RUNNER_TEMP"])
    dmg = directory / f"gram-{version}-arm64.dmg"
    if args == ["sign"]:
        sign(directory / "gram-stage", dmg, team)
    elif args == ["notarize"]:
        notarize(dmg, team)
    else:
        raise SystemExit("Unexpected signing operation.")


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except Exception:
        raise SystemExit("Mac release operation failed. Private diagnostics suppressed.") from None
