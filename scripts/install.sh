#!/bin/sh
# Install gram for the current user. No root.
#
#   curl -fsSL https://github.com/v3rse/gram/releases/download/v0.1.0/install.sh | sh
#
# ADR 0001 places the active install at ~/.local/share/gram/versions/current.
# The spec text says ~/.local/share/gram/current. The ADR wins.
#
# The body lives in main and runs only from the last line. A download cut
# short of that line parses as an unfinished script and installs nothing.
#
# Tests set HOME, XDG_DATA_HOME, XDG_CONFIG_HOME, GRAM_BUNDLE, GRAM_SHA256
# and SYSTEMCTL. Nothing is written outside those directories.

die() {
    printf '%s\n' "$1" >&2
    exit 1
}

# A signed release replaces the empty value with the ed25519 public key.
# Empty means this copy checks only the SHA-256. See docs/updates.md.
EMBEDDED_UPDATE_PUBLIC_KEY=''

# The release build stamps the version of the release that ships this script.
# Empty means this copy is not tied to a release and needs GRAM_URL.
EMBEDDED_RELEASE_VERSION=''

# Transfer limits. The archive is large; every other file is a few lines.
ARCHIVE_MAX_BYTES=2147483648
ARCHIVE_MAX_SECONDS=600
SMALL_MAX_BYTES=65536
SMALL_MAX_SECONDS=30

# Freedesktop hicolor icon theme entries installed under $XDG_DATA_HOME/icons/hicolor.
ICON_REL_PATHS='
    scalable/apps/gram.svg
    symbolic/apps/gram.tray-symbolic.svg
    symbolic/apps/gram.tray-muted-symbolic.svg
    symbolic/apps/gram.tray-needs-setup-symbolic.svg
    16x16/apps/gram.png
    22x22/apps/gram.png
    24x24/apps/gram.png
    32x32/apps/gram.png
    48x48/apps/gram.png
    64x64/apps/gram.png
    128x128/apps/gram.png
    256x256/apps/gram.png
    512x512/apps/gram.png
'

# Fetch one file over HTTPS only, including every redirect, within a size and time limit.
fetch() {
    # $1 url, $2 output, $3 max bytes, $4 max seconds
    curl --fail --silent --show-error --location \
        --proto '=https' --proto-redir '=https' \
        --connect-timeout 15 --max-time "$4" --max-filesize "$3" \
        --output "$2" "$1" || return 1
    # --max-filesize cannot see a body of unknown length. Check what arrived.
    size=$(wc -c < "$2")
    [ "$size" -le "$3" ]
}

# systemd --user failure. An inactive unit is not an error; a missing user
# bus is, and the message says so instead of the raw systemctl text.
systemd_user() {
    bus_log=$data/gram/incoming/systemctl.err
    mkdir -p "$data/gram/incoming"
    if ! "$systemctl" "$@" >"$bus_log" 2>&1; then
        detail=$(tr '\n' ' ' < "$bus_log")
        case $detail in
            *"Failed to connect to bus"*|*"No medium found"*|*"user scope bus"*)
                die "systemd has no user session, so gram cannot start at login. Log in on this machine and run the installer again."
                ;;
        esac
        return 1
    fi
    return 0
}

