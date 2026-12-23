#!/usr/bin/env python3
"""Helper of scripts/git-guard.sh (python3 -I, stdlib only; see that script for the modes).

Keeps real data of the 1C:Naparnik service and secrets out of git:
  [gitleaks]   gitleaks over what is committed (hook: the staged diff) or the tree (check), values redacted
  [fixtures]   every file of a fixtures directory is listed with its SHA-256 in the synthetic manifest
  [recording]  signs of a real recording in fixture files: a UUID outside the synthetic pattern, a host of
               the real service or of its documentation (*.1c.ai, *.1c.ru)
  [call-id]    a chatcmpl-tool- id that does not start with 0000, in any text file
  [ignored]    a tracked file that .gitignore ignores (force-added)
Findings name the file and line, never the value. Exit: 0 clean, 1 findings, 2 cannot run."""
import bisect
import hashlib
import json
import os
import re
import subprocess
import sys

MANIFEST = "crates/naparnik-api/tests/fixtures/SYNTHETIC.sha256"
GITLEAKS_CONFIG = ".gitleaks.toml"
# Directories named "fixtures" that hold no recordings of the service, each with the reason.
EXEMPT = {
    # The demo 1C configuration (vendor "Пример", configuration "ДемоКонфигурация"): invented metadata of
    # the 1C tools tests; its UUIDs are 1C metadata ids, not service ids.
    "crates/naparnik-testkit/fixtures/onec/",
}
MANIFEST_HEADER = (
    "# Synthetic test fixtures: every file listed here is synthetic, made up by hand in the shape of the\n"
    "# service's answers. No recording of the real service. Checked by scripts/git-guard.sh; after a\n"
    "# deliberate change run: scripts/git-guard.sh --update-manifest (AGENTS.md).\n"
)

HEX = "0-9A-Fa-f"
UUID_RE = re.compile(rf"(?<![{HEX}])[{HEX}]{{8}}-[{HEX}]{{4}}-[{HEX}]{{4}}-[{HEX}]{{4}}-[{HEX}]{{12}}(?![{HEX}])")
SYNTHETIC_UUID_RE = re.compile(r"00000000-0000-4[0-9a-f]{3}-8[0-9a-f]{3}-[0-9a-f]{12}")
CALL_ID_RE = re.compile(r"chatcmpl-tool-([A-Za-z0-9]+)")
HOST_RE = re.compile(r"(?<![A-Za-z0-9.-])(?:[A-Za-z0-9-]+\.)*1c\.(?:ai|ru)(?![A-Za-z0-9-])", re.IGNORECASE)


class Guard:
    def __init__(self, root):
        self.root = root
        self.findings = 0

    def finding(self, tag, where, msg):
        print(f"git-guard: FINDING [{tag}] {where}: {msg}")
        self.findings += 1


def run_git(root, *args, data=None):
    res = subprocess.run(["git", "-C", root, *args], input=data, capture_output=True)
    if res.returncode != 0:
        raise RuntimeError(f"git {' '.join(args)}: {res.stderr.decode(errors='replace').strip()}")
    return res.stdout


def split_z(raw):
    return [n for n in raw.decode("utf-8", "surrogateescape").split("\0") if n]


def in_git(root):
    """True when root is the top of a git work tree (not a directory inside some other repository)."""
    try:
        top = run_git(root, "rev-parse", "--show-toplevel").decode("utf-8", "surrogateescape").strip()
    except (OSError, RuntimeError):
        return False
    return os.path.realpath(top) == os.path.realpath(root)


def tree_files(root):
    """Check mode: {path: bytes} of what `git add -A` would commit (tracked and untracked-not-ignored files);
    outside a git checkout every file but .git/ and target/ dirs."""
    if in_git(root):
        names = split_z(run_git(root, "ls-files", "-co", "--exclude-standard", "-z"))
    else:
        names = []
        for d, dirs, files in os.walk(root):
            dirs[:] = sorted(x for x in dirs if x not in (".git", "target"))
            names += [os.path.relpath(os.path.join(d, f), root).replace(os.sep, "/") for f in sorted(files)]
    out = {}
    for n in sorted(set(names)):
        p = os.path.join(root, n)
        if os.path.isfile(p) and not os.path.islink(p):
            with open(p, "rb") as fh:
                out[n] = fh.read()
    return out


