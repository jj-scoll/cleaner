#!/usr/bin/env bash
# The next release, from the commits since the last v* tag:
#   any `feat:`/`feat(area):`                     -> minor
#   `area!:` or a `BREAKING CHANGE` footer        -> major (minor while 0.x)
#   anything else that touches the program        -> patch
#   only ci/docs/readme/chore/test/release        -> no release
# Prints the tag (vX.Y.Z), or nothing when there is nothing to release.
# With --apply it also bumps Cargo.toml, Cargo.lock and CHANGELOG.md (the
# "## Unreleased" section becomes "## vX.Y.Z - date"; an empty one is filled
# from the commit subjects, since the release notes come from it).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

last=$(git describe --tags --abbrev=0 --match 'v[0-9]*' 2>/dev/null || true)
range=${last:+$last..}HEAD
subjects=$(git log --no-merges --format=%s "$range")
bodies=$(git log --no-merges --format=%B "$range")
releasable=$(grep -vE '^(ci|docs|readme|chore|test|release)(\([^)]*\))?:' <<<"$subjects" | grep . || true)

level="none"
if grep -qE '^[a-z-]+(\([^)]*\))?!:' <<<"$releasable" || grep -q '^BREAKING CHANGE' <<<"$bodies"; then
    level="major"
elif grep -qE '^feat(\([^)]*\))?:' <<<"$releasable"; then
    level="minor"
elif [ -n "$releasable" ]; then
    level="patch"
fi
[ "$level" = none ] && exit 0

base=${last#v}
[ -n "$base" ] || base=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
IFS=. read -r major minor patch <<<"$base"
case $level in
    major) if [ "$major" = 0 ]; then minor=$((minor + 1)); patch=0; else major=$((major + 1)); minor=0; patch=0; fi ;;
    minor) minor=$((minor + 1)); patch=0 ;;
    patch) patch=$((patch + 1)) ;;
esac
new="$major.$minor.$patch"
echo "v$new"

[ "${1:-}" = --apply ] || exit 0

sed -i "0,/^version = \".*\"/s//version = \"$new\"/" Cargo.toml
awk -v v="$new" 'prev == "name = \"cleaner\"" && /^version = / { $0 = "version = \"" v "\"" } { print; prev = $0 }' \
    Cargo.lock >Cargo.lock.new && mv Cargo.lock.new Cargo.lock

NOTES="- ${releasable//$'\n'/$'\n- '}" HEAD_LINE="## v$new - $(date -u +%F)" awk '
    !done && $0 == "## Unreleased" { print; print ""; print ENVIRON["HEAD_LINE"]; inside = 1; done = 1; next }
    inside && /^## / { if (!content) print ENVIRON["NOTES"] "\n"; inside = 0 }
    inside && /[^[:space:]]/ { content = 1 }
    { print }
    END { if (inside && !content) print ENVIRON["NOTES"] }
' CHANGELOG.md >CHANGELOG.md.new && mv CHANGELOG.md.new CHANGELOG.md
grep -q "^## v$new - " CHANGELOG.md || { echo "CHANGELOG.md has no '## Unreleased' heading" >&2; exit 1; }
