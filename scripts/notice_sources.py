"""Refresh registry texts from checksum-verified Cargo distributions. Maintenance only, Python 3.11+."""
import hashlib
import io
import json
import re
import sys
import tarfile
import tomllib
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DATA = ROOT / "notices"
NOTICE = re.compile(r"(?:unlicen[cs]e|licen[cs]e|copying|copyright|notice[s]?|authors|patents|third.party)(?:[-._].*)?", re.I)


def require(ok, why):
    if not ok:
        raise ValueError(why)


def digest(raw):
    return hashlib.sha256(raw).hexdigest()


def add(texts, files, name, raw):
    text = raw.decode("utf-8")
    require(text.strip() and name not in files, "empty or duplicate notice " + name)
    files[name] = digest(raw)
    texts[files[name]] = text.splitlines(keepends=True)


def acknowledgements(raw, texts, files):
    # two-face 0.5.3: zlib, then bincode 1 fixed-width little-endian. Two Vec<License>
    # (enum discriminant, text and relative path). Check the layout before accepting an update.
    stream = io.BytesIO(zlib.decompress(raw))

    def take(size):
        data = stream.read(size)
        require(len(data) == size, "short two-face record")
        return data

    def number(width=8):
        return int.from_bytes(take(width), "little")

    for group, count in (("syntaxes", 70), ("themes", 12)):
        require(number() == count, "review updated two-face " + group)
        for _ in range(count):
            require(number(4) <= 7, "unknown two-face license type")
            text = take(number())
            path = take(number()).decode()
            require(path.startswith(group + "/"), "unexpected two-face path")
            add(texts, files, "generated/acknowledgements_full.bin / " + path, text)
    require(not stream.read(1), "unexpected trailing two-face data")


def ring_headers(paths, read, texts, files):
    # ring/LICENSE also refers to individual notices in its BoringSSL and ISC sources.
    # Retain each distinct copyright block once, including the original file reference.
    for path in sorted(paths):
        if not path.startswith(("crypto/", "src/", "include/")) or not path.endswith((".rs", ".c", ".h", ".S")):
            continue
        match = re.match(rb"/\* Copyright.*?\*/|// Copyright[^\n]*(?:\n//[^\n]*)*", read(path), re.S)
        if match and digest(match[0]) not in files.values():
            add(texts, files, path + " / header", match[0])


def crate(key, checksum, cache, texts):
    name, version = key.split("@")
    stem = name + "-" + version
    raw = (cache / (stem + ".crate")).read_bytes()
    require(digest(raw) == checksum, "distribution checksum mismatch for " + key)
    files = {}
    with tarfile.open(fileobj=io.BytesIO(raw), mode="r:gz") as package:
        def read(path):
            return package.extractfile(stem + "/" + path).read()

        meta = tomllib.loads(read("Cargo.toml").decode())["package"]
        require((meta["name"], meta["version"]) == (name, version), "wrong package for " + key)
        for info in package:
            if not info.isfile():
                continue
            path = info.name.removeprefix(stem + "/")
            if NOTICE.fullmatch(Path(path).name) or path == meta.get("license-file"):
                add(texts, files, path, read(path))
        if name == "ring":
            paths = (m.name.removeprefix(stem + "/") for m in package if m.isfile())
            ring_headers(paths, read, texts, files)
        if name == "two-face":
            require(version == "0.5.3+bat-0.27.0", "review the new two-face assets")
            acknowledgements(read("generated/acknowledgements_full.bin"), texts, files)
            heading = b"### `bat`'s NOTICE"
            add(texts, files, "README.md / bat NOTICE", heading + read("README.md").split(heading, 1)[1])
        if key == "winapi-x86_64-pc-windows-gnu@0.4.0":
            # The published import-library crate omits the two texts referenced in build.rs.
            # Its repository's x86_64/LICENSE-* at tag 0.3.9 match the locked parent crate.
            add(texts, files, "build.rs / header", read("build.rs").split(b"fn main()")[0])
            for label, expected in (
                ("MIT", "ce7bc3499fee93d5022ef430d5e4201e79a6d9154f3974e42f41349f0569e09b"),
                ("APACHE", "b40930bbcf80744c86c46a12bc9da056641d722716c378f5659b9e555ef833e1"),
            ):
                files["winapi-rs/0.3.9/x86_64/LICENSE-" + label] = expected
        if key == "alloc-stdlib@0.2.4":
            # The package has no licence text. LICENSE of its repository at the published commit is the same as in
            # alloc-no-stdlib 2.0.4, which it depends on.
            files["rust-alloc-no-stdlib/ae42d22078b9/LICENSE"] = (
                "c0c56f26d9c051cac4d200c34c84e7ae9aaa853e01a982a1df08b09931e518ae")
        if name == "brotli-decompressor":
            header = re.search(rb"// Copyright[^\n]*(?:\n//[^\n]*)*", read("src/context.rs"))
            require(header, "review the borrowed table of brotli-decompressor")
            add(texts, files, "src/context.rs / header", header[0])
    require(files, "no upstream notices for " + key)
    return {"source": f"https://static.crates.io/crates/{name}/{stem}.crate", "checksum": checksum,
            "license": meta.get("license") or meta["license-file"], "files": files}


def write(path, obj):
    path.write_text(json.dumps(obj, sort_keys=True, indent=2) + "\n", encoding="utf-8")


def refresh(cache):
    packages = set()
    for path in sorted((DATA / "graphs").glob("*.json")):
        packages.update(json.loads(path.read_bytes())["packages"])
    lock = tomllib.loads((ROOT / "Cargo.lock").read_text())["package"]
    checksums = {p["name"] + "@" + p["version"]: p["checksum"] for p in lock if "checksum" in p}
    texts = {}
    catalog = {k: crate(k, checksums[k], cache, texts) for k in sorted(packages) if not k.startswith("naparnik-")}
    # Platform supplements have separate upstream sources and require explicit review on toolchain changes.
    previous = json.loads((DATA / "catalog.json").read_bytes())
    old_texts = json.loads((DATA / "texts.json").read_bytes())
    for components in json.loads((DATA / "platforms.json").read_bytes()).values():
        for key in components:
            catalog[key] = previous[key]
            for sha in previous[key]["files"].values():
                texts[sha] = old_texts[sha]
    for key, item in catalog.items():
        for sha in item["files"].values():
            require(digest("".join(texts[sha]).encode()) == sha, "missing or changed text for " + key)
    write(DATA / "catalog.json", catalog)
    write(DATA / "texts.json", texts)


if __name__ == "__main__":
    refresh(Path(sys.argv[1]))
