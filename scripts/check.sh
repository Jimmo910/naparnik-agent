#!/usr/bin/env bash
# Full check: architecture self-check, git guard, formatting, strict clippy, cargo-deny, tests; with --windows also
# `cargo check` for Windows (GNU). The CI jobs of .github/workflows/ci.yml run its two parts (docs/QUALITY-GATES.md,
# section "CI").
# SonarQube is not part of it: scripts/sonar.sh runs that scan separately.
#   bash scripts/check.sh [--windows]                     everything (both parts below, in this order)
#   bash scripts/check.sh --part quality                  selfcheck, git-guard and its self-test, the self-test of
#                                                         sonar.sh, the release package lists (notices/graphs) and
#                                                         their self-test, the self-test of the release scripts,
#                                                         cargo fmt --check, clippy -D warnings, cargo deny
#   bash scripts/check.sh --part build-test [--windows]   cargo check -p naparnik-cli, cargo test --workspace and, with
#                                                         --windows, cargo check for x86_64-pc-windows-gnu
#   NAPARNIK_LOCKED=1   pass --locked to cargo (CI)
#   CARGO_BUILD_JOBS=N  limit parallel jobs (read by cargo itself)
# Exit: 0 passed, 1 a check failed, 2 bad arguments.
set -euo pipefail

cd "$(dirname "$0")/.."

usage="usage: check.sh [--part quality|build-test] [--windows]"
windows=0
part=all
while [[ $# -gt 0 ]]; do
    case "$1" in
        --windows) windows=1 ;;
        --part)
            shift
            case "${1:-}" in
                quality | build-test) part="$1" ;;
                *) echo "--part needs quality or build-test; $usage" >&2; exit 2 ;;
            esac
            ;;
        *) echo "unknown argument: $1; $usage" >&2; exit 2 ;;
    esac
    shift
done
if [[ "$part" == quality && "$windows" == 1 ]]; then
    echo "--windows belongs to the build-test part, not to --part quality; $usage" >&2
    exit 2
fi

locked=()
if [[ "${NAPARNIK_LOCKED:-0}" == "1" ]]; then
    locked=(--locked)
fi

guard=0

# Part "quality": reads files and runs the static cargo tools; no test binaries are built.
quality() {
    # First and fast: reads files only (layers, sizes, global state, ...; scripts/selfcheck.sh).
    echo "== selfcheck"
    bash scripts/selfcheck.sh

    # Secrets and recordings of the real service (scripts/git-guard.sh; gitleaks is optional here,
    # NAPARNIK_REQUIRE_GITLEAKS=1 requires it), then its own script tests. Reads files only; a failure is reported at
    # the end, so that one run still shows the state of every other step.
    echo "== git-guard"
    bash scripts/git-guard.sh --check || guard=$?
    echo "== git-guard self-test"
    bash scripts/tests/git_guard_test.sh || guard=1

    # The settings scripts/sonar.sh requires and the scanner's arguments (no scanner, no network).
    echo "== sonar.sh self-test"
    bash scripts/tests/sonar_test.sh

    # The reviewed package lists of a release (notices/graphs) against `cargo tree`: names, versions, features; no
    # build. Before the release scripts self-test: that one stops at stale notice inputs without naming the package.
    echo "== release package lists self-test"
    python3 -I scripts/tests/notice_graphs_test.py
    echo "== release package lists (notices/graphs against cargo tree)"
    python3 -I scripts/notice_graphs.py

    # Version, build, packing and notices of a release, with fake compilers.
    echo "== release scripts self-test"
    bash scripts/tests/release_test.sh

    echo "== cargo fmt --check"
    cargo fmt --all --check

    echo "== cargo clippy"
    cargo clippy --workspace --all-targets "${locked[@]}" -- -D warnings

    # Advisories, licenses, duplicate versions, sources (deny.toml); offline against a RustSec database fetched within
    # the last 7 days, otherwise it is fetched first.
    echo "== cargo deny"
    bash scripts/deny.sh --auto
}

# Part "build-test": builds and runs the tests.
build_test() {
    # The program alone, as a release build sees it: without the features that the test crates turn on
    # in shared dependencies (a workspace build unifies them and hides a missing feature).
    echo "== cargo check -p naparnik-cli (the program alone)"
    cargo check -p naparnik-cli "${locked[@]}"

    echo "== cargo test"
    cargo test --workspace --no-fail-fast "${locked[@]}"

    if [[ "$windows" == "1" ]]; then
        echo "== cargo check (x86_64-pc-windows-gnu)"
        cargo check --workspace --all-targets --target x86_64-pc-windows-gnu "${locked[@]}"
    fi
}

if [[ "$part" != build-test ]]; then
    quality
fi
if [[ "$part" != quality ]]; then
    build_test
fi

if [[ "$guard" != "0" ]]; then
    echo "== git-guard FAILED (see its findings above); every other step passed"
    exit 1
fi

if [[ "$part" == all ]]; then
    echo "== all checks passed"
else
    echo "== all checks of the part $part passed"
fi
