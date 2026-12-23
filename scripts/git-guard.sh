#!/usr/bin/env bash
# Keeps real recordings of the 1C:Naparnik service and secrets out of git (AGENTS.md,
# docs/QUALITY-GATES.md "git-guard"). Reads files only: runs by hand, in the pre-commit hook and in
# scripts/check.sh.
#
#   scripts/git-guard.sh                    check mode: the files `git add -A` would commit (outside a
#   scripts/git-guard.sh --check            git checkout: every file but .git/ and target/)
#   scripts/git-guard.sh --hook             pre-commit mode (.githooks/pre-commit): the index, and gitleaks
#                                           over the staged diff
#   scripts/git-guard.sh --update-manifest  write crates/naparnik-api/tests/fixtures/SYNTHETIC.sha256 from
#                                           the fixture files of the tree; refuses while any of them shows
#                                           signs of a real recording
#   --root DIR                              check DIR instead of this repository (the self-test)
#
# Checks (scripts/git_guard.py): gitleaks, values redacted [gitleaks]; every file of a fixtures directory
# listed with its SHA-256 in the synthetic manifest [fixtures]; in fixture files a UUID outside
# 00000000-0000-4xxx-8xxx-xxxxxxxxxxxx or a *.1c.ai / *.1c.ru host [recording]; in every text file a
# chatcmpl-tool- id not starting with 0000 [call-id]; a tracked file that .gitignore ignores [ignored].
#
#   NAPARNIK_GITLEAKS=PATH            the gitleaks binary (default: gitleaks on PATH, then Homebrew's)
#   NAPARNIK_REQUIRE_GITLEAKS=1       check mode fails without gitleaks (hook mode always does)
# Exit: 0 clean, 1 findings, 2 cannot run (no python3, no gitleaks in hook mode, bad arguments).
set -uo pipefail

self_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$self_dir/.." && pwd)"
mode=check
while [[ $# -gt 0 ]]; do
    case "$1" in
        --check) mode=check ;;
        --hook) mode=hook ;;
        --update-manifest) mode=update-manifest ;;
        --root)
            shift
            root="$(cd "${1:-}" 2> /dev/null && pwd)" || { echo "git-guard: --root needs a directory" >&2; exit 2; }
            ;;
        *)
            echo "usage: git-guard.sh [--check | --hook | --update-manifest] [--root DIR]" >&2
            exit 2
            ;;
    esac
    shift
done

if ! command -v python3 > /dev/null 2>&1; then
    echo "git-guard: python3 not found" >&2
    exit 2
fi

# find_gitleaks: prints the gitleaks binary, or nothing.
find_gitleaks() {
    if [[ -n "${NAPARNIK_GITLEAKS:-}" ]]; then
        [[ -x "$NAPARNIK_GITLEAKS" ]] && echo "$NAPARNIK_GITLEAKS"
        return 0
    fi
    local g
    g="$(command -v gitleaks 2> /dev/null)" && { echo "$g"; return 0; }
    for g in /opt/homebrew/bin/gitleaks /usr/local/bin/gitleaks; do
        [[ -x "$g" ]] && { echo "$g"; return 0; }
    done
    return 0
}

gitleaks=""
if [[ "$mode" != update-manifest ]]; then
    gitleaks="$(find_gitleaks)"
    if [[ -z "$gitleaks" ]]; then
        if [[ "$mode" == hook || "${NAPARNIK_REQUIRE_GITLEAKS:-0}" == 1 ]]; then
            echo "git-guard: gitleaks not found (install it, e.g. brew install gitleaks, or set NAPARNIK_GITLEAKS)" >&2
            exit 2
        fi
        echo "git-guard: WARNING: gitleaks not found, the secret scan is skipped (NAPARNIK_REQUIRE_GITLEAKS=1 makes this an error)"
    fi
fi

exec python3 -I "$self_dir/git_guard.py" "$mode" "$root" "$gitleaks"
