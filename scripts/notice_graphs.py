"""The reviewed package lists of notices/graphs against the dependency graph. Python 3.9+, standard library only.

  python3 -I scripts/notice_graphs.py
      For every release target the "packages" of notices/graphs/TARGET.json (what `scripts/notices.py capture` read
      from a release build) are compared with `cargo tree` of the program for that target: names, versions and
      features must be equal. Nothing is compiled; cargo downloads what it needs to resolve. Exit code 1: the lists
      differ (every difference is printed) or cargo failed.
A step of scripts/check.sh --part quality: otherwise the packing of a release is the first to notice
(docs/RELEASE-NOTICES.md). Its self-test: scripts/tests/notice_graphs_test.py.
"""
import json
import shlex
import subprocess
import sys
from pathlib import Path

sys.dont_write_bytecode = True  # no __pycache__ beside the scripts
sys.path.insert(0, str(Path(__file__).resolve().parent))  # python3 -I does not add the script's directory (3.11+)
from notices import DATA, ROOT, TARGETS, require  # noqa: E402

ADVICE = ("release package lists: notices/graphs differ from the dependency graph: update them from a release build "
          "and reseal (docs/RELEASE-NOTICES.md)")


def tree_command(target):
    # The libraries that go into the binary: no dev or build dependencies and no proc macros with theirs.
    return ["cargo", "tree", "--locked", "-p", "naparnik-cli", "--target", target,
            "-e", "normal,no-proc-macro", "--prefix", "none", "--format", "{p}|{f}"]


def parse(output):
    """name@version of every package of the tree -> the feature sets it is printed with."""
    packages = {}
    for line in filter(None, output.splitlines()):
        # A package printed before ends with " (*)"; {p} of an own crate has its path in parentheses.
        package, bar, features = line.removesuffix(" (*)").partition("|")
        words = package.split()
        require(bar and len(words) >= 2 and words[1].startswith("v"), "unexpected line of cargo tree: " + repr(line))
        key = words[0] + "@" + words[1][1:]
        packages.setdefault(key, set()).add(tuple(sorted(features.split(","))) if features else ())
    return packages


def listing(sets):
    return " and ".join("[" + ", ".join(features) + "]" for features in sorted(sets))


def differences(reviewed, tree):
    """name@version -> what to print about it, for every package the two do not agree on."""
    found = {}
    for key in sorted(set(reviewed) | set(tree)):
        if key not in tree:
            found[key] = f"  only in the reviewed list: {key} {listing(reviewed[key])}"
        elif key not in reviewed:
            found[key] = f"  only in the dependency graph: {key} {listing(tree[key])}"
        elif tree[key] != reviewed[key]:
            found[key] = (f"  features differ: {key}\n    reviewed list:    {listing(reviewed[key])}\n"
                          f"    dependency graph: {listing(tree[key])}")
    return found


def report(target, command, output, found):
    print(f"{target}: {len(found)} package(s) differ between notices/graphs/{target}.json and the dependency graph")
    print("\n".join(found.values()))
    # The lines behind them, under any version: enough to tell a stale list from a wrong reading of the tree.
    names = {key.split("@")[0] for key in found}
    lines = {line.removesuffix(" (*)") for line in output.splitlines() if line.split(" ", 1)[0] in names}
    print("  from: " + shlex.join(command))
    print("\n".join("    " + line for line in sorted(lines)), flush=True)


def check(target):
    """Prints the result for one target; True when the reviewed list and the graph are equal."""
    packages = json.loads((DATA / "graphs" / (target + ".json")).read_bytes())["packages"]
    reviewed = {key: {tuple(sorted(features))} for key, features in packages.items()}
    command = tree_command(target)
    output = subprocess.run(command, cwd=ROOT, stdout=subprocess.PIPE, check=True, encoding="utf-8").stdout
    found = differences(reviewed, parse(output))
    if found:
        report(target, command, output, found)
    else:
        print(f"{target}: equal, {len(reviewed)} packages", flush=True)
    return not found


def main():
    # Every target, also after a difference: one run shows them all.
    results = [check(target) for target in TARGETS]
    if not all(results):
        sys.exit(ADVICE)


if __name__ == "__main__":
    try:
        main()
    except (KeyError, OSError, TypeError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"release package lists: {error}")
