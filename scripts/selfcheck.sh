#!/usr/bin/env bash
# Architecture and code-rule self-check of the workspace (docs/QUALITY-GATES.md). Reads files only: no cargo. The
# first step of scripts/check.sh.
# Prints "FINDING: [tag] ..." per finding; ends with "selfcheck: OK" (exit 0) or "selfcheck: N finding(s)" (exit 1).
#
#   bash scripts/selfcheck.sh             check the repository
#   bash scripts/selfcheck.sh --selftest  prove every check fires on a bad fixture and stays quiet on a good one
#                                         (fixtures are generated in a temporary directory)
#   bash scripts/selfcheck.sh --root DIR  check DIR instead of the repository (used by --selftest)
#   bash scripts/selfcheck.sh --report    also list every file and function over the size limits
#
# Checks (helpers run with python3 -I, stdlib only; Python 3.11+ for tomllib):
#   a. [layers]  scripts/layers.txt: every member listed, dependencies only to strictly lower layers or by an
#                allow/allow-dev line, devonly crates only as dev-dependencies              (selfcheck_ws.py)
#   b. [deps]    banned dependencies by flag (noterm, nonet, noexec) and by "ban" lines    (selfcheck_ws.py)
#   c. [size]    production lines per file <= 500, per function <= 100, allowlist only shrinks (selfcheck_rust.py)
#   d. [global]  no new global state (static, thread_local!, LazyLock, OnceLock, OnceCell, lazy_static!, set_var,
#                remove_var) outside scripts/allowlist.txt                                   (selfcheck_rust.py)
#   e. [env] [clock]  std::env::var* reads, SystemTime::now / Instant::now only in allowlisted files (selfcheck_rust.py)
#   f. [quotes]  no guillemets in tracked and untracked-not-ignored text files            (selfcheck_text.py)
#   g. [panic]   no unwrap()/expect(/panic!/todo!/unimplemented!/dbg! in production code   (selfcheck_rust.py; clippy
#                denies the same lints)
#   h. [ru]      Russian string literals in production code only in text.rs modules or allowlisted files
#   i. [model-text] no Cyrillic in model_text.rs modules (texts sent to the model) except "model-ru" words
#   j. [changes] files of changes/ (texts for the release notes): name, section, list items, straight double quotes
#                                                                                           (release_changes.py check)
#   [line-output] no direct print or write to stdout or stderr in the line dialogue
#   flags of scripts/layers.txt on sources: [unsafe] noUnsafe or unsafeFfi, [noexec] noexec, [pure-ui] pure-ui:<dir>
#   [allow]      a malformed entry of scripts/allowlist.txt
# cargo-deny is not part of this script (it needs cargo): scripts/check.sh runs it as its own step (scripts/deny.sh).
set -uo pipefail

SELF_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
ROOT=$(cd "$SELF_DIR/.." && pwd)
SELFTEST=0
REPORT=()
while [ $# -gt 0 ]; do
  case $1 in
    --selftest) SELFTEST=1 ;;
    --report) REPORT=(--report) ;;
    --root) shift; ROOT=$(cd "$1" && pwd) ;;
    *) echo "usage: selfcheck.sh [--selftest] [--report] [--root DIR]" >&2; exit 2 ;;
  esac
  shift
done

FINDINGS=0
finding() { echo "FINDING: $*"; FINDINGS=$((FINDINGS + 1)); }

# relay <script> [args...]: run a helper in ROOT, relay its FINDING lines (counted) and echo its other lines.
# A helper that exits non-zero crashed: that is a finding too, so a broken helper never passes silently.
relay() {
  local script=$1 out rc line
  shift
  out=$(cd "$ROOT" && python3 -I "$SELF_DIR/$script" "$@" 2>&1); rc=$?
  if [[ $rc -ne 0 ]]; then
    finding "[$script] helper crashed (exit $rc): $out"
    return
  fi
  while IFS= read -r line; do
    case $line in
      "FINDING: "*) finding "${line#FINDING: }" ;;
      ?*) echo "$line" ;;
    esac
  done <<<"$out"
}

run_checks() {
  if ! command -v python3 >/dev/null 2>&1; then finding "[selfcheck] python3 not found"; return; fi
  if ! python3 -c 'import sys; sys.exit(0 if sys.version_info >= (3, 11) else 1)'; then
    finding "[selfcheck] python3 >= 3.11 is needed (tomllib); found $(python3 --version 2>&1)"; return
  fi
  relay selfcheck_ws.py
  relay selfcheck_rust.py ${REPORT[@]+"${REPORT[@]}"}
  relay selfcheck_text.py
  relay release_changes.py check
}