def index_files(root):
    """Hook mode: {path: bytes} of the index (what the commit will contain), symlinks and submodules skipped."""
    entries = []
    for line in split_z(run_git(root, "ls-files", "-s", "-z")):
        meta, path = line.split("\t", 1)
        mode, sha, _stage = meta.split()
        if mode in ("100644", "100755"):
            entries.append((path, sha))
    if not entries:
        return {}
    raw = run_git(root, "cat-file", "--batch", data="".join(f"{sha}\n" for _, sha in entries).encode())
    out, pos = {}, 0
    for path, _sha in entries:
        nl = raw.index(b"\n", pos)
        size = int(raw[pos:nl].split()[2])
        out[path] = raw[nl + 1 : nl + 1 + size]
        pos = nl + 1 + size + 1
    return out


def is_text(data):
    return b"\0" not in data[:8192]


def is_fixture(path):
    if path == MANIFEST or any(path.startswith(e) for e in EXEMPT):
        return False
    return "fixtures" in path.split("/")[:-1]


def line_col(data, offset):
    line = data.count(b"\n", 0, offset) + 1
    return line, offset - (data.rfind(b"\n", 0, offset) + 1) + 1


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def scan_ids(g, path, data, fixture):
    """[recording] (fixture files) and [call-id] (every text file)."""
    text = data.decode("latin-1")  # one char per byte: match offsets are byte offsets

    def hit(tag, m, msg):
        line, col = line_col(data, m.start())
        g.finding(tag, f"{path}:{line}:{col}", msg)

    for m in CALL_ID_RE.finditer(text):
        if not m.group(1).startswith("0000"):
            hit("call-id", m, "tool call id outside the synthetic pattern chatcmpl-tool-0000<12 hex>")
    if fixture:
        for m in UUID_RE.finditer(text):
            if not SYNTHETIC_UUID_RE.fullmatch(m.group(0).lower()):
                hit("recording", m, "UUID outside the synthetic pattern 00000000-0000-4xxx-8xxx-xxxxxxxxxxxx")
        for m in HOST_RE.finditer(text):
            hit("recording", m, "host of the real service or of its documentation (use example.com, *.invalid)")


def read_manifest(g, data):
    """{path: sha} of the manifest; a missing synthetic mark or a malformed line is a finding."""
    listed = {}
    if data is None:
        g.finding("fixtures", MANIFEST, "the synthetic manifest is missing (scripts/git-guard.sh --update-manifest)")
        return listed
    lines = data.decode("utf-8", "replace").splitlines()
    if not any(line.startswith("#") and "synthetic" in line.lower() for line in lines):
        g.finding("fixtures", MANIFEST, 'the header does not state that the files are "synthetic"')
    for i, line in enumerate(lines, 1):
        if not line.strip() or line.startswith("#"):
            continue
        m = re.fullmatch(r"([0-9a-f]{64})  (\S.*)", line)
        if not m:
            g.finding("fixtures", f"{MANIFEST}:{i}", "expected: <sha256><two spaces><path from the repository root>")
            continue
        listed[m.group(2)] = m.group(1)
    return listed


def check_fixtures(g, files, manifest_data):
    listed = read_manifest(g, manifest_data)
    fixtures = {p: d for p, d in files.items() if is_fixture(p)}
    for p, d in sorted(fixtures.items()):
        want = listed.get(p)
        if want is None:
            g.finding("fixtures", p, "fixture file not in the synthetic manifest (only invented data; AGENTS.md)")
        elif want != sha256(d):
            g.finding("fixtures", p, "fixture file differs from its hash in the synthetic manifest")
    for p in sorted(set(listed) - set(fixtures)):
        g.finding("fixtures", f"{MANIFEST}", f"lists {p}, which is not a fixture file of the tree (stale entry)")


def check_ignored(g, root):
    if not in_git(root):
        return
    for p in split_z(run_git(root, "ls-files", "-ci", "--exclude-standard", "-z")):
        g.finding("ignored", p, "tracked although .gitignore ignores it (force-added?)")


# Values redacted, the JSON report on stdout, leaks as exit code 7 (gitleaks also exits 1 on its own errors).
COMMON = ["--redact", "--no-banner", "-l", "error", "-f", "json", "-r", "-", "--exit-code", "7"]


