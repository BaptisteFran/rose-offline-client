#!/bin/sh
set -eu

revision=2230d1a6e8e0848ed87a5761e2a5160b2a175ba4
repo=https://github.com/mikke89/RmlUi.git
parent=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
root="$parent/target/rose-rmlui"
dest="$root/rmlui-6.2"

if [ -e "$dest" ]; then
    if [ ! -e "$dest/.git" ] || [ "$(git -C "$dest" rev-parse HEAD)" != "$revision" ]; then
        printf 'Not the pinned RmlUi checkout: %s\nMove it aside before retrying.\n' "$dest" >&2
        exit 1
    fi
else
    mkdir -p "$root"
    stage=$(mktemp -d "$root/.rmlui-6.2.XXXXXXXX")
    trap 'rm -rf -- "$stage"' EXIT
    trap 'exit 1' HUP INT TERM
    git -C "$stage" init -q
    git -C "$stage" remote add origin "$repo"
    git -C "$stage" fetch --depth 1 origin "$revision"
    git -C "$stage" checkout -q --detach "$revision"
    mv -- "$stage" "$dest"
fi

printf '%s\n' "$dest"
