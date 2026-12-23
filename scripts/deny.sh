#!/usr/bin/env bash
# cargo-deny gate: advisories (RustSec), licenses, bans (duplicates, TLS stack), sources; policy in deny.toml.
# A step of scripts/check.sh ("== cargo deny").
#   bash scripts/deny.sh            refresh the RustSec database (network) and check everything
#   bash scripts/deny.sh --offline  check against the cached database only (no network)
#   bash scripts/deny.sh --auto     what check.sh uses: offline when the cached database is younger than
#                                   NAPARNIK_DENY_DB_DAYS days (default 7), otherwise refresh it first; skipped
#                                   visibly where there is no cargo; a clear error when cargo-deny is missing
# Install once: cargo install cargo-deny --locked   (checked with 0.22.3)
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
[ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
db_dir="${CARGO_HOME:-$HOME/.cargo}/advisory-dbs"
max_days="${NAPARNIK_DENY_DB_DAYS:-7}"
stamp="$db_dir/.naparnik-fetched"

mode=online
case "${1:-}" in
    "") ;;
    --offline) mode=offline ;;
    --auto) mode=auto ;;
    *) echo "usage: deny.sh [--offline | --auto]" >&2; exit 2 ;;
esac

if ! command -v cargo >/dev/null 2>&1; then
    if [[ "$mode" == auto ]]; then
        echo "skipped: cargo deny: no cargo on this machine (CI runs it)"
        exit 0
    fi
    echo "error: cargo not found" >&2
    exit 1
fi
if ! cargo deny --version >/dev/null 2>&1; then
    echo "error: cargo-deny is not installed on $(hostname): run  cargo install cargo-deny --locked" >&2
    exit 1
fi

args=()
if [[ "$mode" == offline ]]; then
    args=(--offline)
elif [[ "$mode" == auto ]]; then
    # A fresh cached database: this script's stamp of the last successful fetch is younger than max_days.
    if [[ -n "$(find "$stamp" -newermt "$max_days days ago" -print 2>/dev/null)" ]]; then
        args=(--offline)
        echo "cargo deny: cached RustSec database (younger than $max_days days), offline"
    else
        echo "cargo deny: RustSec database missing or older than $max_days days, fetching it"
    fi
fi

cd "$ROOT"
cargo deny --workspace ${args[@]+"${args[@]}"} check
# Reached only on success (set -e): remember when the database was last fetched.
if [[ ${#args[@]} -eq 0 ]] && [[ -d "$db_dir" ]]; then
    touch "$stamp"
fi