def gitleaks_config(root):
    """The project's gitleaks config, passed explicitly (stdin mode has no target path to find it in)."""
    path = os.path.join(root, GITLEAKS_CONFIG)
    return ["-c", path] if os.path.isfile(path) else []


def report_leaks(g, res, locate):
    if res.returncode not in (0, 7):
        err = res.stderr.decode(errors="replace").strip().splitlines()[-3:]
        g.finding("gitleaks", "-", f"gitleaks failed (exit {res.returncode}): {' | '.join(err)}")
        return
    try:
        leaks = json.loads(res.stdout.decode() or "[]")
    except ValueError:
        g.finding("gitleaks", "-", "gitleaks gave no JSON report")
        return
    for leak in leaks:
        g.finding("gitleaks", locate(leak), f"possible secret, rule {leak.get('RuleID', '?')} (value redacted)")
    if res.returncode == 7 and not leaks:
        g.finding("gitleaks", "-", "gitleaks reported leaks without details")


def gitleaks_staged(g, gitleaks, root):
    args = [gitleaks, "git", "--pre-commit", "--staged", *gitleaks_config(root), *COMMON, root]
    res = subprocess.run(args, capture_output=True)
    report_leaks(g, res, lambda leak: f"{leak.get('File', '?')}:{leak.get('StartLine', '?')}")


def gitleaks_tree(g, gitleaks, root, files):
    """The text files go through `gitleaks stdin` as one stream (gitleaks dir ignores .gitignore); each
    finding's line is mapped back to its file."""
    starts, names, chunks, line = [], [], [], 1
    for p, d in sorted(files.items()):
        if not is_text(d):
            continue
        if not d.endswith(b"\n"):
            d += b"\n"
        starts.append(line)
        names.append(p)
        chunks.append(d)
        line += d.count(b"\n")
    args = [gitleaks, "stdin", *gitleaks_config(root), *COMMON]
    res = subprocess.run(args, input=b"".join(chunks), capture_output=True)

    def locate(leak):
        n = int(leak.get("StartLine", 0) or 0)
        i = bisect.bisect_right(starts, n) - 1
        return f"{names[i]}:{n - starts[i] + 1}" if i >= 0 else f"?:{n}"

    report_leaks(g, res, locate)


def check(g, files, manifest_data):
    for p, d in sorted(files.items()):
        if is_text(d):
            scan_ids(g, p, d, is_fixture(p))
    check_fixtures(g, files, manifest_data)


def update_manifest(g, root):
    files = tree_files(root)
    fixtures = {p: d for p, d in files.items() if is_fixture(p)}
    for p, d in sorted(fixtures.items()):
        if is_text(d):
            scan_ids(g, p, d, True)
    if g.findings:
        print(f"git-guard: manifest NOT updated: {g.findings} sign(s) of real data in the fixtures (see above)")
        return 1
    body = "".join(f"{sha256(d)}  {p}\n" for p, d in sorted(fixtures.items()))
    with open(os.path.join(root, MANIFEST), "w", encoding="utf-8", newline="\n") as fh:
        fh.write(MANIFEST_HEADER + body)
    print(f"git-guard: {MANIFEST} written, {len(fixtures)} synthetic fixture file(s)")
    return 0


def main():
    args = sys.argv[1:]
    mode, root, gitleaks = args[0], args[1], (args[2] if len(args) > 2 else "")
    g = Guard(root)
    try:
        if mode == "update-manifest":
            return update_manifest(g, root)
        files = index_files(root) if mode == "hook" else tree_files(root)
        check(g, files, files.get(MANIFEST))
        check_ignored(g, root)
        if gitleaks:
            if mode == "hook":
                gitleaks_staged(g, gitleaks, root)
            else:
                gitleaks_tree(g, gitleaks, root, files)
    except (OSError, RuntimeError, ValueError) as e:
        print(f"git-guard: cannot run: {e}")
        return 2
    if g.findings:
        print(f"git-guard: {g.findings} finding(s) in {len(files)} files")
        return 1
    print(f"git-guard: OK ({len(files)} files{'' if gitleaks else ', gitleaks skipped'})")
    return 0


sys.exit(main())
