#!/usr/bin/env python3
"""Source checks of scripts/selfcheck.sh over crates/*/src (python3 -I, stdlib only, Python 3.9+).

Prints "FINDING: [tag] ..." per finding and "ok: ..." / "note: ..." lines; exit 0 (the driver counts findings).
Run from the repository root:  python3 -I scripts/selfcheck_rust.py [--report]
  --report  also print every measured file and function over the limits (to fill the allowlist by hand)

Tags (scripts/selfcheck.sh letters):
  [size]    c. production lines per file <= 500, per function <= 100; allowlist entries "file"/"fn" may only shrink
  [global]  d. static / static mut / thread_local! / LazyLock / OnceLock / OnceCell / lazy_static! / env::set_var /
               env::remove_var in production code only in allowlisted files, with the exact count
  [env]     e. std::env::var* reads only in allowlisted files, with the exact count
  [clock]   e. SystemTime::now / Instant::now only in allowlisted files, with the exact count
  [panic]   g. .unwrap() / .expect( / panic! / todo! / unimplemented! / dbg! in production code
  [ru]      h. Cyrillic string literals in production code only in text.rs modules or allowlisted files (exact count);
               model_text.rs modules are checked by [model-text] instead
  [model-text] i. a model_text.rs module (texts sent to the model, English) has no Cyrillic letter anywhere in the
               file, except the words listed for it by a "model-ru" entry (1C terms); a listed word that is gone is a
               finding too (the list only shrinks)
  [unsafe]  layers.txt flag noUnsafe: no `unsafe` in production code of the crate; flag unsafeFfi: a "SAFETY:" comment
            right above the statement of every `unsafe` block (clippy checks it only on the system the code is for)
  [noexec]  layers.txt flag noexec: no Command::new / process::Command / CommandWrap in production code
  [line-output] line dialogue: send output through the editor
  [pure-ui] layers.txt flag pure-ui:<dir>: files under <crate>/<dir> do no I/O, read no clock or environment, start no
            processes, threads or async runtime; crossterm only for its event types
  [allow]   a malformed or stale entry of scripts/allowlist.txt

What "production code" is: the files under crates/*/src, minus
  - files whose first item is #![cfg(test)], and files declared as "#[cfg(test)] mod x;" (x.rs / x/mod.rs next to the
    declaring module, or under its own directory for a non-mod.rs file),
  - every item that follows #[cfg(test)] or #[cfg(all(test, ...))]: from the attribute to the ";" that ends the item
    or to the "}" that closes its first top-level brace (so a whole `mod tests { ... }`, a `thread_local! { ... }`, a
    single fn or use is dropped). #[cfg(any(test, ...))] is production (it is also built without test).
Tests under crates/*/tests are never scanned.

Counting method ("production lines", rule c): comments (line, doc and nested block comments) and the contents of
string, byte-string, raw-string and char literals are removed first by a small lexer (lifetimes are told from char
literals by the closing quote); test items are then cut out on that stripped text, so braces inside strings or comments
never confuse the brace matcher. A production line is a line with some code left after that: blank lines and
comment-only lines do not count (the same convention as clippy::too_many_lines, so documentation never pushes a file
over the limit). A multi-line string counts as one line (its first). A function is "fn <name>" in production code up
to its body's closing brace (matched on the stripped text); its length is the number of production lines from the
line with the opening "{" to the line with the closing "}". A nested fn is measured on its own and also counted in its
parent. Functions without a body (trait declarations) are skipped. Checked by hand against 5 functions on 18.12 (see
docs/QUALITY-GATES.md).

Allowlist (scripts/allowlist.txt), one entry per line, "#" starts a comment:
  file   <path> <max-lines>                  rule c, file over 500
  fn     <path> <fn-name> <max-lines>        rule c, every fn of that name in the file
  global <path> <count> <reason...>          rule d
  env    <path> <count> <reason...>          rule e
  clock  <path> <count> <reason...>          rule e
  panic  <path> <count> <reason...>          rule g
  ru     <path> <count> <reason...>          rule h
  model-ru <path> <word,word,...> <reason...>  rule i: Cyrillic words allowed in that model_text.rs
"Only shrinks": a measured value above the allowance is a finding (the file grew); for file/fn a value more than 10
lines below the allowance is a finding too (lower the allowance), and so is a value back under the limit (remove the
entry). For counted entries the count must match exactly: fewer is a finding (lower or remove), more is a finding.
An entry for a file or function that no longer exists is a finding.
"""
import os
import re
import sys

