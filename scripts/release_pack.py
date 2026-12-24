"""Packs what scripts/release-build.sh built (.github/workflows/release.yml). Python 3.9+, standard library only.

  python3 -I scripts/release_pack.py pack VERSION BUILD_DIR DIST TARGET...
      BUILD_DIR is the OUT_DIR of release-build.sh; BUILD_DIR/results.txt holds what it printed. Every TARGET must be
      "built" there. Renders its THIRD-PARTY-LICENSES (scripts/notices.py: a build that differs from the reviewed one
      fails) and writes the archive into DIST:
        naparnik-VERSION-TARGET.tar.gz   naparnik, install.sh and the common files
        naparnik-VERSION-TARGET.zip      naparnik.exe, install.ps1 and the common files (Windows)
      Common files: QUICKSTART.txt (scripts/quickstart), README.md, LICENSE, THIRD-PARTY-LICENSES, all byte for byte.
      Owner 0:0, no names of local users, every time is that of the commit: the same input gives the same archive.
      The lines of results.txt go to DIST/results-<system>.txt for `finish`.
  python3 -I scripts/release_pack.py finish VERSION COMMIT DIST
      DIST must hold the archives of all five targets and no other. Writes SHA256SUMS (format of `sha256sum`),
      RELEASE.txt (version, commit, date, rustc, result of each target) and NOTES.md (text of the GitHub release),
      and prints the list of archives with sizes and sums. NOTES.md starts with what changed since the previous
      release (scripts/release_changes.py); a release without that section fails.
"""
import datetime
import gzip
import hashlib
import io
import platform
import subprocess
import sys
import tarfile
import time
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
REPOSITORY = "https://github.com/Jimmo910/naparnik-agent"
TARGETS = {
    "x86_64-unknown-linux-musl": "Linux x86_64",
    "aarch64-unknown-linux-musl": "Linux aarch64 (ARM)",
    "aarch64-apple-darwin": "macOS, Apple Silicon",
    "x86_64-apple-darwin": "macOS, Intel",
    "x86_64-pc-windows-gnu": "Windows 10/11 x64",
}


def require(ok, why):
    if not ok:
        raise ValueError(why)


def archive_name(version, target):
    return f"naparnik-{version}-{target}" + (".zip" if "-windows-" in target else ".tar.gz")


def contents(target, build):
    """(name, mode, bytes) of every file of the archive."""
    notices = subprocess.run(
        [sys.executable, "-I", ROOT / "scripts/notices.py", "render", target, build / target / "notice-graph.json"],
        stdout=subprocess.PIPE, check=True).stdout
    windows = "-windows-" in target
    program, installer = ("naparnik.exe", "install.ps1") if windows else ("naparnik", "install.sh")
    quickstart = "windows.txt" if windows else "unix.txt"
    return [
        (program, 0o755, (build / target / program).read_bytes()),
        (installer, 0o755, (ROOT / "scripts" / installer).read_bytes()),
        ("QUICKSTART.txt", 0o644, (ROOT / "scripts/quickstart" / quickstart).read_bytes()),
        ("README.md", 0o644, (ROOT / "README.md").read_bytes()),
        ("LICENSE", 0o644, (ROOT / "LICENSE").read_bytes()),
        ("THIRD-PARTY-LICENSES", 0o644, notices),
    ]


def write_tar(path, top, files, when):
    with open(path, "wb") as raw, gzip.GzipFile("", "wb", mtime=when, fileobj=raw) as packed, \
            tarfile.open(fileobj=packed, mode="w", format=tarfile.USTAR_FORMAT) as archive:
        # A TarInfo has owner 0:0 and no owner names unless they are set.
        folder = tarfile.TarInfo(top)
        folder.type, folder.mode, folder.mtime = tarfile.DIRTYPE, 0o755, when
        archive.addfile(folder)
        for name, mode, data in files:
            entry = tarfile.TarInfo(f"{top}/{name}")
            entry.size, entry.mode, entry.mtime = len(data), mode, when
            archive.addfile(entry, io.BytesIO(data))


