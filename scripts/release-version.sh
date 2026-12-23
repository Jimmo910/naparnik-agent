#!/usr/bin/env bash
# Prints the version of a release build of the checked out commit (.github/workflows/release.yml).
#   bash scripts/release-version.sh
# <major>.<minor>.N: the first two numbers come from [workspace.package] of Cargo.toml (<major>.<minor>.0-dev there,
# which a plain cargo build shows); N is the number of commits in the history of the commit (`git rev-list --count`).
# A commit counts itself and all its ancestors, so every next state of main has a larger N, and the same commit always
# has the same one. Two parallel branches can reach the same N, so only a commit that main itself went through (the
# first-parent line of origin/main as last fetched) gets the plain version; any other one is
# <major>.<minor>.N-dev.g<commit>. A shallow clone is refused: it has no full history to count.
set -euo pipefail

cd "$(dirname "$0")/.."
base="$(awk '/^\[workspace.package\]/ {p = 1; next} /^\[/ {p = 0}
    p && /^version *=/ {gsub(/.*= *"|".*/, ""); print; exit}' Cargo.toml)"
[[ "$base" =~ ^([0-9]+\.[0-9]+)\.0-dev$ ]] || {
    echo "the version in [workspace.package] of Cargo.toml must be <major>.<minor>.0-dev, not \"$base\"" >&2
    exit 1
}
series="${BASH_REMATCH[1]}"
if [[ "$(git rev-parse --is-shallow-repository)" != "false" ]]; then
    echo "a shallow clone has no full history to count the version from: git fetch --unshallow" >&2
    exit 1
fi
commit="$(git rev-parse HEAD)"
version="$series.$(git rev-list --count "$commit")"
# No `grep -q`: it would end first and rev-list would fail on the closed pipe (pipefail).
if ! git rev-list --first-parent refs/remotes/origin/main 2> /dev/null | grep -xF "$commit" > /dev/null; then
    version="$version-dev.g$(git rev-parse --short "$commit")"
    echo "warning: not a commit of origin/main (as last fetched): not a release version" >&2
fi
echo "$version"