# ~/.local/bin/gram may be created or replaced only when it is absent or
# already a symlink into this install's versions directory.
refuse_bin() {
    link=$bin_dir/gram
    if [ ! -e "$link" ] && [ ! -L "$link" ]; then
        return 0
    fi
    if [ -d "$link" ]; then
        printf '%s\n' "~/.local/bin/gram is a directory."
        return 1
    fi
    if [ ! -L "$link" ]; then
        printf '%s\n' "~/.local/bin/gram already exists and is not a gram install. gram was not installed."
        return 1
    fi
    target=$(readlink "$link")
    case $target in
        "$versions"/*) return 0 ;;
    esac
    printf '%s\n' "~/.local/bin/gram points outside the gram install. gram was not installed."
    return 1
}

# True when a process of this user runs from, or has mapped, a file under the
# directory. Read-only: it looks at /proc and signals nothing.
tree_in_use() {
    for proc in /proc/[0-9]*; do
        exe=$(readlink "$proc/exe" 2>/dev/null || true)
        case $exe in
            "$1"/*) return 0 ;;
        esac
        if grep -qF "$1/" "$proc/maps" 2>/dev/null; then
            return 0
        fi
    done
    return 1
}

# Remove the trees that earlier installs moved aside, unless a process still
# runs from one or current or previous points at it. Prints the kept ones.
sweep_aside() {
    kept=
    for old in "$versions"/*.previous*; do
        [ -d "$old" ] || continue
        name=${old##*/}
        [ "$(readlink "$versions/current" 2>/dev/null || true)" = "$name" ] && continue
        [ "$(readlink "$versions/previous" 2>/dev/null || true)" = "$name" ] && continue
        if tree_in_use "$old"; then
            kept="$kept $name"
        else
            rm -rf "$old"
        fi
    done
    printf '%s' "$kept"
}

cleanup() {
    status=$?
    if [ "$status" -ne 0 ] && [ "${rollback_needed:-0}" -eq 1 ]; then
        rollback || true
    fi
    if [ -n "${work:-}" ]; then
        rm -rf "$work"
    fi
    if [ -n "${bus_log:-}" ]; then
        rm -f "$bus_log"
    fi
    exit "$status"
}

config_launch_at_login() {
    file=$config/gram/config.toml
    [ -f "$file" ] || return 0
    awk '
        {
            sub(/#.*$/, "")
            gsub(/^[[:space:]]+|[[:space:]]+$/, "")
            if ($0 == "") next
            if ($0 ~ /^\[.*\]$/) {
                in_general = ($0 ~ /^\[[[:space:]]*general[[:space:]]*\]$/)
                next
            }
            if (in_general && $0 ~ /^launch_at_login[[:space:]]*=/) {
                val = $0
                sub(/^launch_at_login[[:space:]]*=[[:space:]]*/, "", val)
                if (val == "true" || val == "false") found = val
            }
        }
        END { if (found != "") print found }
    ' "$file"
}

save_target() {
    # $1 target path, $2 backup base path
    mkdir -p "$(dirname "$2")"
    if [ -L "$1" ]; then
        printf 'L\n' > "$2.kind"
        readlink "$1" > "$2.val"
    elif [ -f "$1" ]; then
        printf 'F\n' > "$2.kind"
        cp -p "$1" "$2.val"
    else
        printf 'N\n' > "$2.kind"
    fi
}

restore_target() {
    # $1 target path, $2 backup base path
    kind=$(cat "$2.kind" 2>/dev/null || printf 'N\n')
    case $kind in
        L)
            mkdir -p "$(dirname "$1")"
            ln -sfn "$(cat "$2.val")" "$1"
            ;;
        F)
            mkdir -p "$(dirname "$1")"
            cp -p "$2.val" "$1"
            ;;
        *)
            rm -f "$1"
            ;;
    esac
}

render_exec_template() {
    awk -v gram="$3" '{
        while ((i = index($0, "@GRAM@")) > 0) {
            $0 = substr($0, 1, i - 1) gram substr($0, i + 6)
        }
        print
    }' "$1" > "$2"
}

is_newer() {
    awk -v cand="$1" -v cur="$2" '
    function parse(s, out,    n, i, dash, p) {
        sub(/^[[:space:]]+/, "", s)
        sub(/[[:space:]]+$/, "", s)
        if (substr(s, 1, 1) == "v") s = substr(s, 2)
        if (s == "") return 0
        n = split(s, raw, ".")
        for (i = 1; i <= n; i++) {
            p = raw[i]
            dash = index(p, "-")
            if (dash > 0) p = substr(p, 1, dash - 1)
            if (p !~ /^[0-9]+$/) return 0
            out[i] = p + 0
        }
        return n
    }
    BEGIN {
        nc = parse(cand, c)
        na = parse(cur, a)
        if (nc == 0 || na == 0) exit 1
        w = (nc > na ? nc : na)
        for (i = 1; i <= w; i++) {
            lv = (i <= nc ? c[i] : 0)
            rv = (i <= na ? a[i] : 0)
            if (lv != rv) exit (lv > rv ? 0 : 1)
        }
        exit 1
    }'
}

