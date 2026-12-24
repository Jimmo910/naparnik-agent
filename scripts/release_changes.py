"""The section "Что изменилось" of a release, from the files of changes/. Python 3.9+, standard library only.

  python3 -I scripts/release_changes.py text [COMMIT]
      Prints the section for a release of COMMIT (HEAD by default): what a person sees before a release and what
      `release_pack.py finish` puts at the top of NOTES.md. Fails when the release has no fragment or a malformed one.
  python3 -I scripts/release_changes.py check
      Checks the form of every file in changes/ of the current directory; a step of scripts/selfcheck.sh, prints its
      "FINDING: [changes] ..." lines.

A fragment is a file changes/<section>-<short-name>.md with Markdown list items (CONTRIBUTING.md says how to write one).
A release has the fragments added between the previous release and its commit. The previous release is the nearest tag
v* among the ancestors of the commit; a tag on the commit itself is that of the release being made. Without a previous
tag every fragment belongs to the release. A shallow clone, or one without the tags of its origin, is refused: it would
give a wrong list.
"""
import os
import re
import subprocess
import sys
from pathlib import Path

FOLDER = "changes"
# In the order of the text.
SECTIONS = {"new": "Новое", "fix": "Исправлено", "security": "Безопасность", "dev": "Для разработчиков"}
NAME = re.compile(rf"{FOLDER}/({'|'.join(SECTIONS)})-[a-z0-9][a-z0-9-]*\.md")
ITEM = re.compile(r"- +\S")
CONTINUATION = re.compile(r" {2,}\S")
# The line break before a continuation that is not a nested item: GitHub shows every break of a release text as one.
WRAP = re.compile(r"(?<=\S) *\n {2,}(?!\s|[-*+] )")
# Escapes: scripts/selfcheck_text.py refuses the first two in any file.
CURLY_QUOTES = re.compile("[\xab\xbb\u201c\u201d\u201e\u201f]")


def git(*args):
    return subprocess.run(["git", *args], stdout=subprocess.PIPE, check=True).stdout.decode("utf-8")


def problems(path, data):
    """What is wrong with the fragment `path` (from the root of the repository) that holds the bytes `data`."""
    found = []
    if not NAME.fullmatch(path):
        found.append(f"the name must be {FOLDER}/<section>-<short-name>.md: a section of {', '.join(SECTIONS)}, then "
                     "lower-case Latin letters, digits and hyphens")
    try:
        lines = data.decode("utf-8").splitlines()
    except UnicodeDecodeError:
        return found + ["not UTF-8"]
    if not any(line.strip() for line in lines):
        return found + ["empty"]
    in_item = False
    for number, line in enumerate(lines, 1):
        if ITEM.match(line):
            in_item = True
        elif line.strip() and not (in_item and CONTINUATION.match(line)):
            found.append(f"line {number}: neither a list item (\"- text\") nor its continuation (two spaces, text)")
        if CURLY_QUOTES.search(line):
            found.append(f"line {number}: use straight double quotes")
    return found


def require_whole_history():
    if git("rev-parse", "--is-shallow-repository").strip() != "false":
        raise ValueError("a shallow clone does not show what was added since the last release: git fetch --unshallow")


def require_tags_of_origin():
    """Without a previous tag here: the origin must not know one that this clone lacks."""
    if "origin" not in git("remote").split():
        return
    listed = git("ls-remote", "--refs", "origin", "refs/tags/v*")
    remote = {line.split("refs/tags/", 1)[1] for line in listed.splitlines()}
    missing = remote - set(git("tag", "--list", "v*").split())
    if missing:
        raise ValueError(f"this clone lacks tags of its origin ({', '.join(sorted(missing))}): git fetch --tags")


def previous_release(commit):
    """The nearest tag v* among the ancestors of `commit`, or None."""
    nearest = None
    for tag in git("tag", "--list", "v*", "--merged", commit).split():
        distance = int(git("rev-list", "--count", f"refs/tags/{tag}..{commit}"))
        # Zero: the tag is on the commit itself.
        if distance and (nearest is None or distance < nearest[0]):
            nearest = (distance, tag)
    return nearest and nearest[1]


def added(previous, commit):
    """Paths of the files of changes/ that the release of `commit` describes, in name order."""
    if previous:
        # Without --no-renames a new file that looks like a removed one would count as renamed, not as added.
        listed = git("diff", "--name-only", "--no-renames", "--diff-filter=A", "-z", f"refs/tags/{previous}", commit,
                     "--", FOLDER + "/")
    else:
        listed = git("ls-tree", "-r", "--name-only", "-z", commit, "--", FOLDER + "/")
    return sorted(path for path in listed.split("\0") if path)


def section_text(commit):
    os.chdir(git("rev-parse", "--show-toplevel").rstrip("\n"))
    require_whole_history()
    commit = git("rev-parse", "--verify", "--end-of-options", commit + "^{commit}").strip()
    previous = previous_release(commit)
    if not previous:
        require_tags_of_origin()
    paths = added(previous, commit)
    if not paths:
        since = f"after {previous}" if previous else "yet"
        raise ValueError(f"nothing says what changed in this release: no file was added to {FOLDER}/ {since}. Add "
                         f"{FOLDER}/<section>-<short-name>.md in a pull request (CONTRIBUTING.md says how)")
    texts = {path: subprocess.run(["git", "cat-file", "blob", f"{commit}:{path}"], stdout=subprocess.PIPE,
                                  check=True).stdout for path in paths}
    wrong = [f"{path}: {problem}" for path in paths for problem in problems(path, texts[path])]
    if wrong:
        raise ValueError("malformed descriptions of changes (CONTRIBUTING.md says how to write one):\n  "
                         + "\n  ".join(wrong))
    parts = ["## Что изменилось"]
    for section, title in SECTIONS.items():
        items = [WRAP.sub(" ", texts[path].decode("utf-8").strip()) for path in paths if NAME.fullmatch(path)[1] == section]
        if items:
            parts += [f"### {title}", "\n".join(items)]
    return "\n\n".join(parts) + "\n"


def check():
    # .DS_Store: macOS leaves it in folders, git ignores it.
    paths = sorted(path for path in Path(FOLDER).rglob("*") if not path.is_dir() and path.name != ".DS_Store")
    found = [f"{path.as_posix()}: {problem}" for path in paths for problem in problems(path.as_posix(), path.read_bytes())]
    for problem in found:
        print("FINDING: [changes] " + problem)
    if not found:
        print(f"ok: changes ({len(paths)} files)")


def main(args):
    if args == ["check"]:
        check()
    elif args[:1] == ["text"] and len(args) <= 2:
        sys.stdout.buffer.write(section_text(args[1] if len(args) == 2 else "HEAD").encode("utf-8"))
    else:
        raise ValueError("expected text [COMMIT] or check")


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"release changes: {error}")
