"""Self-test of scripts/notice_graphs.py with a fake cargo: nothing is compiled or downloaded. Linux and macOS; a step
of scripts/check.sh --part quality.

  python3 -I scripts/tests/notice_graphs_test.py

A temporary directory holds a copy of the script, of the reviewed lists and the fake, which prints the tree of the
target it is asked for. At the end the directory goes to the Trash (macOS); elsewhere it stays in the system's temp
directory.
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

SOURCE = Path(__file__).resolve().parents[2]
TARGETS = ("x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl", "x86_64-pc-windows-gnu",
           "aarch64-apple-darwin", "x86_64-apple-darwin")
CHANGED = "x86_64-pc-windows-gnu"
FAKE_CARGO = """#!/bin/sh
echo "$*" >> "$FAKE_TREES/calls"
while [ $# -gt 1 ]; do
    if [ "$1" = --target ]; then exec cat "$FAKE_TREES/$2"; fi
    shift
done
exit 2
"""


def require(condition, message, output=""):
    if not condition:
        raise ValueError(message + "\n" + output)


def line(key, features):
    name, version = key.split("@")
    own = f" (/synthetic/crates/{name})" if name.startswith("naparnik-") else ""
    return f"{name} v{version}{own}|{','.join(features)}"


def tree(packages):
    """What `cargo tree` prints: every package, and a second time those that more than one package needs."""
    lines = [line(key, features) for key, features in packages.items()]
    return "\n".join(lines + [text + " (*)" for text in lines[::7]]) + "\n"


class Repository:
    def __init__(self, root):
        self.script = root / "repo/scripts/notice_graphs.py"
        self.script.parent.mkdir(parents=True)
        for name in ("notice_graphs.py", "notices.py"):
            shutil.copy(SOURCE / "scripts" / name, self.script.parent / name)
        shutil.copytree(SOURCE / "notices/graphs", root / "repo/notices/graphs")
        self.trees = root / "trees"
        self.trees.mkdir()
        (root / "bin").mkdir()
        (root / "bin/cargo").write_text(FAKE_CARGO, encoding="utf-8")
        (root / "bin/cargo").chmod(0o755)
        self.env = dict(os.environ, PATH=f"{root / 'bin'}{os.pathsep}{os.environ['PATH']}",
                        FAKE_TREES=str(self.trees))
        self.packages = {t: json.loads((SOURCE / "notices/graphs" / (t + ".json")).read_bytes())["packages"]
                         for t in TARGETS}

    def reset(self):
        for target, packages in self.packages.items():
            (self.trees / target).write_text(tree(packages), encoding="utf-8")

    def check(self):
        result = subprocess.run([sys.executable, "-I", self.script], env=self.env, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, encoding="utf-8")
        return result.returncode, result.stdout


def equal_lists_pass(repo):
    repo.reset()
    code, output = repo.check()
    require(code == 0, "equal lists must pass", output)
    for target in TARGETS:
        require(f"{target}: equal, {len(repo.packages[target])} packages" in output, "not checked: " + target, output)
    calls = (repo.trees / "calls").read_text(encoding="utf-8").splitlines()
    expected = [f"tree --locked -p naparnik-cli --target {t} -e normal,no-proc-macro --prefix none --format {{p}}|{{f}}"
                for t in TARGETS]
    require(calls == expected, "cargo tree calls", "\n".join(calls))


def differences_are_named(repo):
    repo.reset()
    packages = dict(repo.packages[CHANGED])
    raised, extended = [k for k in packages if not k.startswith("naparnik-")][:2]
    name = raised.split("@")[0]
    packages[name + "@999.0.0"] = packages.pop(raised)
    packages[extended] = packages[extended] + ["synthetic-extra-feature"]
    packages["synthetic-added@1.0.0"] = ["std"]
    (repo.trees / CHANGED).write_text(tree(packages), encoding="utf-8")
    code, output = repo.check()
    require(code == 1, "different lists must fail", output)
    reviewed = ", ".join(repo.packages[CHANGED][extended])
    for part in (f"{CHANGED}: 4 package(s) differ",
                 "only in the dependency graph: synthetic-added@1.0.0 [std]",
                 f"only in the reviewed list: {raised} [",
                 f"only in the dependency graph: {name}@999.0.0 [",
                 f"features differ: {extended}\n    reviewed list:    [{reviewed}]\n    dependency graph: [",
                 "synthetic-extra-feature",
                 "docs/RELEASE-NOTICES.md"):
        require(part in output, "missing in the output: " + part, output)
    require(output.count(": equal, ") == len(TARGETS) - 1, "the other targets are equal", output)


def two_feature_sets_fail(repo):
    repo.reset()
    key = next(iter(repo.packages[CHANGED]))
    with open(repo.trees / CHANGED, "a", encoding="utf-8") as file:
        file.write(line(key, ["synthetic-second-set"]) + "\n")
    code, output = repo.check()
    require(code == 1 and f"features differ: {key}\n" in output and "[synthetic-second-set]" in output,
            "a package with two feature sets must fail", output)


def failures_of_cargo_fail(repo):
    repo.reset()
    (repo.trees / CHANGED).write_text("error: synthetic\n", encoding="utf-8")
    code, output = repo.check()
    require(code == 1 and "unexpected line of cargo tree" in output, "an unreadable tree must fail", output)
    (repo.trees / CHANGED).rename(repo.trees / "withheld")
    code, output = repo.check()
    require(code == 1 and "returned non-zero exit status" in output, "a failed cargo must fail", output)


def main():
    root = Path(tempfile.mkdtemp(prefix="notice-graphs-test."))
    repo = Repository(root)
    for case in (equal_lists_pass, differences_are_named, two_feature_sets_fail, failures_of_cargo_fail):
        case(repo)
        print("ok   " + case.__name__.replace("_", " "))
    if Path("/usr/bin/trash").exists():
        subprocess.run(["/usr/bin/trash", root], check=False)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError) as error:
        sys.exit(f"notice_graphs_test: {error}")
