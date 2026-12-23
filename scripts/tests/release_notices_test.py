"""Part of release_test.sh: the real notice materials with synthetic Cargo messages in its temporary repository."""
import hashlib
import json
import os
import subprocess
import sys
import tarfile
import zipfile
from pathlib import Path


def synthetic_build(target):
    graph = json.loads(Path("notices/graphs", target + ".json").read_bytes())
    if os.environ.get("FAKE_CHANGED_FEATURES") == target:
        graph["packages"]["ring@0.17.14"].append("synthetic-extra-feature")
    base = f"out/{target}/release/"
    for key, features in graph["packages"].items():
        name, version = key.split("@")
        local = name.startswith("naparnik-")
        package = "path+file:///synthetic#" + version if local else (
            "registry+https://github.com/rust-lang/crates.io-index#" + key)
        binary = name == "naparnik-cli"
        print(json.dumps({
            "reason": "compiler-artifact", "package_id": package,
            "manifest_path": f"crates/{name}/Cargo.toml", "features": features,
            "target": {"kind": ["bin" if binary else "lib"]},
            "filenames": [base + ("naparnik" if binary else f"deps/lib{name}.rlib")],
        }))
    print(json.dumps({"reason": "build-finished", "success": True}))


def require(condition, message):
    if not condition:
        raise ValueError(message)


def check_archive(root, dist, target):
    name = f"naparnik-{dist.name}-{target}"
    windows = "windows" in target
    apple = "darwin" in target
    files = (["naparnik.exe", "install.ps1"] if windows else ["naparnik", "install.sh"])
    files.extend(["LICENSE", "THIRD-PARTY-LICENSES", "README.md", "QUICKSTART.txt"])
    expected = sorted(f"{name}/{f}" for f in files)
    notice = f"{name}/THIRD-PARTY-LICENSES"
    if windows:
        with zipfile.ZipFile(dist / (name + ".zip")) as archive:
            require(sorted(i.filename for i in archive.infolist() if not i.is_dir()) == expected, "ZIP files")
            data = archive.read(notice)
    else:
        with tarfile.open(dist / (name + ".tar.gz")) as archive:
            require(sorted(i.name for i in archive if not i.isdir()) == expected, "tar files")
            require(all(i.uid == i.gid == 0 for i in archive), "tar ownership")
            data = archive.extractfile(notice).read()
    graph = root / "notices/graphs" / (target + ".json")
    for _ in range(2):
        generated = subprocess.check_output([sys.executable, "-I", root / "scripts/notices.py", "render", target, graph])
        require(data == generated, "archive differs from deterministic regeneration")
    lines = data.decode("utf-8").split("\n===== SHA-256 ", 1)[0].splitlines()
    require(f"Target {target}" in lines, "wrong platform")
    actual = {s[8:] for s in lines if s.startswith("Package ")}
    packages = json.loads(graph.read_bytes())["packages"]
    require(actual == {k for k in packages if not k.startswith("naparnik-")}, "package/version set")
    for package, included in (("winx", windows), ("security-framework", apple),
                              ("jiff-tzdb", windows), ("ring", True), ("two-face", True),
                              ("naparnik-testkit", False), ("cc", False), ("tokio-macros", False)):
        require(any(p.startswith(package + "@") for p in actual) == included, package)
    for native, included in (("musl", "musl" in target), ("mingw-w64", windows), ("rust-std", True)):
        require(any(s.startswith("Component " + native + "@") for s in lines) == included, native)
    pins = json.loads((root / "notices/inputs.json").read_bytes())
    require(hashlib.sha256(data).hexdigest() == pins["outputs"][target], "reviewed bytes")
    catalog = json.loads((root / "notices/catalog.json").read_bytes())
    texts = json.loads((root / "notices/texts.json").read_bytes())
    native_keys = {s[10:] for s in lines if s.startswith("Component ")}
    require(native_keys == set(json.loads((root / "notices/platforms.json").read_bytes())[target]), "components")
    for key in actual | native_keys:
        for digest in catalog[key]["files"].values():
            material = "".join(texts[digest]).encode()
            require(material and material in data, "license content missing for " + key)


def negatives(root, tmp):
    # Only the test repository is writable. Restore every mutation before the other release tests.
    target = "x86_64-pc-windows-gnu"
    graph = root / "notices/graphs" / (target + ".json")
    command = [sys.executable, "-I", root / "scripts/notices.py", "render", target]

    def rejects(candidate, label):
        result = subprocess.run(command + [candidate], capture_output=True)
        require(result.returncode != 0 and not result.stdout, label)

    rejects(tmp / "absent.json", "missing build graph")
    rejects(graph.with_name("aarch64-apple-darwin.json"), "wrong graph")
    changed = json.loads(graph.read_bytes())
    changed["packages"][next(k for k in changed["packages"] if k.startswith("naparnik-cli@"))] = ["synthetic-extra-feature"]
    stale = tmp / "stale.json"
    stale.write_text(json.dumps(changed))
    rejects(stale, "different features")
    text = root / "notices/texts.json"
    for path in (root / "Cargo.lock", root / "Cargo.toml", root / "notices/catalog.json", text):
        original = path.read_bytes()
        try:
            path.write_bytes(original + b"changed")
            rejects(graph, "changed " + path.name)
        finally:
            path.write_bytes(original)
    missing = tmp / "withheld.txt"
    text.rename(missing)
    try:
        rejects(graph, "missing notice")
    finally:
        missing.rename(text)


if __name__ == "__main__":
    if sys.argv[1] == "cargo":
        synthetic_build(sys.argv[2])
    elif sys.argv[1] == "check":
        check_archive(Path(sys.argv[2]), Path(sys.argv[3]), sys.argv[4])
    else:
        negatives(Path(sys.argv[2]), Path(sys.argv[3]))
