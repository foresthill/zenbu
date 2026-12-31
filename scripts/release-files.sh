#!/bin/bash
# Turns the build into the files of a release, and refuses an update that installed
# copies of Zenbu would refuse.  Run in the directory that holds the build:
#   scripts/release-files.sh CONFIG     (needs jq and minisign)
set -euo pipefail
config=${1:?usage: release-files.sh tauri.conf.json}
version=$(jq -r .version "$config")
# Fixed names keep releases/latest/download/Zenbu.dmg and latest.json working.
mv Zenbu_*.dmg Zenbu.dmg

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
jq -r .plugins.updater.pubkey "$config" | base64 -d > "$tmp/key.pub"
base64 -d < Zenbu.app.tar.gz.sig > "$tmp/sig"
minisign -V -p "$tmp/key.pub" -x "$tmp/sig" -m Zenbu.app.tar.gz
grep -q "version:$version$" "$tmp/sig" || { echo "the update is not signed as version $version" >&2; exit 1; }

jq -n --arg version "$version" --rawfile signature Zenbu.app.tar.gz.sig '
  { signature: $signature, url: "https://github.com/foresthill/zenbu/releases/download/v\($version)/Zenbu.app.tar.gz" } as $mac
  | { version: $version, platforms: { "darwin-aarch64": $mac, "darwin-x86_64": $mac } }' > latest.json
rm Zenbu.app.tar.gz.sig
sha256sum Zenbu.dmg Zenbu.app.tar.gz > SHA256SUMS
