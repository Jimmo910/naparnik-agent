#!/usr/bin/env python3
"""Manifest checks of scripts/selfcheck.sh (python3 -I, stdlib only, Python 3.11+ for tomllib). Reads Cargo.toml files only: no cargo needed.

Prints "FINDING: [tag] ..." per finding and "ok: ..." lines; exit 0 (the driver counts findings).
Tags:
  [layers]  a. every workspace member is listed in scripts/layers.txt with a layer, every listed crate exists; a
               dependency between workspace crates goes to a strictly lower layer unless allowed by "allow" /
               "allow-dev"; a devonly crate is never a normal or build dependency; unknown flags or malformed lines
  [unsafe]  every crate has the flag noUnsafe or unsafeFfi, at most one the second; only that one may have its own
               [lints] table instead of the workspace's (which forbids unsafe)
  [deps]    b. banned dependencies: by flag (noterm, nonet, noexec) and by "ban" lines of scripts/layers.txt
"""
import glob
import os
import tomllib

LAYERS = "scripts/layers.txt"
KNOWN_FLAGS = {"noUnsafe", "unsafeFfi", "noterm", "nonet", "noexec", "devonly", "program"}
FLAG_DEPS = {
    "noterm": {"ratatui", "crossterm", "clap"},
    "nonet": {"reqwest", "hyper", "hyper-util", "rmcp"},
    "noexec": {"process-wrap"},
}
FLAG_TOKIO = {"nonet": "net", "noexec": "process"}


def read_layers(out):
    crates, allow, allow_dev, bans = {}, set(), set(), []
    with open(LAYERS, encoding="utf-8") as fh:
        for no, raw in enumerate(fh, 1):
            parts = raw.split("#")[0].split()
            if not parts:
                continue
            where = f"{LAYERS}:{no}"
            if parts[0] in ("allow", "allow-dev"):
                if len(parts) < 4:
                    out.append(f"[layers] {where}: \"{parts[0]} <from> <to> <reason>\" needs a reason")
                    continue
                (allow if parts[0] == "allow" else allow_dev).add((parts[1], parts[2]))
            elif parts[0] == "ban":
                if len(parts) < 3 or "#" not in raw:
                    out.append(f"[layers] {where}: \"ban <crate|lib> <dep>... # reason\" needs a dependency and a reason")
                    continue
                bans.append((parts[1], set(parts[2:]), where))
            elif len(parts) >= 2 and parts[1].isdigit():
                flags = set(parts[2:])
                for f in sorted(flags):
                    if f not in KNOWN_FLAGS and not f.startswith("pure-ui:"):
                        out.append(f"[layers] {where}: unknown flag \"{f}\"")
                crates[parts[0]] = (int(parts[1]), flags)
            else:
                out.append(f"[layers] {where}: malformed line: {raw.strip()}")
    return crates, allow, allow_dev, bans


def load(path):
    with open(path, "rb") as fh:
        return tomllib.load(fh)


def members(root):
    ws = root.get("workspace", {})
    paths = set()
    for pat in ws.get("members", []):
        paths.update(p for p in glob.glob(pat) if os.path.isfile(os.path.join(p, "Cargo.toml")))
    for pat in ws.get("exclude", []):
        paths.difference_update(glob.glob(pat))
    return sorted(paths)


def dep_tables(manifest):
    """Yield (kind, table) with kind "normal", "build" or "dev"; target-specific tables included."""
    tables = [("normal", manifest.get("dependencies", {})), ("build", manifest.get("build-dependencies", {})),
              ("dev", manifest.get("dev-dependencies", {}))]
    for spec in manifest.get("target", {}).values():
        tables += [("normal", spec.get("dependencies", {})), ("build", spec.get("build-dependencies", {})),
                   ("dev", spec.get("dev-dependencies", {}))]
    return tables


def deps(manifest, ws_deps):
    """[(kind, package name, features)] of a crate manifest; features include the inherited workspace ones."""
    res = []
    for kind, table in dep_tables(manifest):
        for key, val in table.items():
            pkg, feats = key, set()
            if isinstance(val, dict):
                if val.get("workspace"):
                    base = ws_deps.get(key, {})
                    if isinstance(base, dict):
                        pkg = base.get("package", key)
                        feats.update(base.get("features", []))
                pkg = val.get("package", pkg)
                feats.update(val.get("features", []))
            res.append((kind, pkg, feats))
    return res