FILE_LIMIT = 500
FN_LIMIT = 100
SLACK = 10  # allowance may exceed the measured value by at most this many lines
ALLOWLIST = "scripts/allowlist.txt"
LAYERS = "scripts/layers.txt"

RAW_START = re.compile(r'(?:b|c)?r(#*)"')
CHAR_LIT = re.compile(r"(?:b)?'(?:\\(?:u\{[0-9a-fA-F]{1,6}\}|x[0-9a-fA-F]{2}|.)|[^\\'\n])'")
CFG_TEST = re.compile(r"#\s*\[\s*cfg\s*\(\s*(?:test|all\s*\((?:[^()]*,\s*)?test\s*(?:,[^()]*)?\))\s*\)\s*\]")
INNER_CFG_TEST = re.compile(r"#!\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]")
MOD_DECL = re.compile(r"\bmod\s+([A-Za-z_]\w*)\s*;")
FN_DEF = re.compile(r"\bfn\s+([A-Za-z_]\w*)")
CYRILLIC = re.compile("[\u0400-\u04ff]")
CYRILLIC_WORD = re.compile("[\u0400-\u04ff]+")
MODEL_TEXT = "model_text.rs"

GLOBAL = re.compile(r"^\s*(?:pub(?:\s*\([^)]*\))?\s+)?static\s|\bthread_local!|\bLazyLock\b|\bOnceLock\b|\bOnceCell\b"
                    r"|\blazy_static!|\benv::set_var\b|\benv::remove_var\b")
ENV = re.compile(r"\benv::(?:var|var_os|vars|vars_os)\b")
CLOCK = re.compile(r"\b(?:SystemTime|Instant)::now\b")
PANIC = re.compile(r"\.unwrap\(\)|\.expect\(|\bpanic!|\btodo!|\bunimplemented!|\bdbg!")
UNSAFE = re.compile(r"\bunsafe\b")
UNSAFE_BLOCK = re.compile(r"\bunsafe\s*\{")
EXEC = re.compile(r"\bCommand::new\b|\bprocess::Command\b|\bCommandWrap\b")
PURE_UI = re.compile(r"\b(?:std|tokio)::(?:fs|io|env|process|net|thread)\b|\btokio::|\b(?:Instant|SystemTime)::now\b"
                     r"|\bcrossterm::(?!event::)|\bEventStream\b|\bevent::(?:read|poll)\b|\be?print(?:ln)?!")
USE_LINE = re.compile(r"^\s*(?:pub(?:\s*\([^)]*\))?\s+)?use\s")