rollback() {
    if [ -n "${prev_current:-}" ]; then
        ln -sfn "$prev_current" "$versions/current.next"
        mv -Tf "$versions/current.next" "$versions/current"
    elif [ "${had_current:-0}" -eq 0 ]; then
        rm -f "$versions/current" "$versions/current.next"
    fi
    if [ -n "${aside:-}" ] && [ -d "$aside" ]; then
        rm -rf "$dest"
        mv "$aside" "$dest"
    elif [ "${created_dest:-0}" -eq 1 ]; then
        rm -rf "$dest"
    fi
    if [ -d "${backup:-}" ]; then
        restore_target "$bin_dir/gram" "$backup/bin_gram"
        restore_target "$descriptor" "$backup/descriptor"
        restore_target "$desktop_dest" "$backup/desktop"
        restore_target "$unit_dest" "$backup/service"
        for rel in $ICON_REL_PATHS; do
            restore_target "$data/icons/hicolor/$rel" "$backup/icons/$rel"
        done
        if command -v gtk-update-icon-cache >/dev/null 2>&1 && [ -f "$data/icons/hicolor/index.theme" ]; then
            gtk-update-icon-cache -f -t "$data/icons/hicolor" >/dev/null 2>&1 || true
        fi
    fi
    if [ "${created_first_run:-0}" -eq 1 ]; then
        rm -f "$data/gram/first-run"
    fi
    if [ "${changed_enable:-0}" -eq 1 ]; then
        if [ "$rollback_enabled" -eq 1 ]; then
            "$systemctl" --user enable gram.service >/dev/null 2>&1 || true
        else
            "$systemctl" --user disable gram.service >/dev/null 2>&1 || true
        fi
    fi
    "$systemctl" --user daemon-reload >/dev/null 2>&1 || true
    if [ "${restart_attempted:-0}" -eq 1 ]; then
        # The failed restart may have left gram stopped. Bring the old build back.
        "$systemctl" --user restart gram.service >/dev/null 2>&1 || true
    fi
}

detect_target() {
    os=$(uname -s)
    arch=$(uname -m)
    case "$os:$arch" in
        Linux:x86_64) printf '%s\n' "x86_64-unknown-linux-gnu" ;;
        *) die "Unsupported platform ($os $arch). Only Linux x86-64 release bundles are published." ;;
    esac
}