def write_zip(path, top, files, when):
    stamp = time.gmtime(when)[:6]
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as archive:
        archive.writestr(zipfile.ZipInfo(top + "/", stamp), b"")
        for name, mode, data in files:
            entry = zipfile.ZipInfo(f"{top}/{name}", stamp)
            entry.compress_type = zipfile.ZIP_DEFLATED
            entry.external_attr = (0o100000 | mode) << 16
            archive.writestr(entry, data)


def pack(version, build, dist, targets):
    results = (build / "results.txt").read_text(encoding="utf-8").splitlines()
    when = int(subprocess.check_output(["git", "-C", ROOT, "show", "-s", "--format=%ct", "HEAD"], text=True))
    dist.mkdir(parents=True, exist_ok=True)
    for target in targets:
        require(target in TARGETS, "unknown target " + target)
        require(any(line.startswith(f"RESULT {target} built ") for line in results), f"{target} was not built")
        name = archive_name(version, target)
        write = write_zip if name.endswith(".zip") else write_tar
        write(dist / name, f"naparnik-{version}-{target}", contents(target, build), when)
        print("packed " + name)
    kept = [line for line in results if line.startswith(("RUSTC ", "RESULT "))]
    (dist / f"results-{platform.system()}.txt").write_text("\n".join(kept) + "\n", encoding="utf-8")


def release_text(version, commit, dist):
    rustc, built = [], {}
    for path in sorted(dist.glob("results-*.txt")):
        for line in path.read_text(encoding="utf-8").splitlines():
            kind, rest = line.split(" ", 1)
            if kind == "RUSTC":
                rustc.append(f"  {path.stem[len('results-'):]}: {rest}")
            else:
                target, result = rest.split(" ", 1)
                built[target] = result
    now = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    lines = [f"naparnik {version}", f"commit: {commit}", f"date: {now}", "rustc:", *rustc, "targets:"]
    lines += [f"  {target}: {built[target]} -> {archive_name(version, target)}" for target in TARGETS]
    return "\n".join(lines) + "\n"


def changes_text(commit):
    """The section "Что изменилось" of the release; fails when nothing describes it."""
    text = subprocess.run([sys.executable, "-I", ROOT / "scripts/release_changes.py", "text", commit], cwd=ROOT,
                          stdout=subprocess.PIPE, check=True).stdout.decode("utf-8")
    require(text.startswith("## Что изменилось\n\n### "), "no section on what changed")
    return text


def notes_text(version, commit, sums, changes):
    lines = [changes, f"Сборки Naparnik Agent {version} из коммита {commit}.", "", "| Система | Архив |", "|---|---|"]
    lines += [f"| {system} | `{archive_name(version, target)}` |" for target, system in TARGETS.items()]
    lines += ["", f"Установка описана в [README]({REPOSITORY}#быстрый-старт) и в файле `QUICKSTART.txt` внутри архива. "
              "Сборки не подписаны.", "",
              f"Исходный код этих сборок: [тег v{version}]({REPOSITORY}/tree/v{version}), он же в архиве "
              "`Source code` ниже.", "", "Суммы SHA-256, они же в файле `SHA256SUMS`:", "", "```", sums.rstrip(), "```"]
    return "\n".join(lines) + "\n"


def finish(version, commit, dist):
    names = [archive_name(version, target) for target in TARGETS]
    found = sorted(path.name for path in dist.glob("naparnik-*"))
    require(found == sorted(names), f"expected the archives {sorted(names)}, found {found}")
    changes = changes_text(commit)
    sums = ""
    for name in names:
        data = (dist / name).read_bytes()
        digest = hashlib.sha256(data).hexdigest()
        sums += f"{digest}  {name}\n"
        print(f"{len(data):>10}  {digest}  {name}")
    (dist / "SHA256SUMS").write_text(sums, encoding="utf-8")
    (dist / "RELEASE.txt").write_text(release_text(version, commit, dist), encoding="utf-8")
    (dist / "NOTES.md").write_text(notes_text(version, commit, sums, changes), encoding="utf-8")


def main(args):
    if len(args) >= 5 and args[0] == "pack":
        pack(args[1], Path(args[2]), Path(args[3]), args[4:])
    elif len(args) == 4 and args[0] == "finish":
        finish(args[1], args[2], Path(args[3]))
    else:
        raise ValueError("expected pack VERSION BUILD_DIR DIST TARGET... or finish VERSION COMMIT DIST")


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except (KeyError, OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"release pack: {error}")