# ------------------------------------------------------------------------------------------------ lexer
def strip(text):
    """Return (code, strings): code is text with comments and literal contents removed (a literal becomes "" or ''),
    newlines kept so line numbers stay; strings is [(line, content)] of every string literal."""
    out, strings = [], []
    i, n, line = 0, len(text), 1
    while i < n:
        c = text[i]
        if c == "\n":
            out.append(c); line += 1; i += 1
        elif text.startswith("//", i):
            j = text.find("\n", i)
            i = n if j < 0 else j
        elif text.startswith("/*", i):
            depth, i = 1, i + 2
            while i < n and depth:
                if text.startswith("/*", i):
                    depth += 1; i += 2
                elif text.startswith("*/", i):
                    depth -= 1; i += 2
                else:
                    if text[i] == "\n":
                        out.append("\n"); line += 1
                    i += 1
        elif (c in "bcr") and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")) and RAW_START.match(text, i):
            m = RAW_START.match(text, i)
            end = text.find('"' + m.group(1), m.end())
            end = n if end < 0 else end
            body = text[m.end():end]
            strings.append((line, body))
            out.append('""' + "\n" * body.count("\n")); line += body.count("\n")
            i = end + 1 + len(m.group(1))
        elif c == '"' or (c in "bc" and text.startswith('"', i + 1)
                          and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_"))):
            i = i + 1 if c == '"' else i + 2
            start, buf = line, []
            while i < n and text[i] != '"':
                if text[i] == "\\":
                    buf.append(text[i:i + 2]); i += 2
                    continue
                buf.append(text[i]); i += 1
            body = "".join(buf)
            strings.append((start, body))
            out.append('""' + "\n" * body.count("\n")); line += body.count("\n")
            i += 1
        elif c in "'b" and CHAR_LIT.match(text, i) and (c == "'" or i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")):
            i = CHAR_LIT.match(text, i).end()
            out.append("''")
        else:
            out.append(c); i += 1
    return "".join(out), strings


def item_end(code, pos):
    """End offset of the item that starts at pos (after a #[cfg(test)]): its ';' at depth 0 before any brace, or the
    '}' that closes its first top-level brace (plus a directly following ';')."""
    paren = brace = 0
    seen_brace = False
    i, n = pos, len(code)
    while i < n:
        c = code[i]
        if c in "([":
            paren += 1
        elif c in ")]":
            paren -= 1
        elif c == "{":
            brace += 1; seen_brace = True
        elif c == "}":
            brace -= 1
            if seen_brace and brace == 0 and paren == 0:
                j = i + 1
                while j < n and code[j] in " \t":
                    j += 1
                return j + 1 if j < n and code[j] == ";" else i + 1
        elif c == ";" and paren == 0 and brace == 0 and not seen_brace:
            return i + 1
        i += 1
    return n


def cut_tests(code):
    """Blank out test items in stripped code (newlines kept). Returns (code, [test module names declared with ';'])."""
    chars = list(code)
    mods = []
    pos = 0
    while True:
        m = CFG_TEST.search(code, pos)
        if not m:
            break
        end = item_end(code, m.end())
        mods += MOD_DECL.findall(code[m.end():end]) if not re.search(r"\{", code[m.end():end]) else []
        for k in range(m.start(), end):
            if chars[k] != "\n":
                chars[k] = " "
        pos = end
    return "".join(chars), mods


class Source:
    """One .rs file: stripped production code lines and string literals."""

    def __init__(self, path, rel):
        with open(path, encoding="utf-8", errors="replace") as fh:
            self.text = fh.read()
        self.rel = rel
        code, self.strings = strip(self.text)
        self.whole_test = bool(INNER_CFG_TEST.search(code[:2000]))
        self.code, self.test_mods = cut_tests(code)
        self.lines = self.code.split("\n")

    def prod_lines(self):
        return [(no, s) for no, s in enumerate(self.lines, 1) if s.strip()]

    def count(self):
        return len(self.prod_lines())

    def is_prod_line(self, no):
        return 0 < no <= len(self.lines) and bool(self.lines[no - 1].strip())

    def functions(self):
        """[(name, start_line, length)] of functions with a body."""
        res = []
        code = self.code
        starts = [0]
        for k, ch in enumerate(code):
            if ch == "\n":
                starts.append(k + 1)

        def line_of(off):
            lo, hi = 0, len(starts) - 1
            while lo < hi:
                mid = (lo + hi + 1) // 2
                if starts[mid] <= off:
                    lo = mid
                else:
                    hi = mid - 1
            return lo + 1

        for m in FN_DEF.finditer(code):
            i, n, paren = m.end(), len(code), 0
            open_at = None
            while i < n:
                c = code[i]
                if c in "([":
                    paren += 1
                elif c in ")]":
                    paren -= 1
                elif c == ";" and paren == 0:
                    break
                elif c == "{" and paren == 0:
                    open_at = i
                    break
                i += 1
            if open_at is None:
                continue
            depth, j = 0, open_at
            while j < n:
                if code[j] == "{":
                    depth += 1
                elif code[j] == "}":
                    depth -= 1
                    if depth == 0:
                        break
                j += 1
            a, b = line_of(open_at), line_of(j)
            length = sum(1 for no in range(a, b + 1) if self.is_prod_line(no))
            res.append((m.group(1), line_of(m.start()), length))
        return res


# ------------------------------------------------------------------------------------------------ inputs
def read_layers():
    """{crate: set(flags)} from scripts/layers.txt (layers themselves are checked by selfcheck_ws.py)."""
    crates = {}
    if not os.path.isfile(LAYERS):
        return crates
    with open(LAYERS, encoding="utf-8") as fh:
        for raw in fh:
            parts = raw.split("#")[0].split()
            if len(parts) >= 2 and parts[1].isdigit():
                crates[parts[0]] = set(parts[2:])
    return crates


def read_allowlist(out):
    entries = {k: {} for k in ("file", "fn", "global", "env", "clock", "panic", "ru", "model-ru")}
    if not os.path.isfile(ALLOWLIST):
        return entries
    with open(ALLOWLIST, encoding="utf-8") as fh:
        for no, raw in enumerate(fh, 1):
            parts = raw.split("#")[0].split()
            if not parts:
                continue
            kind = parts[0]
            try:
                if kind == "file" and len(parts) == 3:
                    entries["file"][parts[1]] = int(parts[2])
                elif kind == "fn" and len(parts) == 4:
                    entries["fn"][(parts[1], parts[2])] = int(parts[3])
                elif kind == "model-ru" and len(parts) >= 4:
                    entries[kind][parts[1]] = set(w for w in parts[2].split(",") if w)
                elif kind in ("global", "env", "clock", "panic", "ru") and len(parts) >= 4:
                    entries[kind][parts[1]] = int(parts[2])
                else:
                    raise ValueError
            except ValueError:
                out.append(f"[allow] {ALLOWLIST}:{no}: malformed entry (counted kinds need a reason): {raw.strip()}")
    return entries


def crate_dirs():
    """[(crate name, crate dir)] of crates/*/Cargo.toml (name read from the [package] table)."""
    res = []
    if not os.path.isdir("crates"):
        return res
    for d in sorted(os.listdir("crates")):
        manifest = os.path.join("crates", d, "Cargo.toml")
        if not os.path.isfile(manifest):
            continue
        name = d
        with open(manifest, encoding="utf-8") as fh:
            m = re.search(r'^\s*name\s*=\s*"([^"]+)"', fh.read(), re.M)
        if m:
            name = m.group(1)
        res.append((name, os.path.join("crates", d)))
    return res


def sources(crate_dir):
    """Production Source objects of crate_dir/src (test module files dropped)."""
    src = os.path.join(crate_dir, "src")
    files = []
    for d, dirs, names in os.walk(src):
        dirs.sort()
        for f in sorted(names):
            if f.endswith(".rs"):
                p = os.path.join(d, f)
                files.append(Source(p, p.replace(os.sep, "/")))
    test_files = set()
    for s in files:
        base = os.path.dirname(s.rel)
        stem = os.path.splitext(os.path.basename(s.rel))[0]
        here = base if stem in ("mod", "lib", "main") else base + "/" + stem
        for mod in s.test_mods:
            test_files.add(f"{here}/{mod}.rs")
            test_files.add(f"{here}/{mod}/")
    res = []
    for s in files:
        if s.whole_test or s.rel in test_files or any(s.rel.startswith(t) for t in test_files if t.endswith("/")):
            continue
        res.append(s)
    return res


# ------------------------------------------------------------------------------------------------ checks
def scan_counted(srcs, rx, kind, allow, out, what, skip_use=False):
    found = {}
    for s in srcs:
        for no, line in s.prod_lines():
            if skip_use and USE_LINE.match(line):
                continue
            if rx.search(line):
                found.setdefault(s.rel, []).append(no)
    for rel, nos in sorted(found.items()):
        lim = allow.get(rel)
        if lim is None:
            out.append(f"[{kind}] {rel}:{nos[0]}: {what} ({len(nos)} line(s): {', '.join(map(str, nos))}); "
                       f"not in {ALLOWLIST} (pass it as a parameter, or add \"{kind} {rel} {len(nos)} <reason>\")")
        elif len(nos) > lim:
            out.append(f"[{kind}] {rel}: {len(nos)} line(s) with {what}, allowlist says {lim} (lines {', '.join(map(str, nos))})")
        elif len(nos) < lim:
            out.append(f"[{kind}] {rel}: only {len(nos)} line(s) with {what} now, lower \"{kind} {rel} {lim}\" to {len(nos)}")
    for rel, lim in sorted(allow.items()):
        if rel not in found:
            out.append(f"[{kind}] {rel}: no {what} left, remove \"{kind} {rel} {lim}\" from {ALLOWLIST}")
    return found


def check_sizes(srcs, allow, out, report):
    files_seen, fns_seen = set(), set()
    for s in srcs:
        n = s.count()
        lim = allow["file"].get(s.rel)
        files_seen.add(s.rel)
        if report and n > FILE_LIMIT:
            print(f"report: file {s.rel} {n}")
        if lim is None:
            if n > FILE_LIMIT:
                out.append(f"[size] {s.rel}: {n} production lines > {FILE_LIMIT}; split the file")
        elif n > lim:
            out.append(f"[size] {s.rel}: {n} production lines > allowlisted {lim}; the file may only shrink")
        elif n <= FILE_LIMIT:
            out.append(f"[size] {s.rel}: {n} production lines, back under {FILE_LIMIT}: remove \"file {s.rel}\" from {ALLOWLIST}")
        elif lim - n > SLACK:
            out.append(f"[size] {s.rel}: {n} production lines, allowance {lim} is {lim - n} too high: lower it to {n}")
        longest = {}
        for name, line, length in s.functions():
            if length > longest.get(name, (0, 0))[0]:
                longest[name] = (length, line)
        for name, (length, line) in sorted(longest.items()):
            key = (s.rel, name)
            lim = allow["fn"].get(key)
            fns_seen.add(key)
            if report and length > FN_LIMIT:
                print(f"report: fn {s.rel} {name} {length} (line {line})")
            if lim is None:
                if length > FN_LIMIT:
                    out.append(f"[size] {s.rel}:{line}: fn {name} has {length} lines > {FN_LIMIT}; split it")
            elif length > lim:
                out.append(f"[size] {s.rel}:{line}: fn {name} has {length} lines > allowlisted {lim}; it may only shrink")
            elif length <= FN_LIMIT:
                out.append(f"[size] {s.rel}:{line}: fn {name} has {length} lines, back under {FN_LIMIT}: remove its entry")
            elif lim - length > SLACK:
                out.append(f"[size] {s.rel}:{line}: fn {name} has {length} lines, allowance {lim} is {lim - length} too high: lower it to {length}")
    for rel in sorted(set(allow["file"]) - files_seen):
        out.append(f"[size] {rel}: allowlisted file does not exist (or is test code); remove its entry")
    for rel, name in sorted(set(allow["fn"]) - fns_seen):
        out.append(f"[size] {rel}: allowlisted fn {name} not found; remove its entry")


def without_safety_comment(rel):
    """Lines of `rel` with an `unsafe` block and no "SAFETY:" in the comment above its statement."""
    with open(rel, encoding="utf-8") as fh:
        lines = [line.strip() for line in fh]
    for no, line in enumerate(lines, 1):
        if not UNSAFE_BLOCK.search(line) or line.startswith("//"):
            continue
        above = no - 2
        while above >= 0 and lines[above] and not lines[above].startswith("//") and not lines[above].endswith((";", "{", "}")):
            above -= 1  # the first lines of the same statement
        comment = []
        while above >= 0 and lines[above].startswith("//"):
            comment.append(lines[above])
            above -= 1
        if not any("SAFETY:" in c for c in comment):
            yield no


# The streams themselves are also needed for is_terminal() and as inputs to
# the editor's writer. Match direct writes, including calls split over lines.
STD_STREAM = r"(?:(?:std\s*::\s*)?io\s*::\s*)?std(?:out|err)\s*\(\s*\)"
WRITE_MACRO = r"\bwrite(?:ln)?\s*!\s*[(\[{]\s*(?:&\s*(?:mut\s+)?)?"
STREAM_LOCK = r"(?:\.\s*lock\s*\(\s*\)\s*)?"
WRITE_METHOD = r"\s*" + STREAM_LOCK + r"\.\s*write(?:_all|_fmt)?\s*\("
DIRECT_OUTPUT = re.compile(
    r"\be?print(?:ln)?\s*!|"
    + WRITE_MACRO + r"(?:::\s*)?" + STD_STREAM + r"|\b" + STD_STREAM + WRITE_METHOD
)
STREAM_VALUE = re.compile(r"(?:&\s*(?:mut\s+)?)?(?:::\s*)?" + STD_STREAM + r"\s*" + STREAM_LOCK + ";")
LOCAL_OUTPUT = re.compile(
    r"[{}]|\blet\s+(?:mut\s+)?(?P<name>\w+)\s*(?::[^;={}]+)?=\s*"
    r"|(?=" + WRITE_MACRO + r"(?P<macro>\w+)\s*" + STREAM_LOCK + r"[,\])}])"
    r"|(?<!\.)\b(?P<method>\w+)" + WRITE_METHOD
)
LINE_OUTPUT = {"src/commands/repl.rs", "src/mcp.rs", "src/ancestry.rs", "src/session/shutdown.rs"}


def line_output(code):
    """Track simple let bindings in their block, including shadowing by the editor's writer."""
    yield from DIRECT_OUTPUT.finditer(code)
    scopes = [set()]
    for hit in LOCAL_OUTPUT.finditer(code):
        if hit[0] == "{":
            scopes.append(scopes[-1].copy())
        elif hit[0] == "}":
            if len(scopes) > 1:
                scopes.pop()
        elif name := hit["name"]:
            if STREAM_VALUE.match(code, hit.end()):
                scopes[-1].add(name)
            else:
                scopes[-1].discard(name)
        elif (hit["macro"] or hit["method"]) in scopes[-1]:
            yield hit


def check_flags(crate, flags, srcs, out):
    pure_dirs = [f.split(":", 1)[1].strip("/") for f in flags if f.startswith("pure-ui:")]
    for s in srcs:
        if "unsafeFfi" in flags:
            out.extend(f"[unsafe] {s.rel}:{no}: unsafe without a SAFETY comment" for no in without_safety_comment(s.rel))
        for no, line in s.prod_lines():
            if "noUnsafe" in flags and UNSAFE.search(line):
                out.append(f"[unsafe] {s.rel}:{no}: unsafe in crate \"{crate}\" (flag noUnsafe)")
            if "noexec" in flags and EXEC.search(line):
                out.append(f"[noexec] {s.rel}:{no}: starts a process in crate \"{crate}\" (flag noexec): {line.strip()}")
        in_crate = s.rel.split("/", 2)[2]  # crates/<dir>/src/... -> src/...
        if "program" in flags and (in_crate in LINE_OUTPUT or in_crate.startswith("src/commands/repl/")):
            for hit in line_output(s.code):
                no = s.code.count("\n", 0, hit.start()) + 1
                out.append(f"[line-output] {s.rel}:{no}: use the line dialogue writer")
        for d in pure_dirs:
            if in_crate.startswith(d + "/"):
                for no, line in s.prod_lines():
                    m = PURE_UI.search(line)
                    if m:
                        out.append(f"[pure-ui] {s.rel}:{no}: \"{m.group(0)}\" in the pure state machine ({d}/): I/O, clock, "
                                   "environment, processes and threads belong to the host; pass values in")


def check_ru(srcs, allow, out):
    found = {}
    for s in srcs:
        if os.path.basename(s.rel) in ("text.rs", MODEL_TEXT):
            continue
        for line, body in s.strings:
            if CYRILLIC.search(body) and s.is_prod_line(line):
                found.setdefault(s.rel, []).append(line)
    for rel, nos in sorted(found.items()):
        lim = allow.get(rel)
        if lim is None:
            out.append(f"[ru] {rel}:{nos[0]}: {len(nos)} Russian string literal(s) outside a text.rs module "
                       f"(lines {', '.join(map(str, nos[:10]))}); move user-facing texts to text.rs")
        elif len(nos) > lim:
            out.append(f"[ru] {rel}: {len(nos)} Russian string literals, allowlist says {lim}")
        elif len(nos) < lim:
            out.append(f"[ru] {rel}: only {len(nos)} Russian string literals now, lower \"ru {rel} {lim}\" to {len(nos)}")
    for rel, lim in sorted(allow.items()):
        if rel not in found:
            out.append(f"[ru] {rel}: no Russian string literals left, remove \"ru {rel} {lim}\" from {ALLOWLIST}")
    return found


def check_model_text(srcs, allow, out):
    """i. Cyrillic in model_text.rs (whole file: code, strings, comments and tests) only as allowlisted words."""
    seen = set()
    for s in srcs:
        if os.path.basename(s.rel) != MODEL_TEXT:
            continue
        seen.add(s.rel)
        allowed = allow.get(s.rel, set())
        found = {}
        for no, line in enumerate(s.text.split("\n"), 1):
            for word in CYRILLIC_WORD.findall(line):
                found.setdefault(word, no)
        for word, no in sorted(found.items(), key=lambda kv: kv[1]):
            if word not in allowed:
                out.append(f"[model-text] {s.rel}:{no}: Cyrillic \"{word}\" in a text sent to the model; write it in "
                           "English (user-facing texts belong in text.rs)")
        for word in sorted(allowed - set(found)):
            out.append(f"[model-text] {s.rel}: \"{word}\" is no longer used, remove it from the model-ru entry")
    for rel in sorted(set(allow) - seen):
        out.append(f"[model-text] {rel}: no such model_text.rs module, remove its model-ru entry from {ALLOWLIST}")


def main():
    report = "--report" in sys.argv[1:]
    out = []
    allow = read_allowlist(out)
    flags = read_layers()
    srcs_all = []
    for crate, d in crate_dirs():
        srcs = sources(d)
        srcs_all += srcs
        check_flags(crate, flags.get(crate, set()), srcs, out)
    check_sizes(srcs_all, allow, out, report)
    scan_counted(srcs_all, GLOBAL, "global", allow["global"], out, "global state", skip_use=True)
    scan_counted(srcs_all, ENV, "env", allow["env"], out, "an environment read")
    scan_counted(srcs_all, CLOCK, "clock", allow["clock"], out, "a wall/monotonic clock read")
    scan_counted(srcs_all, PANIC, "panic", allow["panic"], out, "unwrap/expect/panic!/todo!/unimplemented!/dbg!")
    check_ru(srcs_all, allow["ru"], out)
    check_model_text(srcs_all, allow["model-ru"], out)
    for line in out:
        print("FINDING: " + line)
    tags = {o.split("]")[0] + "]" for o in out}
    names = {"[size]": "size", "[global]": "global", "[env]": "env", "[clock]": "clock", "[panic]": "panic",
             "[ru]": "ru", "[model-text]": "model-text", "[unsafe]": "unsafe", "[noexec]": "noexec", "[pure-ui]": "pure-ui",
             "[line-output]": "line-output", "[allow]": "allow"}
    counts = {k: len(v) for k, v in allow.items()}
    for tag, name in names.items():
        if tag not in tags:
            extra = ""
            if name == "size":
                extra = f" ({len(srcs_all)} files; allowlisted: {counts['file']} files, {counts['fn']} functions)"
            elif name in counts:
                extra = f" (allowlisted files: {counts[name]})"
            print(f"ok: {name}{extra}")


main()
