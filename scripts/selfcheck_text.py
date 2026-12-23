#!/usr/bin/env python3
"""Text check of scripts/selfcheck.sh (python3 -I, stdlib only): [quotes] f. no guillemets in tracked and untracked
(not ignored) text files; straight double quotes only (project rule). Binary files (a NUL byte in the first 8 KiB) are
skipped, and so are the synthetic server streams under */tests/fixtures/ (invented data, not prose).
Outside a git checkout every file under the root is checked
except target/ and .git/. Run from the repository root."""
import os
import subprocess

# Assembled from escapes so that this file does not match itself.
GUILLEMETS = ("\xab".encode("utf-8"), "\xbb".encode("utf-8"))
FIXTURES = "/tests/fixtures/"


def list_files():
    try:
        res = subprocess.run(["git", "ls-files", "-co", "--exclude-standard", "-z"], capture_output=True, check=True)
        names = [n for n in res.stdout.decode("utf-8", "surrogateescape").split("\0") if n]
    except (OSError, subprocess.CalledProcessError):
        names = []
        for d, dirs, files in os.walk("."):
            dirs[:] = sorted(x for x in dirs if x not in (".git", "target"))
            names += [os.path.relpath(os.path.join(d, f)) for f in sorted(files)]
    return sorted(set(n for n in names if os.path.isfile(n)))


def main():
    found = 0
    files = list_files()
    for name in files:
        if FIXTURES in "/" + name.replace(os.sep, "/"):
            continue
        try:
            with open(name, "rb") as fh:
                data = fh.read()
        except OSError:
            continue
        if b"\0" in data[:8192]:
            continue
        for lineno, line in enumerate(data.split(b"\n"), 1):
            if any(g in line for g in GUILLEMETS):
                print(f"FINDING: [quotes] {name}:{lineno}: guillemet found, use straight double quotes \"...\"")
                found += 1
    if not found:
        print(f"ok: quotes ({len(files)} files, no guillemets)")


main()