main() {
    set -eu
    LC_ALL=C
    export LC_ALL

    if [ "$(id -u)" -eq 0 ]; then
        die "gram installs into your home directory. Run it as your user, not as root."
    fi

    host_target=$(detect_target)

    home=${HOME:?Set HOME}
    case $home in
        /*) ;;
        *) die "HOME must be an absolute path." ;;
    esac

    data=${XDG_DATA_HOME:-$home/.local/share}
    config=${XDG_CONFIG_HOME:-$home/.config}
    case $data in
        /*) ;;
        *) die "XDG_DATA_HOME must be an absolute path." ;;
    esac
    case $config in
        /*) ;;
        *) die "XDG_CONFIG_HOME must be an absolute path." ;;
    esac

    bin_dir=$home/.local/bin
    versions=$data/gram/versions
    systemctl=${SYSTEMCTL:-systemctl}
    public_key=${GRAM_UPDATE_PUBLIC_KEY:-$EMBEDDED_UPDATE_PUBLIC_KEY}
    if [ -n "${GRAM_URL:-}" ]; then
        release_url=$GRAM_URL
    elif [ -n "$EMBEDDED_RELEASE_VERSION" ]; then
        release_url=https://github.com/v3rse/gram/releases/download/v$EMBEDDED_RELEASE_VERSION/gram-$EMBEDDED_RELEASE_VERSION-$host_target.tar.gz
    else
        release_url=
    fi
    work=
    trap cleanup EXIT

    # Everything this run downloads or unpacks lives in one private directory.
    # The bytes that are checked are the bytes that are unpacked: a private copy
    # that no other process writes, hashed once and then only read.
    old_umask=$(umask)
    umask 077
    mkdir -p "$data/gram/incoming"
    work=$(mktemp -d "$data/gram/incoming/install.XXXXXX")
    umask "$old_umask"
    bundle=$work/gram.tar.gz

    if [ -n "${GRAM_BUNDLE:-}" ]; then
        [ -f "$GRAM_BUNDLE" ] || die "The gram bundle is missing."
        cp "$GRAM_BUNDLE" "$bundle"
        if [ -n "$public_key" ]; then
            cp "$GRAM_BUNDLE.manifest" "$work/manifest" 2>/dev/null \
                || die "The bundle has no signed manifest. gram was not installed."
            cp "$GRAM_BUNDLE.manifest.sig" "$work/manifest.sig" 2>/dev/null \
                || die "The bundle has no signature. gram was not installed."
        elif [ -f "$GRAM_BUNDLE.sha256" ]; then
            cp "$GRAM_BUNDLE.sha256" "$work/gram.tar.gz.sha256"
        fi
    else
        [ -n "$release_url" ] || die "This copy of install.sh is not tied to a release. Download install.sh from a release page, or set GRAM_URL."
        if [ -n "$public_key" ]; then
            # The signed manifest names the version and the SHA-256. It is fetched
            # and verified before the archive is fetched.
            fetch "$release_url.manifest" "$work/manifest" "$SMALL_MAX_BYTES" "$SMALL_MAX_SECONDS" \
                || die "The signed manifest could not be downloaded. gram was not installed."
            fetch "$release_url.manifest.sig" "$work/manifest.sig" "$SMALL_MAX_BYTES" "$SMALL_MAX_SECONDS" \
                || die "The bundle signature could not be downloaded. gram was not installed."
        else
            fetch "$release_url.sha256" "$bundle.sha256" "$SMALL_MAX_BYTES" "$SMALL_MAX_SECONDS" \
                || die "The bundle checksum could not be downloaded. gram was not installed."
        fi
    fi

    if [ -n "$public_key" ]; then
        # The signature covers the manifest file byte for byte. Only a manifest in
        # the exact form "gram-release-v2\n<version>\n<target>\n<sha256>\n" is
        # accepted, and its target must match this host. The signature is checked
        # before any field is read or the archive is fetched.
        printf '%s\n' "$public_key" > "$work/public.pem"
        if ! openssl pkeyutl -verify -pubin -inkey "$work/public.pem" -rawin \
            -in "$work/manifest" -sigfile "$work/manifest.sig" >/dev/null 2>&1; then
            die "The bundle signature does not match. gram was not installed."
        fi
        signed_version=$(awk 'NR==2' "$work/manifest")
        signed_target=$(awk 'NR==3' "$work/manifest")
        signed_sha=$(awk 'NR==4' "$work/manifest")
        case $signed_version in
            ''|v*|V*|*[!0-9A-Za-z._+-]*) die "The signed manifest has no usable version. gram was not installed." ;;
        esac
        case $signed_target in
            ''|[!a-z0-9]*|*[!a-z0-9_-]*) die "The signed manifest has no usable target platform. gram was not installed." ;;
        esac
        [ "${#signed_target}" -le 64 ] || die "The signed manifest has no usable target platform. gram was not installed."
        case $signed_sha in
            *[!0-9a-f]*) die "The signed manifest has no SHA-256. gram was not installed." ;;
        esac
        [ "${#signed_sha}" -eq 64 ] || die "The signed manifest has no SHA-256. gram was not installed."
        printf 'gram-release-v2\n%s\n%s\n%s\n' "$signed_version" "$signed_target" "$signed_sha" > "$work/manifest.expected"
        cmp -s "$work/manifest" "$work/manifest.expected" \
            || die "The signed manifest is not in the expected form. gram was not installed."
        if [ "$signed_target" != "$host_target" ]; then
            die "The signed manifest is for $signed_target, not this platform ($host_target). gram was not installed."
        fi
        expected=$signed_sha
        if [ -n "${GRAM_SHA256:-}" ] && [ "$(printf '%s' "$GRAM_SHA256" | tr 'A-F' 'a-f')" != "$expected" ]; then
            die "The bundle checksum does not match the signed manifest. gram was not installed."
        fi
    else
        signed_version=
        signed_target=
        if [ -n "${GRAM_SHA256:-}" ]; then
            expected=$GRAM_SHA256
        elif [ -f "$bundle.sha256" ]; then
            expected=$(awk 'NR==1 { print $1 }' "$bundle.sha256")
        else
            die "No SHA-256 was provided for the gram bundle."
        fi
    fi

    expected=$(printf '%s' "$expected" | tr 'A-F' 'a-f')
    case $expected in
        *[!0-9a-f]*) die "The bundle checksum is not a SHA-256." ;;
    esac
    if [ "${#expected}" -ne 64 ]; then
        die "The bundle checksum is not a SHA-256."
    fi

    if [ -z "${GRAM_BUNDLE:-}" ]; then
        # The manifest and signature have been verified; now fetch the archive.
        fetch "$release_url" "$bundle" "$ARCHIVE_MAX_BYTES" "$ARCHIVE_MAX_SECONDS" \
            || die "The bundle could not be downloaded. gram was not installed."
    fi

    actual=$(sha256sum "$bundle" | awk 'NR==1 { print $1 }' | tr 'A-F' 'a-f')
    if [ "$actual" != "$expected" ]; then
        die "The bundle checksum does not match. gram was not installed."
    fi
    chmod 0400 "$bundle"

    names=$work/names
    types=$work/types
    if ! tar -tzf "$bundle" >"$names"; then
        die "The bundle could not be read. gram was not installed."
    fi
    if ! tar -tvzf "$bundle" >"$types"; then
        die "The bundle could not be read. gram was not installed."
    fi
    if awk '
        $0 ~ /^\// || $0 ~ /(^|\/)\.\.(\/|$)/ { found = 1 }
        END { exit found ? 0 : 1 }
    ' "$names"; then
        die "The bundle contains an unsafe path. gram was not installed."
    fi
    if awk '
        substr($0, 1, 1) == "l" || substr($0, 1, 1) == "h" { found = 1 }
        END { exit found ? 0 : 1 }
    ' "$types"; then
        die "The bundle contains a link. gram was not installed."
    fi

    top=$(awk 'NR==1 { split($0, parts, "/"); print parts[1]; exit }' "$names")
    case $top in
        ''|*[!0-9A-Za-z._+-]*) die "The bundle layout is not a gram release." ;;
    esac

    stage=$work/stage
    mkdir -p "$stage"
    tar -xzf "$bundle" -C "$stage"
    root=$stage/$top

    version=$(tr -d '[:space:]' < "$root/VERSION")
    case $version in
        ''|v*|V*|*[!0-9A-Za-z._+-]*) die "The bundle version is not safe to install." ;;
    esac
    if [ -n "$signed_version" ] && [ "$version" != "$signed_version" ]; then
        die "The bundle version does not match the signature. gram was not installed."
    fi

    [ -f "$root/TARGET" ] || die "The bundle is missing TARGET."
    bundle_target=$(tr -d '[:space:]' < "$root/TARGET")
    case $bundle_target in
        ''|[!a-z0-9]*|*[!a-z0-9_-]*) die "The bundle target is not valid." ;;
    esac
    if [ "$bundle_target" != "$host_target" ]; then
        die "The bundle is for $bundle_target, not this platform ($host_target). gram was not installed."
    fi
    if [ -n "$signed_target" ] && [ "$bundle_target" != "$signed_target" ]; then
        die "The bundle target does not match the signature. gram was not installed."
    fi

    for need in \
        "$root/gram" \
        "$root/model.per-tensor.onnx" \
        "$root/lib/libgramaddon.so" \
        "$root/lib/libonnxruntime.so.1.32.0" \
        "$root/share/gram.desktop" \
        "$root/share/gram.service" \
        "$root/share/gram-addon.conf.in"
    do
        if [ ! -e "$need" ]; then
            die "The bundle is missing ${need#"$root"/}."
        fi
    done
    for rel in $ICON_REL_PATHS; do
        need=$root/share/icons/hicolor/$rel
        if [ ! -e "$need" ]; then
            die "The bundle is missing share/icons/hicolor/$rel."
        fi
    done

    rollback_needed=0
    had_current=0
    prev_current=
    aside=
    created_dest=0
    created_first_run=0
    changed_enable=0
    was_enabled=0
    restart_attempted=0
    backup=$work/backup
    descriptor=$data/fcitx5/addon/gram.conf
    desktop_dest=$data/applications/gram.desktop
    unit_dest=$config/systemd/user/gram.service

    # One lock for this script and for gram's own updater. Whoever holds it may
    # read versions/current and change it. The lock goes when the script exits.
    command -v flock >/dev/null 2>&1 || die "flock is needed to install gram safely. Install util-linux."
    exec 9>>"$data/gram/install.lock"
    flock 9

    if ! reason=$(refuse_bin); then
        die "$reason"
    fi

    if ! systemd_user --user daemon-reload; then
        die "Could not reach systemd. gram was not installed."
    fi

    mkdir -p "$versions"
    if [ -L "$versions/current" ] || [ -e "$versions/current" ]; then
        had_current=1
    fi
    current_version=$(readlink "$versions/current" 2>/dev/null || true)
    prev_current=$current_version
    # What is active now, read under the lock. An older bundle never replaces it.
    active=
    if [ -f "$versions/current/VERSION" ]; then
        active=$(tr -d '[:space:]' < "$versions/current/VERSION")
    fi
    if [ -n "$active" ] && [ "$active" != "$version" ] && ! is_newer "$version" "$active"; then
        die "gram $active is already installed and is newer than $version. gram was not installed."
    fi
    running=0
    if systemd_user --user is-active gram.service; then
        running=1
    fi
    if systemd_user --user is-enabled gram.service; then
        was_enabled=1
    fi
    rollback_enabled=$was_enabled
    complete_marker=$data/gram/install-complete
    installed_before=0
    if [ -f "$complete_marker" ] && [ -f "$unit_dest" ]; then
        installed_before=1
    fi
    launch_pref=$(config_launch_at_login)
    if [ "$launch_pref" = "false" ]; then
        want_enabled=0
    elif [ "$launch_pref" = "true" ]; then
        want_enabled=1
    elif [ "$installed_before" -eq 1 ] && [ "$was_enabled" -eq 0 ]; then
        want_enabled=0
    else
        want_enabled=1
    fi

    dest=$versions/$version
    partial=$versions/$version.partial
    rm -rf "$partial"
    mkdir -p "$partial"
    cp -a "$root/." "$partial/"
    # The tree records the archive it came from. A tree is reused only for the same digest.
    printf '%s\n' "$actual" > "$partial/.archive-sha256"

    # Keep the active tree if it already contains this archive. The service
    # can still be running an older build if a previous install was interrupted.
    if [ "$running" -eq 1 ] && [ "$current_version" = "$version" ] && [ -d "$dest" ] \
        && [ "$(cat "$dest/.archive-sha256" 2>/dev/null || true)" = "$actual" ]; then
        rm -rf "$partial"
        tree=$dest
        reused=1
    else
        tree=$partial
        reused=0
    fi

    if ! ORT_DISABLE_TELEMETRY=1 "$tree/gram" install-correction-assets "$tree/model.per-tensor.onnx"; then
        if [ "$tree" = "$partial" ]; then
            rm -rf "$partial"
        fi
        die "Could not install Correction assets. The previous gram install was left in place."
    fi

    if [ "$reused" -eq 1 ] && [ -d "$dest/.restart-pending" ]; then
        # A retry starts with current and the installed files already switched.
        # Roll back to the snapshot from before the original switch.
        pending=$dest/.restart-pending
        prev_current=$(cat "$pending/current")
        had_current=$(cat "$pending/had-current")
        aside_name=$(cat "$pending/aside")
        if [ -n "$aside_name" ]; then
            aside=$versions/$aside_name
        else
            created_dest=1
        fi
        rollback_enabled=$(cat "$pending/was-enabled")
        if [ "$was_enabled" -ne "$rollback_enabled" ]; then
            changed_enable=1
        fi
        # Rollback removes the replacement tree. Keep its snapshot in work.
        cp -a "$pending/backup" "$backup"
    else
        mkdir -p "$backup"
        save_target "$bin_dir/gram" "$backup/bin_gram"
        save_target "$descriptor" "$backup/descriptor"
        save_target "$desktop_dest" "$backup/desktop"
        save_target "$unit_dest" "$backup/service"
        for rel in $ICON_REL_PATHS; do
            save_target "$data/icons/hicolor/$rel" "$backup/icons/$rel"
        done
    fi
    rollback_needed=1

    if [ "$tree" = "$partial" ]; then
        if [ -d "$dest" ] || [ -L "$dest" ]; then
            # An older leftover may still be in use, so it is never reused or
            # removed here. This run takes the next free name.
            aside=$versions/$version.previous
            n=0
            while [ -e "$aside" ] || [ -L "$aside" ]; do
                n=$((n + 1))
                aside=$versions/$version.previous.$n
            done
        fi
        if [ "$running" -eq 1 ]; then
            # Move the rollback snapshot into place with the replacement tree.
            pending=$partial/.restart-pending
            mkdir -m 700 "$pending"
            cp -a "$backup" "$pending/backup"
            printf '%s\n' "$prev_current" > "$pending/current"
            printf '%s\n' "$had_current" > "$pending/had-current"
            printf '%s\n' "${aside##*/}" > "$pending/aside"
            printf '%s\n' "$rollback_enabled" > "$pending/was-enabled"
        fi
        if [ -n "$aside" ]; then
            mv "$dest" "$aside"
            if [ "$current_version" = "$version" ]; then
                ln -sfn "${aside##*/}" "$versions/current"
            fi
        else
            created_dest=1
        fi
        mv "$partial" "$dest"
    fi

    if [ -e "$versions/current.next" ] && [ ! -L "$versions/current.next" ]; then
        rm -rf "$versions/current.next"
    fi
    ln -sfn "$version" "$versions/current.next"
    mv -Tf "$versions/current.next" "$versions/current"

    mkdir -p "$bin_dir"
    ln -sfn "$versions/current/gram" "$bin_dir/gram"

    # Absolute Library= through the current symlink, without the .so suffix.
    # The descriptor text is the bundle's copy of data/gram-addon.conf.in, the
    # same file Setup writes, so the two cannot drift.
    library=$data/gram/versions/current/lib/libgramaddon
    mkdir -p "$data/fcitx5/addon"
    while IFS= read -r line || [ -n "$line" ]; do
        case $line in
            'Library=@LIBRARY@')
                printf 'Library=%s\n' "$library"
                ;;
            *)
                printf '%s\n' "$line"
                ;;
        esac
    done < "$dest/share/gram-addon.conf.in" > "$descriptor.tmp"
    mv -f "$descriptor.tmp" "$descriptor"

    mkdir -p "$data/applications"
    gram_exec=$versions/current/gram
    case $gram_exec in
        *[[:space:]]*) gram_exec="\"$gram_exec\"" ;;
    esac
    render_exec_template "$dest/share/gram.desktop" "$desktop_dest.tmp" "$gram_exec"
    mv -f "$desktop_dest.tmp" "$desktop_dest"

    for rel in $ICON_REL_PATHS; do
        icon_dest=$data/icons/hicolor/$rel
        mkdir -p "$(dirname "$icon_dest")"
        cp "$dest/share/icons/hicolor/$rel" "$icon_dest.tmp"
        mv -f "$icon_dest.tmp" "$icon_dest"
    done
    if command -v gtk-update-icon-cache >/dev/null 2>&1 && [ -f "$data/icons/hicolor/index.theme" ]; then
        gtk-update-icon-cache -f -t "$data/icons/hicolor" >/dev/null 2>&1 || true
    fi

    mkdir -p "$config/systemd/user"
    # @GRAM@ is the active binary. The path goes through current, so an upgrade
    # does not rewrite the unit the running process was started from.
    render_exec_template "$dest/share/gram.service" "$unit_dest.tmp" "$gram_exec"
    mv -f "$unit_dest.tmp" "$unit_dest"

    if [ "$installed_before" -eq 0 ] && [ ! -f "$data/gram/setup-complete" ] && [ ! -e "$data/gram/first-run" ]; then
        mkdir -p "$data/gram"
        : > "$data/gram/first-run"
        created_first_run=1
    fi

    if ! systemd_user --user daemon-reload; then
        die "Could not reach systemd. gram was not installed."
    fi
    if [ "$want_enabled" -eq 1 ]; then
        if [ "$was_enabled" -eq 0 ]; then
            changed_enable=1
            if ! systemd_user --user enable gram.service; then
                die "Could not enable gram at login. gram was not installed."
            fi
        fi
    elif [ "$was_enabled" -eq 1 ]; then
        changed_enable=1
        if ! systemd_user --user disable gram.service; then
            die "Could not update gram login setting. gram was not installed."
        fi
    fi
    restart_note=
    if [ "$running" -eq 0 ]; then
        if ! systemd_user --user start gram.service; then
            die "Could not start gram. gram was not installed."
        fi
    elif [ "$reused" -eq 1 ] && [ ! -d "$dest/.restart-pending" ]; then
        restart_note="gram $version was already running from this build. Nothing was restarted."
    else
        # The running daemon still uses the old build. Restart it, as the
        # in-app update does. The old files stay until this restart is done.
        restart_attempted=1
        if ! systemd_user --user restart gram.service; then
            die "Could not restart gram. gram was not installed."
        fi
        restart_note="Restarted gram.service. gram $version is running."
        # fcitx5 holds the add-on that came with the old build. Only a
        # running omarchy-fcitx5.service is restarted. Other setups are left alone.
        if systemd_user --user is-active omarchy-fcitx5.service; then
            if systemd_user --user restart omarchy-fcitx5.service; then
                restart_note="$restart_note Restarted omarchy-fcitx5.service."
            else
                restart_note="$restart_note omarchy-fcitx5.service did not restart, so fcitx5 may still use the old add-on. Run: systemctl --user restart omarchy-fcitx5.service"
            fi
        fi
    fi

    mkdir -p "$data/gram"
    printf '%s\n' "$version" > "$complete_marker.tmp"
    mv -f "$complete_marker.tmp" "$complete_marker"
    rollback_needed=0
    rm -rf "$dest/.restart-pending"
    # The daemon that used the old build has been restarted, so its files can go.
    # A process that still runs from them (such as an open Settings window) keeps them.
    kept=$(sweep_aside)

    printf '%s\n' "Installed gram $version"
    printf '%s\n' "  $versions/current"
    printf '%s\n' "  $bin_dir/gram"
    if [ -n "$restart_note" ]; then
        printf '%s\n' "$restart_note"
    fi
    if [ -n "$kept" ]; then
        printf '%s\n' "Running processes, such as gram or fcitx5, still use older build files:$kept. Close or restart those processes, then run the installer again to remove the files."
    fi
}

main "$@"