# ---------------------------------------------------------------- selftest
ST_FAILED=0
ST_PASSED=0
ST_TMP=""
SELF="$SELF_DIR/selfcheck.sh"

# expect <fire|quiet> <tag> <case name> <dir>: fire = a FINDING with [tag] appears; quiet = none.
expect() {
  local mode=$1 tag=$2 name=$3 d=$4 out hits
  out=$(bash "$SELF" --root "$d" 2>&1)
  hits=$(printf '%s\n' "$out" | grep -c "^FINDING: \[$tag\]")
  if { [ "$mode" = fire ] && [ "$hits" -gt 0 ]; } || { [ "$mode" = quiet ] && [ "$hits" -eq 0 ]; }; then
    echo "PASS $mode  [$tag] $name"; ST_PASSED=$((ST_PASSED + 1))
  else
    echo "FAIL $mode  [$tag] $name"; printf '%s\n' "$out" | sed 's/^/    /'; ST_FAILED=$((ST_FAILED + 1))
  fi
  # A crashed helper is never a pass, whatever the mode.
  if printf '%s\n' "$out" | grep -q 'helper crashed'; then
    echo "FAIL crash  [$tag] $name"; printf '%s\n' "$out" | sed 's/^/    /'; ST_FAILED=$((ST_FAILED + 1))
  fi
}

# fixture <name>: a clean two-crate workspace: "lo" (layer 0, every flag) and "hi" (layer 1, the program, depends on
# lo). Prints its path. Every check is quiet on it.
fixture() {
  local d="$ST_TMP/$1"
  mkdir -p "$d/scripts" "$d/crates/lo/src" "$d/crates/hi/src"
  printf '[workspace]\nresolver = "3"\nmembers = ["crates/*"]\n\n[workspace.dependencies]\ntokio = { version = "1", default-features = false }\n' >"$d/Cargo.toml"
  printf '[package]\nname = "lo"\nversion = "0.1.0"\nedition = "2024"\n\n[lints]\nworkspace = true\n\n[dependencies]\ntokio = { workspace = true, features = ["time"] }\n' >"$d/crates/lo/Cargo.toml"
  printf '[package]\nname = "hi"\nversion = "0.1.0"\nedition = "2024"\n\n[lints]\nworkspace = true\n\n[dependencies]\nlo = { path = "../lo" }\nanyhow = "1"\n' >"$d/crates/hi/Cargo.toml"
  printf 'lo 0 noUnsafe noterm nonet noexec pure-ui:src/app\nhi 1 noUnsafe program\nban lib anyhow  # libraries use thiserror\n' >"$d/scripts/layers.txt"
  printf '# empty\n' >"$d/scripts/allowlist.txt"
  printf '//! Lower crate.\npub fn f() -> u8 {\n    1\n}\n' >"$d/crates/lo/src/lib.rs"
  printf 'fn main() {\n    println!("{}", lo::f());\n}\n' >"$d/crates/hi/src/main.rs"
  echo "$d"
}

# lines <n> <text>: n lines of text.
lines() { local i; for ((i = 0; i < $1; i++)); do printf '%s\n' "$2"; done; }

# fnfile <n>: a lib.rs with one function of n lines from the line of its "{" to its "}".
fnfile() { printf 'pub fn long() -> u32 {\n    let mut x = 0;\n'; lines $(($1 - 4)) '    x += 1;'; printf '    x\n}\n'; }

