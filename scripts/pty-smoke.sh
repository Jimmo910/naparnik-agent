#!/usr/bin/env bash
# The pty smoke test of the TUI (Linux and macOS): the real binary in a pseudo-terminal against the
# mock server - crates/naparnik-cli/tests/tui_pty.rs (ignored by default) driving
# scripts/tui-smoke.py. Run by the CI jobs of Linux and macOS after the tests.
#
# The driver needs Python 3 with the `pyte` terminal emulator. The interpreter is, in order:
#   NAPARNIK_PTY_PYTHON          if set;
#   python3                      if it can import pyte;
#   $NAPARNIK_PTY_VENV/bin/python  (default ~/.cache/naparnik/pty-venv), created with
#                                `python3 -m venv` when missing; pip installs the versions of
#                                scripts/pty-requirements.txt and compares their hashes (needs
#                                network once).
set -euo pipefail

cd "$(dirname "$0")/.."

case "$(uname -s)" in
    Linux | Darwin) ;;
    *)
        echo "== pty smoke test: Linux and macOS only, skipped"
        exit 0
        ;;
esac

python="${NAPARNIK_PTY_PYTHON:-}"
if [[ -z "$python" ]]; then
    if python3 -c "import pyte" 2>/dev/null; then
        python="$(command -v python3)"
    else
        venv="${NAPARNIK_PTY_VENV:-$HOME/.cache/naparnik/pty-venv}"
        if ! "$venv/bin/python" -c "import pyte" 2>/dev/null; then
            echo "== creating $venv with pyte"
            python3 -m venv "$venv"
            "$venv/bin/pip" install --quiet --require-hashes --only-binary :all: -r scripts/pty-requirements.txt
        fi
        python="$venv/bin/python"
    fi
fi

locked=()
if [[ "${NAPARNIK_LOCKED:-0}" == "1" ]]; then
    locked=(--locked)
fi

echo "== pty smoke test ($python)"
NAPARNIK_PTY_PYTHON="$python" cargo test -p naparnik-cli --test tui_pty ${locked[@]+"${locked[@]}"} -- --ignored --test-threads=1 --nocapture
echo "== pty smoke test passed"
