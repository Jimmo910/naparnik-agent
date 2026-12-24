# Rules for contributors, people and agents

naparnik is a terminal coding agent for the 1C:Naparnik API: a Rust workspace (`crates/`) for Windows,
Linux and macOS. It is an independent project; the company "1C" does not support it. Start with
`README.md`, `docs/ARCHITECTURE.md` and `docs/QUALITY-GATES.md`. How to report a bug or send a pull
request: `CONTRIBUTING.md`.

## Build and check

You need Rust (rustup installs the version of `rust-toolchain.toml`), Python 3.11+ and `cargo-deny`
(`cargo install cargo-deny --locked`). On Linux the command sandbox needs `bubblewrap`.

- `cargo build` builds the program.
- `bash scripts/check.sh` runs all checks: self-check, git guard, `cargo fmt --check`,
  `clippy -D warnings`, `cargo deny` and the tests. `--windows` adds `cargo check` for
  `x86_64-pc-windows-gnu` (needs the target and MinGW-w64).
- `bash scripts/selfcheck.sh` and `scripts/git-guard.sh` only read files and are quick.
- `bash scripts/pty-smoke.sh` runs the full-screen interface in a pseudo-terminal (Linux, macOS).

The tests talk to mock servers only. They need no API key and never call the real service.

## Test data: synthetic only

- Every file under a `fixtures` directory is invented: no recording of the real service, no ITS or
  other third-party text. The demo 1C configuration `crates/naparnik-testkit/fixtures/onec/` is
  invented too; it is only exempt from the UUID pattern and the manifest below, because its UUIDs are
  ids of 1C metadata.
- Recordings of the real service (SSE streams, exchange traces, `naparnik exec --json` output,
  session journals) go only to the ignored `recordings/` directory at the repository root, or outside
  the repository, and never into git. The program writes exchanges only to session journals in its
  data directory (`NAPARNIK_DATA_DIR`, outside the repository by default); do not point that variable
  into the repository (`sessions/**/*.jsonl` is ignored as a safety net).
- To add or change a fixture: invent the data in the service's format with the synthetic patterns:
  UUIDs `00000000-0000-4xxx-8xxx-xxxxxxxxxxxx`, tool call ids `chatcmpl-tool-0000` + 12 hex digits,
  hosts `example.com`, `example.org` or `*.invalid`, your own texts. Then run
  `scripts/git-guard.sh --update-manifest` (it refuses while a fixture looks like a real recording)
  and `scripts/git-guard.sh`. The manifest `crates/naparnik-api/tests/fixtures/SYNTHETIC.sha256`
  lists every fixture with its hash.

## No secrets, internal addresses or local paths

- No API keys, tokens, passwords, private keys or `.env` files in the tree; tests use obviously fake
  values. No internal IP addresses or host names, no absolute paths of a developer's machine, no
  names of real users.
- `scripts/git-guard.sh` checks for secrets (gitleaks), real recordings in fixtures and force-added
  ignored files. It is a step of `scripts/check.sh` and the pre-commit hook.
- Enable the hook once per clone: `git config core.hooksPath .githooks` (needs gitleaks, e.g.
  `brew install gitleaks`). Do not bypass it with `--no-verify`; fix the finding instead.

## Text

- Texts for the screen are Russian and live in `text.rs`. Texts for the model are English and live in
  `model_text.rs`.
- Straight double quotes `"..."` in prose, never guillemets.
- A change of behaviour comes with the change of `README.md` and `docs/ARCHITECTURE.md`.
- A pull request that changes what a user of the program sees or gets adds one new file
  `changes/<section>-<short-name>.md`: what changed for the user, in plain Russian (`CONTRIBUTING.md`,
  "Описание для выпуска"). The release notes are built from these files, and a release without the
  section "Что изменилось" cannot be published. Do not edit or remove the files of past releases,
  except to correct a text.

## Quality gates

`docs/QUALITY-GATES.md` describes every check. The main rules:

- the crate layers and banned dependencies of `scripts/layers.txt`;
- at most 500 production lines in a file and 100 in a function;
- no `unwrap`, `expect` or `panic!` outside tests; `unsafe` only in `naparnik-winsandbox`;
- the lists of exceptions (`scripts/allowlist.txt`, `scripts/layers.txt`, `deny.toml`, `#[expect]`)
  only shrink: a new or larger entry needs a reason a reviewer would accept.

A bug fix comes with a test that fails without the fix. Changes reach `main` only through a pull
request with green CI.
