# Updates

gram looks for a newer build once a day. It never installs one on its own. Settings → Help & Troubleshooting has the check (on unless `update_check` is false) and, when a build has passed the signature check, an Install button.

## What a release contains

The tester uses the [Local-only build](development.md#tester-builds).
Both bundle scripts check `gram build-info` and scan the executable for external service URLs, client names and key variables.
Only test fixtures use `--fixture` to skip this check. Fixture mode rejects signing.
The Linux tarball contains `VERSION`, `TARGET`, `gram`, `lib/libgramaddon.so` and `share/`.
Inside the archive, `share/SHA256SUMS` covers the executable and add-on. The installer never provisions a model.
Setup offers the [separate Local AI download](correction-assets.md#release-inputs).

A release on GitHub has these files for each supported target (Linux x86-64 ships `x86_64-unknown-linux-gnu`):

- `gram-<version>-<target>.tar.gz`, the bundle
- the same name with `.sha256`, the SHA-256 of the bundle (for the unsigned first install)
- the same name with `.manifest`, the signed manifest
- the same name with `.manifest.sig`, a 64-byte ed25519 signature over the manifest file
- `install.sh`, stamped with the release's version, and with the public key once signed
- `SHA256SUMS`, checksums for the release assets

The manifest is exactly these bytes, including the newlines:

```
gram-release-v2
<version>
<target>
<lowercase hex SHA-256 of the bundle>
```

`<version>` is the text of the bundle's `VERSION` file, without a leading `v`. `<target>` is the canonical Rust target triple from the bundle's `TARGET` file (for example `x86_64-unknown-linux-gnu`). The version, target platform, and SHA-256 come from the signed manifest and from nowhere else. The GitHub tag is not signed and is not used. `ReleaseClient` matches release assets using the compiled-in Cargo target (`GRAM_BUILD_TARGET`) rather than a hardcoded Linux suffix.

A manifest that is signed but not in this exact `gram-release-v2` form — including an older `gram-release-v1` manifest without a target line — or whose `<target>` does not match the running build's target is refused rather than guessed.

The order is always the same:

1. Verify the manifest signature under the public key compiled into gram (or configured for `install.sh`). A missing signature, a wrong key, or a changed byte stops here before any field is parsed or anything large is downloaded.
2. Parse the canonical `gram-release-v2` fields and require `<target>` to match this build's target platform. An old `gram-release-v1` manifest or another platform's manifest stops here.
3. Compare the manifest's version with the running one. An older or equal version is not offered.
4. Stream the bundle into a private file and hash it as it arrives. The file is kept only when the hash is the manifest's SHA-256.
5. Give `tar` exactly those bytes, and only after step 4.

`scripts/build-release.sh` writes `VERSION` from `gram version` (the version compiled into the binary) and `TARGET` from `gram target` / `--target` (refusing a `--target` that disagrees with the binary). It does not assume `0.1.0`.

The check uses `ed25519-dalek` 2.2 (`verify_strict`) and `curve25519-dalek` 4.1.3. That curve crate has an AVX-512 bug (RUSTSEC-2026-0620) that is compiled only on nightly. gram's toolchain is stable, so that backend is not in the build. A wrong answer from it would reject a signature, not accept a forged one.

## The signing key

Release builds use the public key in `data/update-public-key`. Reuse its matching private key to sign each release. Keep the private key out of the repository and CI logs.

Published versions verify updates with the public key compiled into them. They reject updates signed with a different key. Key rotation changes the signing key pair and requires a separate plan to move existing installations to the new key.

The GitHub `release` environment supplies `GRAM_SIGNING_KEY` to two signing steps.
Routine CI builds and tests packages on the runners. It cannot sign a release or distribute the packages.

The [Linux workflow](../.github/workflows/release.yml) runs only on a `v*` tag push to `v3rse/gram`.

1. `check-tag` requires a numeric version and a commit on `origin/main`.
2. `prepare-key-check` signs a test message in the protected environment.
3. `build-linux` selects the existing draft. On the hosted Ubuntu runner, a Docker container builds the local-only application and compares `gram version` with the tag.
   A separate container reads the archive, checks the version and target, and runs the packaged key test without network access.
   Neither container receives runner credentials. Only the draft API steps use the write token.
   After the test passes, the runner hashes the archive and attaches it directly to the draft.
4. `sign-linux` signs the manifest on a clean protected runner. It receives the verified digest, never the archive.
5. `draft-release` verifies the signature against `data/update-public-key`, stamps the installer from the tagged source and adds the remaining files.
   It writes `SHA256SUMS` last. Neither signing job can write releases.

The workflow uses no Actions artifacts. It compares GitHub's upload and draft records with the local SHA-256 and size for each file.
It rechecks the draft ID, title, tag, branch and unpublished prerelease status between uploads and after the last one.
It leaves the macOS files alone.

Before signing, `prepare-key-check` and `build-linux` test the key in the packaged binary.

1. `scripts/check-signing-key.sh sign` signs a fixture message with the secret key.
2. `scripts/check-signing-key.sh verify` unpacks `gram` from the bundle, exactly as it ships, and runs `gram verify-signature` on that fixture. gram checks it with the public key compiled into it. This step has no secret in its environment.

If the binary holds no key, or another key, the job stops. The check asks the binary, so a comment in the key file or a `GRAM_UPDATE_PUBLIC_KEY` build setting cannot make it pass by mistake. The fixture is not a manifest, so an updater refuses it.

`scripts/sign-release.sh` writes `<bundle>.manifest` and `<bundle>.manifest.sig`, and writes the public key into the copy of `install.sh` it is given. It passes the key to openssl on standard input and turns shell tracing off. Sign a bundle locally the same way:

```sh
GRAM_SIGNING_KEY="$(cat gram-release-key.pem)" scripts/sign-release.sh "target/release-bundle/gram-$(target/release/gram version)-x86_64-unknown-linux-gnu.tar.gz" target/release-bundle/install.sh
```

`scripts/check-release-signature.sh` signs a throwaway file with a throwaway key it deletes. It checks the signing script, not the release.

## Cutting a Linux release

### One-time repository setup (maintainer)

1. In GitHub repository settings, create an environment named `release`, require maintainer review, and restrict deployments to `v*` tags.
2. Set `GRAM_SIGNING_KEY` in the `release` environment to the existing PEM private key that matches `data/update-public-key`.

### Release procedure

The same tag also starts [Retain a private macOS beta](#retain-a-private-macos-beta).

Before tagging, save exactly one draft prerelease titled `Gram <version> beta for Linux and macOS` targeting `main`.
For example, use `Gram 0.2.0 beta for Linux and macOS` for `v0.2.0`.
The draft must use the matching tag or GitHub's temporary `untagged-*` name.
Keep the draft private and unchanged until both workflows finish.
GitHub uses separate requests to inspect the draft and upload each file. A concurrent manual publication can expose incomplete assets.

If a run fails, leave the draft unpublished. Retry the failed jobs first.
The workflow reuses identical files and stops on a conflict, an incomplete upload or a changed draft.
If a conflict persists, a maintainer must inspect the draft and resolve the conflicting Linux files before retrying.
Never use a partial set for packaging. Keep all six original files together for the Linux ZIP builder.

Only push a tag with the maintainer’s authorization. Before tagging, make sure
that the [release inputs and notices](correction-assets.md#release-checks) match the intended build.

1. Bump `version` in workspace `Cargo.toml` (and `addon/VERSION` if the fcitx5 add-on changed), update `pkgver` in `packaging/arch/PKGBUILD`, and merge to `main`.
2. Tag `main` with `v<version>` (matching `gram version`) and push the tag:
   ```sh
   git tag -a "v<version>" -m "Release v<version>"
   git push origin "v<version>"
   ```
3. Approve `prepare-key-check` in the `release` environment. After `build-linux` succeeds, approve `sign-linux`.
   Wait for `draft-release` to succeed. Inspect the tarball, `.sha256`, `.manifest`, `.manifest.sig`, stamped `install.sh` and `SHA256SUMS`.
4. Run the [manual install, upgrade and `gram reset` smoke test](acceptance-checklist.md) on a clean Linux machine.
   Inspect the [files, hashes and notices](correction-assets.md#release-checks) in the draft archive and installed build.
   Keep the release in draft until all release checks pass and the maintainer authorizes publication.
   Only then publish the GitHub Release.
5. **AUR package (`packaging/arch/PKGBUILD`):** Arch's official `extra/gram` is an unrelated code editor that owns the `gram` package name, `/usr/bin/gram`, and `gram.svg`, so the PKGBUILD uses `pkgname=gram-writing-bin` (`conflicts=('gram')`, no `provides=('gram')`; confirm the final AUR name before first upload). It installs the published Linux x86-64 release bundle under `/usr/lib/gram` and links `/usr/bin/gram` to the executable. The marker `/usr/lib/gram/.package-managed` disables the in-app updater so pacman owns upgrades. Source distro builds can also pass `GRAM_DISABLE_SELF_UPDATE=1`. Once the GitHub Release is published, update checksums, regenerate `.SRCINFO`, test locally, and push to AUR:
   ```sh
   cd packaging/arch
   updpkgsums
   makepkg --printsrcinfo > .SRCINFO
   makepkg -si
   ```
   After a fresh pacman install, start the user service and run Setup (`packaging/arch/gram-writing-bin.install` prints the same steps):
   ```sh
   systemctl --user enable --now gram.service
   gram setup
   ```
   After a pacman upgrade, restart `gram.service` and `omarchy-fcitx5.service` (`systemctl --user restart gram.service omarchy-fcitx5.service`). Before removing the package with `pacman -R`, run `gram reset` to undo per-user setup changes.

   The PKGBUILD installs the app SVG, PNG sizes, and all three [symbolic tray icons](../assets/icon/README.md) under `/usr/share/icons/hicolor/`.

### Other Linux formats (deferred)

AppImage and Nix packaging remain deferred. The host must load the fcitx5 C++ add-on.

## Retain a private macOS beta

A push of `vX.Y.Z` starts [Retain macOS beta](../.github/workflows/release-macos.yml).
Use the [same unpublished draft as Linux](#release-procedure). Exactly one draft must match.
The tag must point to a commit on canonical `main`. Review the tag and commit before approving
the Mac `retain` job in the protected `release` environment. Keep the reviewer gate and the
`v*` tag restriction. Never approve a branch for this job.

The Mac job needs five environment secrets. Only the signing step receives
`MACOS_CERTIFICATE_P12_BASE64` and `MACOS_CERTIFICATE_PASSWORD`.
Use a password-protected Developer ID Application archive with the private key and G2 chain.
OpenSSL 3 repacks the AES-256 archive for macOS import in a private temporary directory.
The job deletes the temporary keychain before notarization.
Only the notarization step receives `APPLE_ID` and `APPLE_APP_SPECIFIC_PASSWORD`.
Both steps receive `APPLE_TEAM_ID`. Keep credentials and certificate details out of logs and reports.

The job signs the app with hardened runtime. It uses secure timestamps for both the app and the disk image.
Following [Apple's distribution procedure](https://developer.apple.com/documentation/xcode/packaging-mac-software-for-distribution),
it submits the signed DMG to Apple and requires `Accepted`. It staples the ticket to the DMG and validates it.
Gatekeeper must accept the image and the mounted app.
The job runs [offline Practice and the bundle checks](development.md#offline-fix-and-rewrite-on-macos)
on that read-only mount. It rechecks the source and stapled digest before upload.
A failed step stops the job. A tag cannot fall back to ad-hoc signing.

Keep the draft unpublished throughout the upload. The workflow checks the draft
before each file and compares GitHub's SHA-256 digest with the local digest.
It uploads the DMG last. If any file already exists or an upload fails,
inspect the draft for partial files before retrying the original tag run.
The workflow never replaces files, publishes the draft or stores the image in Actions artifacts.

After a successful run, use the authenticated GitHub Releases page to download
the DMG, its `.sha256` file and its `.provenance.json` file from the draft
to an empty directory. Replace `X.Y.Z` with the reviewed version.

```sh
image=gram-X.Y.Z-arm64.dmg
cat "$image.provenance.json"
shasum -a 256 -c "$image.sha256"
hdiutil verify "$image"
codesign --verify --strict "$image"
xcrun stapler validate "$image"
spctl --assess --type open --context context:primary-signature "$image"
```

Compare the repository, `refs/tags/vX.Y.Z`, commit, run ID and attempt with the successful Actions run.
Make sure that the filename, version and checksum match the provenance file.
Complete the [private Mac acceptance test](macos-acceptance.md#private-tester-disk-image-on-apple-silicon) before distribution.

### Manual development image

Routine CI discards its image. To retain an ad-hoc build without Apple credentials,
use a separate unpublished prerelease titled `Gram X.Y.Z macOS development` targeting `main`.
Leave the temporary `untagged-*` tag in place. Never publish this draft or use its files for a beta.

```sh
gh api --paginate repos/v3rse/gram/releases --jq '.[] | select(.draft and .prerelease) | [.id, .name, .target_commitish, .tag_name]'
```

In Actions, select **Retain macOS beta** and run it on `main`. Enter
`version` without `v`, the full reviewed `source_sha` at the tip of `main`,
and the numeric development `draft_id`. If `main` advances, review the new commit before retrying.
This job uses no protected environment. Its unsigned DMG has no notarization ticket.
The provenance ref is `refs/heads/main`.

## Install on click

The check downloads into `$XDG_DATA_HOME/gram/incoming` (or `~/.local/share/gram/incoming`), a directory only you can use. The daemon only follows HTTPS. A loopback stub is a test seam, not a production URL. The default URL is the public GitHub latest-release API. Metadata, the manifest and the signature are small and time-limited. The bundle is written to disk as it arrives, never held in memory, and is limited in size and time.

A download lives only while an offer points at it. It is removed when a later check replaces or withdraws the offer, when you turn the check off, after an install, and when gram starts. A check that fails or cannot confirm the offer withdraws it. The time of the last check is stored, so restarting gram does not look again until a day has passed.

Settings shows the offer's version. The Install button sends that version and the SHA-256 back. If a later check has replaced or withdrawn the offer, the click installs nothing and Settings shows what is offered now.

Clicking Install asks the platform to do this, holding the lock `gram/install.lock` that `install.sh` also takes:

1. Open the bundle once and hash that open file. It must be the signed digest.
2. Refuse a build that is not newer than the version `versions/current` points at.
3. Unpack the bundle, feeding `tar` those bytes on its standard input, into `versions/<version>`. An existing directory of that version is reused only when its `.archive-sha256` file names the same digest. A directory that `current` or `previous` points at is never deleted.
4. Point `versions/current` at it and `versions/previous` at the one it replaced.
5. Start a transient systemd unit that restarts `gram.service` and `omarchy-fcitx5.service`. Both restarts always run. If either fails, the unit points `current` back at the old version (both directories stay on disk), restarts both again, and writes the outcome to `gram/update-outcome`. gram then shows "gram could not finish the update" and keeps the offer.

`~/.local/bin/gram` and the fcitx5 descriptor already go through `current`, so they do not need a new path. The add-on `.so` lives inside the version directory and changes with the symlink.

The tray advertises the new bundle's `share/icons` directory so panels such as Waybar can load the updated symbolic icons. The directory also holds an extensionless copy of each tray SVG, named like the icon, which Quickshell loads when its theme lookup misses.

The Rewrite runtime is separate. It stays in `rewrite/runtime/llama-b12867-vulkan` (and the model beside it, under its own revision directory). A gram update does not replace those files. A later runtime is a new directory next to the old one.

## After a restart

On start, gram reads the loaded add-on's version. When that version is present and is not the one this gram was built with, gram shows:

```
gram was updated. Press <Fix shortcut> to finish
```

`<Fix shortcut>` is the user's configured Fix shortcut (`Super+.` by default).

A missing add-on does not show that notice. Setup reports a missing add-on on its own.

The first install script checks the signature only when a public key is configured (`GRAM_UPDATE_PUBLIC_KEY`, or the key embedded in a signed release's `install.sh`). With a key, it downloads the manifest and the signature first, verifies them, takes the version and the SHA-256 from the manifest, and only then reads the bundle. It refuses to install an older version over a newer one. Without a key, the script still checks the SHA-256.

Every download in the script is HTTPS only, including redirects, and has a size and time limit. The script works in one private directory and unpacks the file it hashed. It takes the same lock as the updater. The release build stamps `install.sh` with its own version, so the default URL is the bundle of the release that shipped it. A copy that no release stamped needs `GRAM_URL`.

### Installing over a running gram

When `gram.service` is running and the install changes the build (a newer version, or the same version from other bytes), the script restarts it, as Install on click does. It does this last, after every file is in place:

1. The installer puts the files in place first. A newer version goes in its own directory. If the archive changes but the version stays the same, the installer moves the old directory to `versions/<version>.previous`. If that name is taken, it uses the first free `versions/<version>.previous.N`, starting at `1`.
2. `systemctl --user restart gram.service`. If this fails, the script puts `current`, the old directory, and the unit and launcher files back, tries to restart the old build, and exits with an error.
3. If `omarchy-fcitx5.service` is running, the script restarts it too, so fcitx5 loads the new add-on. When it is not running (not an Omarchy setup), the script leaves fcitx5 alone. If this restart fails, the install stands and the script prints the command to run.
4. The script keeps a moved-aside directory while a process runs from it or has one of its files mapped. For example, an open Settings window or fcitx5 with the old add-on loaded can keep it. The installer lists the retained directories and removes them on a later run once nothing uses them.

The script asks systemd to restart the two units by name. If the installer stops after it switches `current` but before the restart, rerun it with the same bundle to finish the switch. If gram fails to restart on that retry, the installer restores the files from before the interrupted switch. A repeat install after a completed switch skips the restarts when gram is already running. A first install, or an install while gram is stopped, starts only `gram.service`.