selftest() {
  ST_TMP=$(mktemp -d "${TMPDIR:-/tmp}/selfcheck.XXXXXX")
  echo "selftest dir: $ST_TMP"
  local d

  d=$(fixture clean)
  for tag in layers deps size global env clock panic ru model-text unsafe noexec pure-ui line-output quotes changes allow; do
    expect quiet "$tag" "clean fixture" "$d"
  done

  # a. layers
  d=$(fixture l_unlisted); printf 'lo 0\n' >"$d/scripts/layers.txt"; expect fire layers "member not listed" "$d"
  d=$(fixture l_missing); printf 'ghost 2\n' >>"$d/scripts/layers.txt"; expect fire layers "listed crate does not exist" "$d"
  d=$(fixture l_up); printf 'hi = { path = "../hi" }\n' >>"$d/crates/lo/Cargo.toml"; expect fire layers "dependency upward" "$d"
  d=$(fixture l_same); sed -i.bak 's/^hi 1/hi 0/' "$d/scripts/layers.txt"; expect fire layers "dependency within one layer" "$d"
  d=$(fixture l_allow); sed -i.bak 's/^hi 1/hi 0/' "$d/scripts/layers.txt"; printf 'allow hi lo shared types\n' >>"$d/scripts/layers.txt"
  expect quiet layers "same layer with an allow line" "$d"
  d=$(fixture l_dev); printf '\n[dev-dependencies]\nhi = { path = "../hi" }\n' >>"$d/crates/lo/Cargo.toml"; expect fire layers "dev-dependency upward" "$d"
  d=$(fixture l_devok); printf '\n[dev-dependencies]\nhi = { path = "../hi" }\n' >>"$d/crates/lo/Cargo.toml"
  printf 'allow-dev lo hi test helpers\n' >>"$d/scripts/layers.txt"; expect quiet layers "dev-dependency upward with allow-dev" "$d"
  d=$(fixture l_devonly); sed -i.bak 's/^lo 0 /lo 0 devonly /' "$d/scripts/layers.txt"; expect fire layers "devonly crate as a normal dependency" "$d"
  d=$(fixture l_noreason); printf 'allow hi lo\n' >>"$d/scripts/layers.txt"; expect fire layers "allow line without a reason" "$d"
  d=$(fixture l_flag); sed -i.bak 's/^hi 1 /hi 1 bogus /' "$d/scripts/layers.txt"; expect fire layers "unknown flag" "$d"

  # b. deps
  d=$(fixture d_term); printf 'clap = "4"\n' >>"$d/crates/lo/Cargo.toml"; expect fire deps "noterm crate depends on clap" "$d"
  d=$(fixture d_net); printf 'reqwest = "0.12"\n' >>"$d/crates/lo/Cargo.toml"; expect fire deps "nonet crate depends on reqwest" "$d"
  d=$(fixture d_exec); printf 'process-wrap = "11"\n' >>"$d/crates/lo/Cargo.toml"; expect fire deps "noexec crate depends on process-wrap" "$d"
  d=$(fixture d_tokio); sed -i.bak 's/"time"/"time", "process"/' "$d/crates/lo/Cargo.toml"; expect fire deps "noexec crate enables tokio process" "$d"
  d=$(fixture d_tokionet); printf '[workspace]\nmembers = ["crates/*"]\n\n[workspace.dependencies]\ntokio = { version = "1", features = ["net"] }\n' >"$d/Cargo.toml"
  expect fire deps "nonet crate inherits tokio net from the workspace" "$d"
  d=$(fixture d_ban); printf 'anyhow = "1"\n' >>"$d/crates/lo/Cargo.toml"; expect fire deps "ban lib anyhow in a library" "$d"
  d=$(fixture d_target); printf '\n[target."cfg(unix)".dependencies]\ncrossterm = "0.29"\n' >>"$d/crates/lo/Cargo.toml"; expect fire deps "target-specific banned dependency" "$d"
  d=$(fixture d_rename); printf 'cli = { package = "clap", version = "4" }\n' >>"$d/crates/lo/Cargo.toml"; expect fire deps "renamed banned dependency" "$d"
  d=$(fixture d_dev); printf '\n[dev-dependencies]\nclap = "4"\nanyhow = "1"\n' >>"$d/crates/lo/Cargo.toml"; expect quiet deps "banned crates as dev-dependencies" "$d"

  # c. size
  d=$(fixture s_file); { printf '//! Big.\n'; lines 501 'pub const A: u8 = 1;'; } >"$d/crates/lo/src/lib.rs"; expect fire size "file with 501 code lines" "$d"
  d=$(fixture s_file_ok); { printf '//! Big.\n'; lines 500 'pub const A: u8 = 1;'; lines 300 '// comment'; lines 50 ''; } >"$d/crates/lo/src/lib.rs"
  expect quiet size "500 code lines plus comments and blank lines" "$d"
  d=$(fixture s_test); { printf '//! Big.\npub const A: u8 = 1;\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() {\n        let s = "}}}";\n'; lines 600 '        assert_eq!(1, 1);'; printf '    }\n}\n'; } >"$d/crates/lo/src/lib.rs"
  expect quiet size "600 lines inside a #[cfg(test)] module with braces in a string" "$d"
  d=$(fixture s_testfile); { printf '//! Big.\n#[cfg(test)]\nmod tests;\n'; } >"$d/crates/lo/src/lib.rs"; lines 600 'const A: u8 = 1;' >"$d/crates/lo/src/tests.rs"
  expect quiet size "a #[cfg(test)] mod tests; file is not production" "$d"
  d=$(fixture s_allow); { printf '//! Big.\n'; lines 600 'pub const A: u8 = 1;'; } >"$d/crates/lo/src/lib.rs"; printf 'file crates/lo/src/lib.rs 600\n' >"$d/scripts/allowlist.txt"
  expect quiet size "allowlisted file at its allowance" "$d"
  d=$(fixture s_grow); { printf '//! Big.\n'; lines 601 'pub const A: u8 = 1;'; } >"$d/crates/lo/src/lib.rs"; printf 'file crates/lo/src/lib.rs 600\n' >"$d/scripts/allowlist.txt"
  expect fire size "allowlisted file grew by one line" "$d"
  d=$(fixture s_slack); { printf '//! Big.\n'; lines 590 'pub const A: u8 = 1;'; } >"$d/crates/lo/src/lib.rs"; printf 'file crates/lo/src/lib.rs 600\n' >"$d/scripts/allowlist.txt"
  expect quiet size "allowlisted file 10 lines below its allowance" "$d"
  d=$(fixture s_shrunk); { printf '//! Big.\n'; lines 589 'pub const A: u8 = 1;'; } >"$d/crates/lo/src/lib.rs"; printf 'file crates/lo/src/lib.rs 600\n' >"$d/scripts/allowlist.txt"
  expect fire size "allowlisted file 11 lines below its allowance (lower it)" "$d"
  d=$(fixture s_under); printf 'file crates/lo/src/lib.rs 600\n' >"$d/scripts/allowlist.txt"; expect fire size "allowlisted file back under the limit (remove it)" "$d"
  d=$(fixture s_gone); printf 'file crates/lo/src/gone.rs 600\nfn crates/lo/src/lib.rs gone 120\n' >"$d/scripts/allowlist.txt"; expect fire size "stale entries" "$d"
  d=$(fixture s_fn); fnfile 101 >"$d/crates/lo/src/lib.rs"; expect fire size "function with 101 lines" "$d"
  d=$(fixture s_fn_ok); fnfile 100 >"$d/crates/lo/src/lib.rs"; expect quiet size "function with 100 lines" "$d"
  d=$(fixture s_fn_allow); fnfile 120 >"$d/crates/lo/src/lib.rs"; printf 'fn crates/lo/src/lib.rs long 120\n' >"$d/scripts/allowlist.txt"
  expect quiet size "allowlisted function at its allowance" "$d"
  d=$(fixture s_fn_grow); fnfile 121 >"$d/crates/lo/src/lib.rs"; printf 'fn crates/lo/src/lib.rs long 120\n' >"$d/scripts/allowlist.txt"
  expect fire size "allowlisted function grew" "$d"
  d=$(fixture s_fn_str); { printf 'pub fn a() -> &'"'"'static str {\n    "{ { {"\n}\n'; fnfile 101 | sed 's/long/b/'; } >"$d/crates/lo/src/lib.rs"
  expect fire size "braces in a string do not hide the next long function" "$d"

  # d. global state
  d=$(fixture g_static); printf 'static N: u8 = 1;\n' >>"$d/crates/lo/src/lib.rs"; expect fire global "static" "$d"
  d=$(fixture g_tl); printf 'thread_local! {\n    static C: u8 = const { 1 };\n}\n' >>"$d/crates/lo/src/lib.rs"; expect fire global "thread_local!" "$d"
  d=$(fixture g_lazy); printf 'pub fn g() {\n    let _ = std::sync::OnceLock::<u8>::new();\n}\n' >>"$d/crates/lo/src/lib.rs"; expect fire global "OnceLock in a function" "$d"
  d=$(fixture g_env); printf 'pub fn g() {\n    std::env::set_var("A", "1");\n}\n' >>"$d/crates/lo/src/lib.rs"; expect fire global "env::set_var" "$d"
  d=$(fixture g_test); printf '#[cfg(test)]\nthread_local! {\n    static C: u8 = const { 1 };\n}\n#[cfg(test)]\nmod tests {\n    static N: u8 = 1;\n}\n' >>"$d/crates/lo/src/lib.rs"
  expect quiet global "global state only in test items" "$d"
  d=$(fixture g_use); printf 'use std::sync::LazyLock as _;\n' >>"$d/crates/lo/src/lib.rs"; expect quiet global "a use line is not state" "$d"
  d=$(fixture g_allow); printf 'static N: u8 = 1;\n' >>"$d/crates/lo/src/lib.rs"; printf 'global crates/lo/src/lib.rs 1 counter\n' >"$d/scripts/allowlist.txt"
  expect quiet global "allowlisted with the exact count" "$d"
  d=$(fixture g_more); printf 'static N: u8 = 1;\nstatic M: u8 = 1;\n' >>"$d/crates/lo/src/lib.rs"; printf 'global crates/lo/src/lib.rs 1 counter\n' >"$d/scripts/allowlist.txt"
  expect fire global "one more than allowlisted" "$d"
  d=$(fixture g_less); printf 'global crates/lo/src/lib.rs 1 counter\n' >"$d/scripts/allowlist.txt"; expect fire global "allowlisted but gone (remove it)" "$d"

  # e. env and clock
  d=$(fixture e_var); printf 'pub fn g() -> bool {\n    std::env::var_os("X").is_some()\n}\n' >>"$d/crates/lo/src/lib.rs"; expect fire env "env::var_os" "$d"
  d=$(fixture e_str); printf '/// Reads std::env::var("X").\npub const S: &str = "std::env::var(";\n// env::var(\n' >>"$d/crates/lo/src/lib.rs"
  expect quiet env "env::var in a string and in comments" "$d"
  d=$(fixture e_allow); printf 'pub fn g() -> bool {\n    std::env::var_os("X").is_some()\n}\n' >>"$d/crates/lo/src/lib.rs"; printf 'env crates/lo/src/lib.rs 1 the settings layer\n' >"$d/scripts/allowlist.txt"
  expect quiet env "allowlisted" "$d"
  d=$(fixture e_noreason); printf 'env crates/lo/src/lib.rs 1\n' >"$d/scripts/allowlist.txt"; expect fire allow "counted entry without a reason" "$d"
  d=$(fixture c_now); printf 'pub fn g() -> std::time::Instant {\n    std::time::Instant::now()\n}\n' >>"$d/crates/lo/src/lib.rs"; expect fire clock "Instant::now" "$d"
  d=$(fixture c_sys); printf 'pub fn g() {\n    let _ = std::time::SystemTime::now();\n}\n' >>"$d/crates/hi/src/main.rs"; expect fire clock "SystemTime::now in the program" "$d"
  d=$(fixture c_test); printf '#[cfg(test)]\nfn t() {\n    let _ = std::time::Instant::now();\n}\n' >>"$d/crates/lo/src/lib.rs"; expect quiet clock "clock in a #[cfg(test)] fn" "$d"
  d=$(fixture c_tests_dir); mkdir -p "$d/crates/lo/tests"; printf '#[test]\nfn t() {\n    let _ = std::time::Instant::now();\n    Some(1).unwrap();\n}\n' >"$d/crates/lo/tests/t.rs"
  expect quiet clock "clock in tests/" "$d"

  # g. panics
  d=$(fixture p_unwrap); printf 'pub fn g() -> u8 {\n    Some(1).unwrap()\n}\n' >>"$d/crates/lo/src/lib.rs"; expect fire panic ".unwrap()" "$d"
  d=$(fixture p_expect); printf 'pub fn g() -> u8 {\n    Some(1).expect("one")\n}\n' >>"$d/crates/hi/src/main.rs"; expect fire panic ".expect( in the program" "$d"
  d=$(fixture p_macro); printf 'pub fn g() {\n    todo!()\n}\n' >>"$d/crates/lo/src/lib.rs"; expect fire panic "todo!" "$d"
  d=$(fixture p_dbg); printf 'pub fn g() -> u8 {\n    dbg!(1)\n}\n' >>"$d/crates/lo/src/lib.rs"; expect fire panic "dbg!" "$d"
  d=$(fixture p_ok); printf 'pub fn g() -> u8 {\n    Some(1).unwrap_or(0)\n}\n/// Never panic!(...) here.\npub const P: &str = "panic!";\n#[cfg(all(test, unix))]\nmod tests {\n    #[test]\n    fn t() {\n        Some(1).unwrap();\n    }\n}\n' >>"$d/crates/lo/src/lib.rs"
  expect quiet panic "unwrap_or, panic! in a doc comment and a string, unwrap in cfg(all(test, unix))" "$d"
  d=$(fixture p_any); printf '#[cfg(any(test, feature = "x"))]\npub fn g() -> u8 {\n    Some(1).unwrap()\n}\n' >>"$d/crates/lo/src/lib.rs"; expect fire panic "cfg(any(test, ...)) is production" "$d"

  # h. Russian literals
  d=$(fixture r_lib); printf 'pub const T: &str = "Привет";\n' >>"$d/crates/lo/src/lib.rs"; expect fire ru "Russian literal in lib.rs" "$d"
  d=$(fixture r_raw); printf 'pub const T: &str = r#"Привет"#;\n' >>"$d/crates/lo/src/lib.rs"; expect fire ru "Russian raw string" "$d"
  d=$(fixture r_text); printf 'pub mod text;\n' >>"$d/crates/lo/src/lib.rs"; printf 'pub const T: &str = "Привет";\n' >"$d/crates/lo/src/text.rs"
  expect quiet ru "Russian literal in text.rs" "$d"
  d=$(fixture r_comment); printf '// Привет\n/* "Привет" */\npub const C: char = '"'"'"'"'"';\n' >>"$d/crates/lo/src/lib.rs"; expect quiet ru "Russian in comments" "$d"
  d=$(fixture r_allow); printf 'pub const T: &[&str] = &["Строка", "Число"];\n' >>"$d/crates/lo/src/lib.rs"; printf 'ru crates/lo/src/lib.rs 2 domain words\n' >"$d/scripts/allowlist.txt"
  expect quiet ru "allowlisted with the exact count of literals" "$d"

  # i. model_text.rs modules
  d=$(fixture m_ok); printf 'pub mod model_text;\n' >>"$d/crates/lo/src/lib.rs"; printf '//! English.\npub const T: &str = "Hello";\n' >"$d/crates/lo/src/model_text.rs"
  expect quiet model-text "English model_text.rs" "$d"; expect quiet ru "English model_text.rs" "$d"
  d=$(fixture m_lit); printf 'pub const T: &str = "Привет";\n' >"$d/crates/lo/src/model_text.rs"; expect fire model-text "Russian literal in model_text.rs" "$d"
  expect quiet ru "model_text.rs is not checked by [ru]" "$d"
  d=$(fixture m_comment); printf '// Привет\npub const T: &str = "Hi";\n' >"$d/crates/lo/src/model_text.rs"; expect fire model-text "Russian comment in model_text.rs" "$d"
  d=$(fixture m_test); printf 'pub const T: &str = "Hi";\n#[cfg(test)]\nmod tests {\n    const R: &str = "Привет";\n}\n' >"$d/crates/lo/src/model_text.rs"
  expect fire model-text "Russian in a test module of model_text.rs" "$d"
  d=$(fixture m_allow); printf 'pub const T: &str = "Kind: Справочник (Catalog)";\n' >"$d/crates/lo/src/model_text.rs"
  printf 'model-ru crates/lo/src/model_text.rs Справочник 1C metadata kind\n' >"$d/scripts/allowlist.txt"; expect quiet model-text "allowlisted 1C term" "$d"
  d=$(fixture m_other); printf 'pub const T: &str = "Справочник, Документ";\n' >"$d/crates/lo/src/model_text.rs"
  printf 'model-ru crates/lo/src/model_text.rs Справочник 1C metadata kind\n' >"$d/scripts/allowlist.txt"; expect fire model-text "a word that is not allowlisted" "$d"
  d=$(fixture m_stale); printf 'pub const T: &str = "Catalog";\n' >"$d/crates/lo/src/model_text.rs"
  printf 'model-ru crates/lo/src/model_text.rs Справочник 1C metadata kind\n' >"$d/scripts/allowlist.txt"; expect fire model-text "allowlisted word no longer used" "$d"
  d=$(fixture m_gone); printf 'model-ru crates/lo/src/model_text.rs Справочник 1C metadata kind\n' >"$d/scripts/allowlist.txt"; expect fire model-text "entry for a missing module" "$d"
  d=$(fixture m_noreason); printf 'pub const T: &str = "Справочник";\n' >"$d/crates/lo/src/model_text.rs"
  printf 'model-ru crates/lo/src/model_text.rs Справочник\n' >"$d/scripts/allowlist.txt"; expect fire allow "model-ru entry without a reason" "$d"

  # flags on sources
  d=$(fixture direct); mkdir -p "$d/crates/hi/src/commands/repl"
  printf 'fn f() { writeln!(\n    &mut std::io::stderr(), "warning"); }\n' >"$d/crates/hi/src/commands/repl/cmd.rs"
  expect fire line-output "direct multiline stderr in a line command" "$d"
  d=$(fixture plain); mkdir -p "$d/crates/hi/src/commands"
  printf 'fn f() { write!(io::stdout(), "text"); }\n' >"$d/crates/hi/src/commands/repl.rs"
  expect fire line-output "direct stdout in the line dialogue" "$d"
  d=$(fixture local_err); mkdir -p "$d/crates/hi/src/commands"
  printf 'fn f() { let mut e = io::stderr(); writeln!(e, "warning"); }\n' >"$d/crates/hi/src/commands/repl.rs"
  expect fire line-output "write to a local stderr" "$d"
  d=$(fixture local_out); mkdir -p "$d/crates/hi/src/commands"
  printf 'fn f() { let mut out = std::io::stdout().lock();\n    out.write_all(b"text"); }\n' >"$d/crates/hi/src/commands/repl.rs"
  expect fire line-output "write to a local stdout lock" "$d"
  d=$(fixture local_writer); mkdir -p "$d/crates/hi/src/commands"
  printf 'fn f() { let out = io::stdout(); let mut out = lines.output(out); writeln!(out, "text"); }\nfn g() { let e = io::stderr(); e.is_terminal(); }\nfn h(e: Writer) { e.write_all(b"text"); }\n' >"$d/crates/hi/src/commands/repl.rs"
  expect quiet line-output "local streams handed to the line writer or checked for a terminal" "$d"
  for module in mcp ancestry session/shutdown; do
    d=$(fixture "notice_$module"); mkdir -p "$d/crates/hi/src/session"
    printf 'fn f() { eprintln!("warning"); }\n' >"$d/crates/hi/src/$module.rs"
    expect fire line-output "direct notice in $module" "$d"
  done
  d=$(fixture wrapped); mkdir -p "$d/crates/hi/src/commands"
  printf 'fn f() { writeln!(lines.output(io::stderr()), "text"); }\n' >"$d/crates/hi/src/commands/repl.rs"
  expect quiet line-output "stderr through the line writer" "$d"
  d=$(fixture u_bad); printf 'pub fn g(p: *const u8) -> u8 {\n    unsafe { *p }\n}\n' >>"$d/crates/lo/src/lib.rs"; expect fire unsafe "unsafe in a noUnsafe crate" "$d"
  d=$(fixture u_ok); sed -i.bak 's/^lo 0 noUnsafe /lo 0 unsafeFfi /' "$d/scripts/layers.txt"
  printf 'pub fn g(p: *const u8) -> u8 {\n    // SAFETY: p is valid.\n    unsafe { *p }\n}\n' >>"$d/crates/lo/src/lib.rs"
  expect quiet unsafe "a commented unsafe block in the unsafeFfi crate" "$d"
  d=$(fixture u_silent); sed -i.bak 's/^lo 0 noUnsafe /lo 0 unsafeFfi /' "$d/scripts/layers.txt"
  printf 'pub fn g(p: *const u8) -> u8 {\n    unsafe { *p }\n}\n' >>"$d/crates/lo/src/lib.rs"; expect fire unsafe "unsafe without a SAFETY comment" "$d"
  d=$(fixture u_two); sed -i.bak 's/noUnsafe/unsafeFfi/' "$d/scripts/layers.txt"; expect fire unsafe "two unsafeFfi crates" "$d"
  d=$(fixture u_none); sed -i.bak 's/^lo 0 noUnsafe /lo 0 /' "$d/scripts/layers.txt"; expect fire unsafe "a crate with neither flag" "$d"
  d=$(fixture u_lints); sed -i.bak 's/^workspace = true$//' "$d/crates/lo/Cargo.toml"; expect fire unsafe "a noUnsafe crate without the workspace lints" "$d"
  d=$(fixture x_bad); printf 'pub fn g() {\n    let _ = std::process::Command::new("ls");\n}\n' >>"$d/crates/lo/src/lib.rs"; expect fire noexec "Command::new in a noexec crate" "$d"
  d=$(fixture x_ok); printf 'pub fn g() {\n    let _ = std::process::Command::new("ls");\n}\n' >>"$d/crates/hi/src/main.rs"; expect quiet noexec "Command::new in a crate without the flag" "$d"
  d=$(fixture ui_bad); mkdir -p "$d/crates/lo/src/app"; printf 'pub mod app;\n' >>"$d/crates/lo/src/lib.rs"; printf 'pub fn g() {\n    let _ = std::fs::read("x");\n}\n' >"$d/crates/lo/src/app.rs"
  printf 'pub fn h() {}\n' >"$d/crates/lo/src/app/mod.rs"; printf 'pub fn g() -> bool {\n    std::fs::metadata("x").is_ok()\n}\n' >"$d/crates/lo/src/app/state.rs"
  expect fire pure-ui "std::fs in the pure state machine" "$d"
  d=$(fixture ui_ok); mkdir -p "$d/crates/lo/src/app"; printf 'use crossterm::event::KeyCode;\npub fn g(now: std::time::Instant) -> std::time::Instant {\n    now\n}\n' >"$d/crates/lo/src/app/state.rs"
  printf 'pub fn g() -> bool {\n    std::fs::metadata("x").is_ok()\n}\n' >"$d/crates/lo/src/host.rs"
  expect quiet pure-ui "crossterm event types and an Instant parameter in app/, std::fs outside" "$d"

  # f. quotes
  d=$(fixture q_bad); printf 'text \xc2\xab quoted \xc2\xbb\n' >"$d/notes.md"; expect fire quotes "guillemets in a text file" "$d"
  d=$(fixture q_fixture); mkdir -p "$d/crates/lo/tests/fixtures"; printf 'data: \xc2\xabx\xc2\xbb\n' >"$d/crates/lo/tests/fixtures/sse.txt"
  expect quiet quotes "guillemets in a synthetic fixture" "$d"

  # j. descriptions of changes for the release notes
  d=$(fixture n_ok); mkdir "$d/changes"; printf -- '- Первое: "так". (#1, #2)\n- Второе,\n  в две строки. (#3)\n' >"$d/changes/new-two-items.md"
  expect quiet changes "two items, one of two lines" "$d"
  d=$(fixture n_section); mkdir "$d/changes"; printf -- '- Текст. (#1)\n' >"$d/changes/feature-x.md"; expect fire changes "unknown section" "$d"
  d=$(fixture n_name); mkdir "$d/changes"; printf -- '- Текст. (#1)\n' >"$d/changes/fix-Big_name.md"; expect fire changes "capital letter and underscore in the name" "$d"
  d=$(fixture n_folder); mkdir -p "$d/changes/old"; printf -- '- Текст. (#1)\n' >"$d/changes/old/fix-x.md"; expect fire changes "file in a subfolder" "$d"
  d=$(fixture n_empty); mkdir "$d/changes"; printf '\n' >"$d/changes/fix-x.md"; expect fire changes "empty file" "$d"
  d=$(fixture n_prose); mkdir "$d/changes"; printf -- '- Текст. (#1)\nПросто строка.\n' >"$d/changes/fix-x.md"; expect fire changes "line outside of the list" "$d"
  d=$(fixture n_head); mkdir "$d/changes"; printf '  продолжение без пункта\n' >"$d/changes/fix-x.md"; expect fire changes "continuation without an item" "$d"
  d=$(fixture n_quotes); mkdir "$d/changes"; printf -- '- \xe2\x80\x9cТекст\xe2\x80\x9d. (#1)\n' >"$d/changes/fix-x.md"; expect fire changes "curly quotes" "$d"

  # allowlist syntax
  d=$(fixture a_bad); printf 'file crates/lo/src/lib.rs many\n' >"$d/scripts/allowlist.txt"; expect fire allow "malformed number" "$d"

  echo "selftest: $ST_PASSED passed, $ST_FAILED failed"
  # Fixtures go to the Trash where there is one (the Mac); elsewhere the directory stays for inspection (set TMPDIR to a
  # directory you clean up yourself).
  if [ "$ST_FAILED" -eq 0 ] && command -v trash >/dev/null 2>&1; then trash "$ST_TMP"; else echo "selftest fixtures kept in $ST_TMP"; fi
  if [ "$ST_FAILED" -eq 0 ]; then echo "selftest: OK"; else echo "selftest: FAILED"; exit 1; fi
}

if [ "$SELFTEST" = 1 ]; then selftest; exit 0; fi

run_checks
if [ "$FINDINGS" -eq 0 ]; then
  echo "selfcheck: OK"
else
  echo "selfcheck: $FINDINGS finding(s)"
  exit 1
fi
