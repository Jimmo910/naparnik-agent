"""Offline release notices, format 1. Python 3.9+, standard library only."""
import hashlib
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DATA = ROOT / "notices"
TARGETS = ("x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl", "x86_64-pc-windows-gnu",
           "aarch64-apple-darwin", "x86_64-apple-darwin")
REGISTRY = "registry+https://github.com/rust-lang/crates.io-index#"


def sha(data):
    return hashlib.sha256(data).hexdigest()


def require(ok, why):
    if not ok:
        raise ValueError(why)


def capture(target, messages):
    """An explicit --target separates even native rlibs from host tools and proc macros."""
    packages = {}
    complete = False
    for line in messages.read_bytes().splitlines():
        if not line.startswith(b"{"):
            continue  # e.g. rustc --print=link-args in a build-only observation
        event = json.loads(line)
        if event["reason"] == "build-finished":
            complete = event["success"]
        if event["reason"] != "compiler-artifact":
            continue
        if not any(f"/{target}/release/" in path for path in event["filenames"]):
            continue
        key = event["package_id"]
        if key.startswith(REGISTRY):
            key = key[len(REGISTRY):]
        else:
            name = Path(event["manifest_path"]).parent.name
            require(key.startswith("path+file:") and name.startswith("naparnik-"), "unexpected dependency source")
            key = name + "@" + key.split("#")[-1].split("@")[-1]
        require("@" in key and key not in packages, "missing version or duplicate target artifact")
        packages[key] = sorted(event["features"])
    require(complete and any(k.startswith("naparnik-cli@") for k in packages), "incomplete release build")
    version = subprocess.check_output(["rustc", "-vV"], text=True)
    commit = re.search(r"^commit-hash: ([0-9a-f]{40})$", version, re.M)
    require(commit, "unknown rustc revision")
    graph = {"target": target, "rustc": commit[1], "packages": packages}
    if target == "x86_64-pc-windows-gnu":
        # This target also pulls runtime code from the external GNU toolchain.
        gcc = "x86_64-w64-mingw32-gcc"
        graph["gcc"] = subprocess.check_output([gcc, "-dumpfullversion"], text=True).strip()
        macros = subprocess.check_output([gcc, "-dM", "-E", "-include", "_mingw.h", "-x", "c", "-"],
                                         input="", text=True)
        parts = dict(re.findall(r"^#define __MINGW64_VERSION_(MAJOR|MINOR|BUGFIX) (\d+)$", macros, re.M))
        graph["mingw"] = ".".join(parts[k] for k in ("MAJOR", "MINOR", "BUGFIX"))
    return graph


def fingerprints():
    files = [ROOT / f for f in ("Cargo.toml", "Cargo.lock", "rust-toolchain.toml",
                                "scripts/release-build.sh", "scripts/notices.py",
                                "notices/catalog.json", "notices/platforms.json", "notices/texts.json")]
    for pattern in ("crates/*/Cargo.toml", "crates/*/build.rs", ".cargo/config*", "notices/graphs/*.json"):
        files.extend(ROOT.glob(pattern))
    return {p.relative_to(ROOT).as_posix(): sha(p.read_bytes()) for p in files}


def render(target, actual):
    graph = json.loads((DATA / "graphs" / (target + ".json")).read_bytes())
    require(graph["target"] == target and graph == actual, "unreviewed target, compiler, package or feature set")
    catalog = json.loads((DATA / "catalog.json").read_bytes())
    texts = json.loads((DATA / "texts.json").read_bytes())
    native = json.loads((DATA / "platforms.json").read_bytes())[target]
    packages = sorted(k for k in graph["packages"] if not k.startswith("naparnik-"))
    lines = ["Naparnik third-party notices (format 1)", "Target " + target, "Rust " + graph["rustc"],
             "Cargo.lock SHA-256 " + sha((ROOT / "Cargo.lock").read_bytes()), "",
             "Target build inputs include libraries that optimization may remove.",
             "References below identify the exact texts in the appendix by SHA-256.",
             "For unmodified MPL-2.0 source, download the listed option-ext distribution."]
    used = {}
    for key in packages + native:
        item = catalog[key]
        require(item["files"] and item["source"], "missing materials for " + key)
        lines += ["", ("Package " if key in packages else "Component ") + key,
                  "Source " + item["source"], "Terms " + item["license"]]
        if "checksum" in item:
            lines.append("Distribution SHA-256 " + item["checksum"])
        if "note" in item:
            lines.append(item["note"])
        for name, digest in sorted(item["files"].items()):
            if digest not in used:
                text = "".join(texts[digest])
                require(text.strip() and sha(text.encode()) == digest, "damaged material for " + key)
                used[digest] = text
            lines.append("  " + name + "  " + digest)
    for digest, text in sorted(used.items()):
        lines += ["", "===== SHA-256 " + digest + " =====", text]
    return ("\n".join(lines) + "\n").encode()


def check(target, graph):
    pins = json.loads((DATA / "inputs.json").read_bytes())
    require(pins["format"] == 1 and fingerprints() == pins["inputs"], "stale notice inputs")
    result = render(target, graph)
    require(sha(result) == pins["outputs"][target], "unexpected notice bytes")
    return result


def seal():
    # Maintenance only. Review the changes before accepting new hashes.
    outputs = {}
    for target in TARGETS:
        graph = json.loads((DATA / "graphs" / (target + ".json")).read_bytes())
        outputs[target] = sha(render(target, graph))
    pins = {"format": 1, "inputs": fingerprints(), "outputs": outputs}
    (DATA / "inputs.json").write_text(json.dumps(pins, sort_keys=True, indent=2) + "\n", encoding="utf-8")


def main(args):
    if args == ["seal"]:
        seal()
        return
    action, target, path = args
    require(target in TARGETS, "unknown target")
    if action == "capture":
        graph = capture(target, Path(path))
        print(json.dumps(graph, sort_keys=True, indent=2))
    elif action == "render":
        sys.stdout.buffer.write(check(target, json.loads(Path(path).read_bytes())))
    else:
        raise ValueError("expected capture TARGET JSONL, render TARGET GRAPH or seal")


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except (KeyError, OSError, TypeError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"release notices: {error}")
