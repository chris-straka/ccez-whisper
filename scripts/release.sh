#!/usr/bin/env bash
# Pushed main on z. Keep the signing key on z and APKs in the private release repo.
set -euo pipefail
cd "$(dirname "$0")/.."
[[ -z $(git status --porcelain) ]] || { echo "Commit first" >&2; exit 1; }
repo=chris-straka/ccez-whisper-android
sha=$(git rev-parse HEAD)
tag="v0.1.$(git rev-list --count "$sha")"
asset="ccez-whisper-$tag.apk"
[[ $(gh repo view "$repo" --json isPrivate --jq .isPrivate) == true ]]
bun "$HOME/SWE/ccez-tube/scripts/build-android.ts" release "$sha"
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
cp android/app/build/outputs/apk/release/app-release.apk "$out/$asset"
(cd "$out" && shasum -a 256 "$asset" > "$asset.sha256")
[[ $(gh repo view "$repo" --json isPrivate --jq .isPrivate) == true ]]
gh release create "$tag" -R "$repo" "$out/$asset" "$out/$asset.sha256" \
    --title "Models $tag" --notes "Built from chris-straka/ccez-whisper@$sha" --latest