def check_unsafe(crates, manifests, out):
    ffi = sorted(n for n, (_, flags) in crates.items() if "unsafeFfi" in flags)
    if len(ffi) > 1:
        out.append(f"[unsafe] only one crate may have the flag unsafeFfi, not {', '.join(ffi)}")
    for name, (_, flags) in sorted(crates.items()):
        if ("noUnsafe" in flags) == ("unsafeFfi" in flags):
            out.append(f"[unsafe] \"{name}\" needs one of the flags noUnsafe and unsafeFfi in {LAYERS}")
        lints = manifests.get(name, {}).get("lints", {})
        if name in manifests and "unsafeFfi" not in flags and lints.get("workspace") is not True:
            out.append(f"[unsafe] \"{name}\" does not take the lints of the workspace ([lints] workspace = true)")


def main():
    out = []
    if not os.path.isfile("Cargo.toml") or not os.path.isfile(LAYERS):
        print("FINDING: [layers] Cargo.toml or scripts/layers.txt is missing")
        return
    root = load("Cargo.toml")
    ws_deps = root.get("workspace", {}).get("dependencies", {})
    crates, allow, allow_dev, bans = read_layers(out)
    manifests = {}
    for path in members(root):
        m = load(os.path.join(path, "Cargo.toml"))
        name = m.get("package", {}).get("name", os.path.basename(path))
        manifests[name] = m
    for name in sorted(set(manifests) - set(crates)):
        out.append(f"[layers] workspace member \"{name}\" is not listed in {LAYERS}")
    for name in sorted(set(crates) - set(manifests)):
        out.append(f"[layers] \"{name}\" is listed in {LAYERS} but is not a workspace member")
    for a, b in sorted(allow | allow_dev):
        if a not in crates or b not in crates:
            out.append(f"[layers] allow line {a} -> {b} names a crate that is not listed")
    check_unsafe(crates, manifests, out)
    lib_crates = {n for n, (_, f) in crates.items() if "program" not in f}
    for name, m in sorted(manifests.items()):
        if name not in crates:
            continue
        layer, flags = crates[name]
        banned = {}
        for flag, names in FLAG_DEPS.items():
            if flag in flags:
                for d in names:
                    banned[d] = f"flag {flag}"
        for who, names, where in bans:
            if who == name or (who == "lib" and name in lib_crates):
                for d in names:
                    banned[d] = f"ban line {where}"
        for kind, dep, feats in deps(m, ws_deps):
            if dep in crates:
                dl, dflags = crates[dep]
                if kind != "dev" and "devonly" in dflags:
                    out.append(f"[layers] \"{name}\" has \"{dep}\" as a {kind} dependency; \"{dep}\" is devonly")
                    continue
                if dl < layer:
                    pass
                elif kind == "dev" and (name, dep) in allow_dev:
                    pass
                elif kind != "dev" and (name, dep) in allow:
                    pass
                else:
                    out.append(f"[layers] \"{name}\" (layer {layer}) depends on \"{dep}\" (layer {dl}, {kind}); "
                               f"dependencies go to strictly lower layers (or add an allow line with a reason)")
            if kind != "dev" and dep in banned:
                out.append(f"[deps] \"{name}\" depends on \"{dep}\" ({kind}), banned by {banned[dep]}")
            if kind != "dev" and dep == "tokio":
                for flag, feat in FLAG_TOKIO.items():
                    if flag in flags and feat in feats:
                        out.append(f"[deps] \"{name}\" enables tokio feature \"{feat}\", banned by flag {flag}")
    for line in out:
        print("FINDING: " + line)
    if not any(o.startswith("[layers]") for o in out):
        print(f"ok: layers ({len(crates)} crates, {len(allow)} allow, {len(allow_dev)} allow-dev)")
    if not any(o.startswith("[deps]") for o in out):
        print(f"ok: deps ({len(bans)} ban lines)")


main()
