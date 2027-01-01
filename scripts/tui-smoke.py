#!/usr/bin/env python3
"""Pty smoke test of the TUI: the real `naparnik` binary in a pseudo-terminal, its screen kept by
the `pyte` terminal emulator (which answers cursor position queries, `ESC[6n`, as a terminal does).

Driven by the ignored Rust test `crates/naparnik-cli/tests/tui_pty.rs`, which starts the scripted
mock server and passes a JSON file:
    {"binary": path, "cwd": dir, "env": {..}, "scenario": "turn" | "comment-tab" | "no-cursor-reply" | "no-key" |
     "phrases" | "scroll" | "scroll-sigterm" | "mouse-off" | "line-queue" | "line-trust" |
     "line-lf" | "line-edit" | "line-missing" | "line-interrupt" | "line-stream" | "line-draft" |
     "line-permission" | "line-typing" | "line-burst" | "line-correct" | "line-escape" |
     "line-pastes" | "line-help" | "line-rewind" | "field"}
`scripts/pty-smoke.sh` runs it on Linux and macOS (see there for the venv with pyte).

Scenarios:
- turn: start; type a message; the streamed answer shows on the screen; the terminal shrinks
  during the turn; the approval dialog appears and is answered by `y`, sent alone once the dialog
  is stable: the spinner of the tool line has moved twice since the dialog appeared (the program's
  ticks run, so its answer delay has started) and 0.6 s more have passed (the dialog ignores answer
  keys for 0.5 s, and fast key bursts count as a paste). If the dialog is still there 3 s later,
  `y` is sent once more (only while the dialog shows: a second `y` never reaches the input field
  that way); if the spinner stops, the program itself stalled and the test says so. The final answer;
  idle, at most one empty row between the history and the input field (the viewport shrinks to
  what it shows); `/status`; Ctrl+D ends with exit code 0 and the viewport cleared. After
  start-up the program must never ask for the cursor position.
- comment-tab: the paste hint stays with the question until the comment opens.
- no-cursor-reply: the adaptive screen starts and exits without any cursor query or reply;
  cooked mode and the main screen are restored, and the transcript survives.
- no-key: a clean machine without a key opens the local wizard; /exit returns 0 with the
  terminal in cooked mode (the Rust test checks the words on the screen).
- phrases: a phrase about agents is typed, pasted and recalled from the history; each is answered
  (the Rust test checks the bytes the server got).
- scroll, scroll-sigterm: `/help` fills a small screen; the wheel and the keys scroll it and leave
  the input field alone; a drag over a row copies it; `/mouse` switches the mouse reporting off and
  on. After a 0.5 s stop the command waits in the field for confirmation. Ctrl+D or SIGTERM
  ends with the mouse reporting off before the main screen is back.
- line-queue: lines typed while the answer streams and at the approval question wait for
  the model. A paste ending in a separate y neither answers nor joins the queue.
- line-trust: the same paste at the trust question of the line dialogue.
- line-lf: sendline-style writes and separate line feeds in the line dialogue.
- line-edit: edit wrapped input, resize a suspended job, send a file path as plain text.
- line-missing: send a quoted path as text after the file check.
- line-interrupt: Ctrl+Z without job control, Ctrl+D and Ctrl+C during a turn.
- line-stream, line-draft, line-permission: keep the draft visible below output and restore it after a question.
- line-typing, line-burst, line-correct: keep editing a draft while a question opens, then answer independently.
- line-escape: read the wait time and cancel the permission question with Esc.
- line-pastes: insert two refused pastes at the cursor of an existing draft.
- line-help, line-rewind: keep reports and a wrapped draft on separate rows.
- mouse-off: with `mouse = false` in the settings the mouse reporting is never switched on.
- field: a `!` command runs and shows its output; Ctrl+G runs a real editor that leaves the
  terminal in raw mode, the screen is drawn again with its text and the terminal is in cooked mode
  after the exit; Ctrl+R finds the command; a second run recalls it with Up.

Exit code 0 when every check passed; on failure the screen is printed. The last line of the
output is `RESULT <json>` (screen text, counters) for the Rust test.
"""

import base64
import fcntl
import glob
import json
import os
import pty
import re
import select
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time

import pyte

CPR = b"\x1b[6n"
ALT_ENTER = b"\x1b[?1049h"
ALT_LEAVE = b"\x1b[?1049l"
INPUT_HINT = "Сообщение (/ команды, @ файлы)"
STATUS_BAR_MARKS = ("✓ доверенный", "✗ недоверенный")
# Gap between typed keys.
KEY_GAP = 0.03
SUBMIT_GAP = 0.1
DRAFT_GAP = 1.8  # allow for the quiet interval after editing a draft
# The tool line of the approval in the `turn` scenario and its spinner (braille frames).
APPROVAL_TOOL_LINE = "run_command echo smoke-ok"
# SGR mouse reports (button 64: the wheel up, 65: down, 0: the left button) and scrolling keys.
WHEEL_UP = b"\x1b[<64;10;5M"
WHEEL_DOWN = b"\x1b[<65;10;5M"
CLICK = b"\x1b[<0;10;5M\x1b[<0;10;5m"
OSC52 = re.compile(rb"\x1b\]52;c;([A-Za-z0-9+/=]*)\x07")
SHIFT_UP = b"\x1b[1;2A"
CTRL_HOME = b"\x1b[1;5H"
CTRL_END = b"\x1b[1;5F"
SCREEN_MODES = re.compile(rb"\x1b\[\?(1000|1002|1003|1005|1006|1015|1049)([hl])")
# The separator above the input field while the dialogue is scrolled up.
SCROLLED = "↓ Ctrl+End - в конец"


class Failure(Exception):
    pass


def foreground_job():
    """Stand in for an interactive shell. Only the child returns to exec the program."""
    check(os.environ.get("GITHUB_ACTIONS") == "true", "CI only")
    signal.signal(signal.SIGTTOU, signal.SIG_IGN)
    pid = os.fork()
    if pid == 0:
        os.setpgid(0, 0)
        os.tcsetpgrp(0, os.getpgrp())
        signal.signal(signal.SIGTTOU, signal.SIG_DFL)
        return
    _, status = os.waitpid(pid, os.WUNTRACED)
    if not os.WIFSTOPPED(status):
        os._exit(1)
    try:
        check(os.WSTOPSIG(status) == signal.SIGTSTP, "expected a job control stop")
        os.tcsetpgrp(0, os.getpgrp())
        os.write(1, b"job stopped\n")
        os.read(0, 1)  # The driver resizes the terminal before pressing Enter.
        os.tcsetpgrp(0, pid)
        os.kill(pid, signal.SIGCONT)
    except BaseException:
        os.kill(pid, signal.SIGKILL)
        os.waitpid(pid, 0)
        raise
    _, status = os.waitpid(pid, 0)
    os._exit(os.waitstatus_to_exitcode(status))


class Tui:
    def __init__(self, cfg, cols, rows, answer_queries=True):
        self.screen = pyte.Screen(cols, rows)
        self.stream = pyte.ByteStream(self.screen)
        self.primary = self.screen
        self.primary_stream = self.stream
        self.sequence_tail = b""
        self.queries = 0
        self.tail = b""
        self.alt_events = []
        self.raw = b""
        self.status = None
        self.closed = False
        self.resume_at = None
        self.t0 = time.time()
        gate_r, gate_w = os.pipe()
        pid, master = pty.fork()
        if pid == 0:
            try:
                os.close(gate_w)
                os.read(gate_r, 1)  # wait until the window size is set
                os.chdir(cfg["cwd"])
                if cfg["scenario"] == "line-edit":
                    foreground_job()
                os.execve(cfg["binary"], [cfg["binary"], *cfg.get("args", [])], cfg["env"])
            finally:
                os._exit(127)
        os.close(gate_r)
        self.pid, self.master = pid, master
        self.set_winsize(rows, cols)
        if answer_queries:
            self.screen.write_process_input = lambda reply: os.write(master, reply.encode())
        else:
            self.screen.write_process_input = lambda reply: None
        os.write(gate_w, b"x")
        os.close(gate_w)

    def log(self, message):
        print(f"[{time.time() - self.t0:6.2f}] {message}", flush=True)

    def set_winsize(self, rows, cols):
        fcntl.ioctl(self.master, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))

    def text(self):
        return "\n".join(line.rstrip() for line in self.screen.display)

    def reap(self):
        if self.status is None:
            pid, status = os.waitpid(self.pid, os.WNOHANG)
            if pid:
                self.status = os.waitstatus_to_exitcode(status)

    def stall(self, seconds):
        """Stops the program for `seconds`, as a loaded machine that gives it no time does: what is
        typed meanwhile waits in the terminal and is then read at once."""
        self.log(f"the program is stopped for {seconds} s")
        os.kill(self.pid, signal.SIGSTOP)
        self.resume_at = time.time() + seconds

    def read_once(self, timeout):
        if self.resume_at is not None and time.time() >= self.resume_at:
            self.resume_at = None
            os.kill(self.pid, signal.SIGCONT)
            self.log("the program goes on")
        if self.closed:
            self.reap()
            time.sleep(timeout)
            return
        if not select.select([self.master], [], [], timeout)[0]:
            self.reap()
            return
        try:
            data = os.read(self.master, 65536)
        except OSError:
            data = b""
        if not data:
            self.closed = True
            return
        self.raw += data
        joined = self.tail + data
        found = joined.count(CPR, max(0, len(self.tail) - len(CPR) + 1))
        if found:
            self.queries += found
            self.log(f"cursor position query x{found}")
        self.tail = joined[-(len(CPR) - 1):]
        self.feed(data)

    def feed(self, data):
        """Route DEC 1049 ourselves: pyte has only one screen buffer per Screen."""
        data = self.sequence_tail + data
        self.sequence_tail = b""
        markers = (ALT_ENTER, ALT_LEAVE)
        while data:
            positions = [(data.find(marker), marker) for marker in markers]
            found = [(index, marker) for index, marker in positions if index >= 0]
            if not found:
                # A PTY read can split either CSI sequence. Hold only a possible prefix.
                pending = max((size for marker in markers for size in range(1, len(marker))
                               if data.endswith(marker[:size])), default=0)
                cut = len(data) - pending
                self.stream.feed(data[:cut])
                self.sequence_tail = data[cut:]
                return

            index, marker = min(found)
            self.stream.feed(data[:index])
            self.alt_events.append(marker)
            if marker == ALT_ENTER:
                self.screen = pyte.Screen(self.primary.columns, self.primary.lines)
                self.screen.write_process_input = self.primary.write_process_input
                self.stream = pyte.ByteStream(self.screen)
            else:
                self.screen = self.primary
                self.stream = self.primary_stream
            data = data[index + len(marker):]

    def pump(self, seconds):
        end = time.time() + seconds
        while time.time() < end:
            self.read_once(0.02)

    def wait_until(self, condition, seconds):
        """Whether `condition` came true within `seconds`."""
        end = time.time() + seconds
        while time.time() < end:
            if condition():
                return True
            if self.status is not None:
                break
            self.read_once(0.02)
        return condition()

    def wait_for(self, what, seconds):
        if not self.wait_until(lambda: what in self.text(), seconds):
            raise Failure(f"not on the screen within {seconds} s: {what!r}")
        self.log(f"seen: {what!r}")

    def field(self):
        """The first row of the input field without its prompt. The dialogue shows the messages sent
        in the same way, but above the field."""
        rows = [row.rstrip() for row in self.screen.display if row.startswith("› ")]
        return rows[-1][2:] if rows else None

    def wait_field(self, text):
        """Waits until the input field shows exactly `text` (`INPUT_HINT`: it is empty)."""
        if not self.wait_until(lambda: self.field() == text, 20):
            raise Failure(f"the input field shows {self.field()!r}, expected {text!r}")
        self.log(f"in the input field: {text!r}")

    def wait_exit(self, seconds):
        end = time.time() + seconds
        while self.status is None and time.time() < end:
            self.read_once(0.02)
        if self.status is None:
            raise Failure(
                f"the program did not exit within {seconds} s "
                f"(terminal in raw mode: {self.raw_mode()})\n{self.threads()}"
            )
        self.pump(0.1)
        self.log(f"exit code {self.status}")
        return self.status

    def wait_gone(self, what, seconds):
        """Whether `what` left the screen within `seconds`."""
        gone = self.wait_until(lambda: what not in self.text(), seconds)
        if gone:
            self.log(f"gone: {what!r}")
        return gone

    def spinner(self, line_mark):
        """The spinner frame (a braille character) at the start of the row with `line_mark`."""
        for row in self.screen.display:
            if line_mark in row:
                head = row.lstrip()[:1]
                if head and 0x2800 <= ord(head) <= 0x28FF:
                    return head
        return None

    def wait_spinner_moves(self, line_mark, moves, seconds):
        """Waits until the spinner on the row with `line_mark` changed `moves` times: the program's
        ticks run (and redraw). Fails when it does not: the program stalled."""
        end = time.time() + seconds
        last = self.spinner(line_mark)
        seen = 0
        while time.time() < end and seen < moves:
            self.read_once(0.02)
            now = self.spinner(line_mark)
            if now is not None and now != last:
                seen += 1
                last = now
        if seen < moves:
            raise Failure(
                f"the spinner of {line_mark!r} moved {seen} of {moves} times in {seconds} s: "
                f"the program stopped ticking\n{self.threads()}"
            )
        self.log(f"spinner moved {seen} times")

    def keys(self, data):
        os.write(self.master, data)
        self.pump(KEY_GAP)

    def type(self, text):
        for ch in text:
            self.keys(ch.encode())

    def enter(self, gap=KEY_GAP):
        """Enter after the caller has seen on screen what the preceding key did."""
        self.pump(gap)
        entered = time.monotonic()
        self.keys(b"\r")
        return entered

    def resize(self, rows, cols):
        self.screen.resize(rows, cols)
        if self.screen is not self.primary:
            self.primary.resize(rows, cols)
        self.set_winsize(rows, cols)
        self.log(f"resized to {cols}x{rows}")

    def raw_mode(self):
        lflag = termios.tcgetattr(self.master)[3]
        return not (lflag & termios.ICANON) and not (lflag & termios.ECHO)

    def threads(self):
        """Each thread of the program: name, state (`T`: stopped), kernel wait channel, syscall.
        For a program that does not exit or stops ticking: where it hangs (Linux /proc; on macOS
        the call stacks of a one-second `sample`)."""
        if sys.platform == "darwin":
            return self.sample()
        lines = []
        for task in sorted(glob.glob(f"/proc/{self.pid}/task/*")):
            fields = []
            for name in ("comm", "stat", "wchan", "syscall"):
                try:
                    with open(f"{task}/{name}") as f:
                        value = f.read().strip()
                except OSError as e:
                    value = f"<{e.strerror}>"
                if name == "stat":
                    value = value.rsplit(")", 1)[-1].split()[0]
                elif name == "syscall":
                    value = value.split()[0] if value else value
                fields.append(value)
            lines.append(f"  thread {os.path.basename(task)}: " + " ".join(fields))
        return "\n".join(lines)

    def sample(self):
        """macOS: the call tree of every thread of the program over one second (`/usr/bin/sample`,
        no privileges needed for an own child), its first 400 lines."""
        with tempfile.TemporaryDirectory() as tmp:
            out = os.path.join(tmp, "sample.txt")
            try:
                subprocess.run(["/usr/bin/sample", str(self.pid), "1", "-mayDie", "-file", out],
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30)
                with open(out, errors="replace") as f:
                    return "".join(f.readlines()[:400])
            except (OSError, subprocess.SubprocessError) as e:
                return f"  (no sample: {e})"

    def empty_rows_above_input(self):
        """Empty rows between the input field (and its separator line) and the text above it."""
        rows = [line.rstrip() for line in self.screen.display]
        at = next((n for n, row in enumerate(rows) if INPUT_HINT in row), None)
        if at is None:
            raise Failure("the input field is not on the screen")
        n = at - 1
        if n >= 0 and rows[n] and set(rows[n]) == {"─"}:
            n -= 1
        empty = 0
        while n >= 0 and not rows[n].strip():
            empty += 1
            n -= 1
        return empty

    def show(self, tag):
        print(f"--- {tag} [{time.time() - self.t0:6.2f}] exit={self.status}")
        for line in self.screen.display:
            if line.strip():
                print(line.rstrip())

    def kill(self):
        if self.status is None:
            os.kill(self.pid, 9)
            # Release the terminal before waiting for the child to finish closing its end.
            os.close(self.master)
            os.waitpid(self.pid, 0)


def check(condition, message):
    if not condition:
        raise Failure(message)


def choose_trust(tui, trust):
    tui.wait_for("Продолжить без доверия", 12)
    if trust:
        tui.keys(b"\x1b[A")
        tui.wait_for("› Да, доверять", 5)
    tui.enter()
    tui.wait_for("✓ доверенный" if trust else "✗ недоверенный", 12)
    check("Продолжить без доверия" not in tui.text(), "the trust question is still on the screen:\n" + tui.text())


def turn(cfg):
    tui = Tui(cfg, 100, 32)
    try:
        choose_trust(tui, True)
        tui.wait_for(INPUT_HINT, 20)
        tui.pump(0.3)
        at_start = tui.queries
        command(tui, "проверь")
        tui.wait_for("Строка 14", 20)
        tui.show("streaming")
        tui.resize(24, 100)
        tui.wait_for("Разрешить?", 20)
        tui.show("approval")
        answer_approval(tui)
        tui.wait_for("smoke-ok готов", 20)
        tui.pump(1.0)
        tui.show("answer")
        idle_empty = tui.empty_rows_above_input()
        check(idle_empty <= 1, f"{idle_empty} empty rows above the input field when idle")
        check(INPUT_HINT in tui.text(), "the input field is not empty after the approval")
        command(tui, "/status")
        tui.wait_for("Подробнее: /status all", 20)
        tui.pump(0.3)
        tui.show("status")
        tui.keys(b"\x04")
        code = tui.wait_exit(10)
        tui.show("end")
        check(code == 0, f"exit code {code}, expected 0")
        after = tui.queries - at_start
        check(after == 0, f"{after} cursor position queries after start-up")
        screen = tui.text()
        check(INPUT_HINT not in screen, "the input field is still on the screen")
        for mark in STATUS_BAR_MARKS:
            check(mark not in screen, "the status bar is still on the screen")
        check("Подробнее: /status all" in screen, "the /status output is not in the history")
        return {
            "screen": screen,
            "queries_at_start": at_start,
            "queries_after": after,
            "idle_empty_rows": idle_empty,
        }
    except Failure:
        tui.show("failure")
        tui.kill()
        raise


def answer_approval(tui):
    """Answers the approval dialog with `y` once it is stable (see the module doc); one resend while
    the dialog is still shown. The log says which happened, so a lost key shows up in the output."""
    tui.wait_spinner_moves(APPROVAL_TOOL_LINE, 2, 10)
    tui.pump(0.6)
    tui.keys(b"y")
    if tui.wait_gone("Разрешить?", 3):
        return
    tui.show("approval still open 3 s after y")
    tui.wait_spinner_moves(APPROVAL_TOOL_LINE, 2, 10)
    if "Разрешить?" in tui.text():
        tui.log("the answer was not taken: sending y once more")
        tui.keys(b"y")
        check(tui.wait_gone("Разрешить?", 5), "the approval dialog did not take a second y")


def comment_tab(cfg):
    check(os.environ.get("GITHUB_ACTIONS") == "true", "CI only")
    tui = Tui(cfg, 100, 32)
    try:
        choose_trust(tui, True)
        command(tui, "проверь")
        tui.wait_for("Разрешить?", 20)
        tui.wait_spinner_moves(APPROVAL_TOOL_LINE, 2, 10)
        tui.pump(0.6)
        hint = "y/n — ответ, Tab — пояснение"
        skipped = "Первое нажатие пропускается"
        tui.keys(b"y\r")
        tui.wait_for(hint, 5)
        check(any("текст не принят" in row and hint in row and skipped in row
                  for row in tui.screen.display), tui.text())
        tui.pump(2.5)
        tui.keys(b"\t")
        tui.wait_spinner_moves(APPROVAL_TOOL_LINE, 2, 10)
        tui.pump(0.6)
        check(hint in tui.text() and "Пояснение:" not in tui.text(), tui.text())
        check(skipped not in tui.text(), tui.text())
        tui.keys(b"\t")
        tui.wait_for("Пояснение: ▏", 5)
        check(tui.wait_gone(hint, 5), "the paste hint stayed in the comment")
        tui.keys(b"n")
        tui.wait_for("Пояснение: n▏", 5)
        tui.enter(0.8)
        tui.wait_for("Команда отменена.", 20)
        tui.pump(1.0)
        tui.keys(b"\x04")
        code = tui.wait_exit(10)
        check(code == 0, f"exit code {code}, expected 0")
        return {"exit_code": code}
    except Failure:
        tui.show("failure")
        tui.kill()
        raise


def no_cursor_reply(cfg):
    tui = Tui(cfg, 100, 32, answer_queries=False)
    previous_output = "shell-output-before-naparnik"
    tui.primary_stream.feed((previous_output + "\r\n").encode())
    try:
        choose_trust(tui, False)
        tui.wait_for(INPUT_HINT, 10)
        check(tui.raw_mode(), "the adaptive screen did not enter raw mode")
        check(previous_output not in tui.text(), "the alternate screen shows the old shell output")
        command(tui, "/trust")
        tui.wait_for("› Оставить как есть", 10)
        check("Не доверять (сейчас)" in tui.text(), "the saved answer is not marked")
        tui.keys(b"\x1b[B")
        tui.wait_for("› Да, доверять", 5)
        tui.enter()
        tui.wait_for("Перезапустите", 10)
        check("Оставить как есть" not in tui.text(), "the trust question is still on the screen")
        check("✗ недоверенный" in tui.text(), "trust changed under a running session")
        command(tui, "/status")
        tui.wait_for("Подробнее: /status all", 10)
        tui.keys(b"\x04")
        code = tui.wait_exit(10)
        tui.show("end")
        check(code == 0, f"exit code {code}, expected 0")
        check(tui.queries == 0, "adaptive mode asked for the cursor position")
        check(tui.alt_events == [ALT_ENTER, ALT_LEAVE] * 2, "trust and session screens were not restored")
        check(not tui.raw_mode(), "the terminal was left in raw mode")
        screen = tui.text()
        check(previous_output in screen, "the original shell output was not restored")
        check(INPUT_HINT not in screen, "the input field is still on the screen")
        check(screen.count("Подробнее: /status all") == 1, "the transcript was not replayed exactly once")
        return {"screen": screen, "queries_at_start": tui.queries, "queries_after": 0}
    except Failure:
        tui.show("failure")
        tui.kill()
        raise


def no_key(cfg):
    # Wide enough for the longest hint line not to wrap.
    tui = Tui(cfg, 160, 32)
    try:
        tui.wait_for("Введите /login", 10)
        tui.type("/exit")
        tui.keys(b"\r")
        code = tui.wait_exit(10)
        tui.show("end")
        check(code == 0, f"exit code {code}, expected 0")
        check(not tui.raw_mode(), "the terminal was left in raw mode")
        return {"screen": tui.text(), "exit_code": code}
    except Failure:
        tui.show("failure")
        tui.kill()
        raise


def phrases(cfg):
    tui = Tui(cfg, 100, 32)
    try:
        choose_trust(tui, True)
        tui.wait_for(INPUT_HINT, 20)
        tui.pump(0.3)
        command(tui, "Запусти агента, который найдёт ключ")
        tui.wait_for("Ответ 1", 20)
        tui.pump(1.0)
        pasted = "Plan and delegate the review"
        tui.wait_field(INPUT_HINT)
        tui.keys(b"\x1b[200~" + pasted.encode() + b"\x1b[201~")
        tui.wait_field(pasted)
        tui.enter()
        tui.wait_for("Ответ 2", 20)
        tui.pump(1.0)
        tui.wait_field(INPUT_HINT)
        tui.keys(b"\x1b[A")
        tui.wait_field(pasted)
        tui.enter()
        tui.wait_for("Ответ 3", 20)
        tui.pump(1.0)
        tui.keys(b"\x04")
        code = tui.wait_exit(10)
        check(code == 0, f"exit code {code}, expected 0")
        return {"screen": tui.text(), "exit_code": code}
    except Failure:
        tui.show("failure")
        tui.kill()
        raise


def modes(tui):
    """The mouse and alternate screen modes the program set and reset, in order: `+1000`, `-1049`."""
    return [("+" if on == b"h" else "-") + mode.decode()
            for mode, on in SCREEN_MODES.findall(tui.raw)]


def mouse_on(tui):
    """The mouse modes now on."""
    on = set()
    for mode in modes(tui):
        if mode[1:] != "1049":
            (on.add if mode[0] == "+" else on.discard)(mode[1:])
    return on


def check_restored(tui):
    check(not tui.raw_mode(), "the terminal was left in raw mode")
    check(tui.alt_events == [ALT_ENTER, ALT_LEAVE] * 2, "trust and session screens were not restored")
    check(not mouse_on(tui), f"mouse reporting left on: {modes(tui)}")
    check(modes(tui)[0] == "+1049" and modes(tui)[-1] == "-1049",
          f"mouse reporting switched outside the alternate screen: {modes(tui)}")


def select_a_row(tui):
    """Drags over the row of Ctrl+Home in the help. The test says it is a remote session, so the
    text comes as OSC 52 and no clipboard of the machine is touched."""
    row = next(n for n, line in enumerate(tui.screen.display, 1) if "Ctrl+Home" in line)
    copies = len(OSC52.findall(tui.raw))
    check(copies == 0, "something was copied without a selection")
    tui.keys(f"\x1b[<0;3;{row}M".encode())
    tui.keys(f"\x1b[<32;40;{row}M".encode())
    tui.keys(f"\x1b[<32;80;{row}M".encode())
    tui.keys(f"\x1b[<0;80;{row}m".encode())
    tui.wait_for("(OSC 52)", 5)
    copied = [base64.b64decode(text).decode() for text in OSC52.findall(tui.raw)]
    want = "Ctrl+Home, Ctrl+End   к началу и к концу диалога"
    check(copied == [want], f"copied {copied!r}, expected {want!r}")


def command(tui, text):
    """Types `text` into the empty input field and sends it once the field shows all of it."""
    tui.wait_field(INPUT_HINT)
    started = time.monotonic()
    tui.type(text)
    typed = time.monotonic()
    tui.wait_field(text)
    entered = tui.enter(SUBMIT_GAP)
    tui.log(f"{len(text)} keys in {typed - started:.3f}s, one Enter at {entered - started:.3f}s")


def check_trust_mouse(tui):
    """The mouse reporting of the trust question ended before its alternate screen did."""
    dialog = modes(tui)[:modes(tui).index("-1049")]
    check("+1000" in dialog, f"no mouse reporting in the trust question: {dialog}")
    for mode in ("1000", "1002", "1006"):
        check(dialog.count("-" + mode) == 1, f"the trust question left {mode} on: {dialog}")


def scroll(cfg):
    check(os.environ.get("GITHUB_ACTIONS") == "true", "CI only")
    tui = Tui(cfg, 80, 16)
    try:
        tui.wait_for("Продолжить без доверия", 12)
        tui.keys(WHEEL_DOWN + WHEEL_UP)
        tui.pump(0.2)
        check("› Продолжить без доверия" in tui.text(), "the wheel changed the trust choice")
        choose_trust(tui, False)
        check_trust_mouse(tui)
        tui.wait_for(INPUT_HINT, 20)
        tui.pump(0.3)
        command(tui, "/help")
        tui.wait_for("Ctrl+Home", 10)
        tui.pump(0.3)
        tail = tui.screen.display[:12]
        tui.keys(WHEEL_UP)
        tui.wait_for(SCROLLED, 5)
        tui.show("one notch up")
        check(tui.screen.display[3:12] == tail[:9], "one notch did not move the text by three rows")
        check(INPUT_HINT in tui.text(), "the wheel reached the input field")
        check("1000" in mouse_on(tui), f"mouse reporting is off: {modes(tui)}")
        tui.keys(WHEEL_DOWN)
        check(tui.wait_gone(SCROLLED, 5), "the wheel did not return to the end")
        for up in (WHEEL_UP * 40, CTRL_HOME, SHIFT_UP * 100):
            tui.keys(up)
            tui.wait_for("› /help", 5)
            tui.pump(0.3)
            at_top = tui.text()
            tui.keys(CLICK)
            tui.pump(0.2)
            check(tui.text() == at_top, "a click changed the screen")
            tui.keys(CTRL_END)
            check(tui.wait_gone(SCROLLED, 5), "Ctrl+End did not return to the end")
        check(INPUT_HINT in tui.text(), "a scrolling key reached the input field")
        select_a_row(tui)
        command(tui, "/mouse")
        check(tui.wait_until(lambda: not mouse_on(tui), 10),
              f"/mouse left the reporting on: {modes(tui)}")
        tui.wait_field(INPUT_HINT)
        before = modes(tui)
        tui.stall(0.5)
        command(tui, "/mouse")
        tui.wait_for("Проверьте команду", 5)
        tui.pump(0.65)
        check(tui.field() == "/mouse", "expected /mouse to stay in the field")
        check(modes(tui) == before, "mouse reporting changed before confirmation")
        tui.enter()
        check(tui.wait_until(lambda: "1000" in mouse_on(tui), 10),
              f"/mouse did not switch the reporting on: {modes(tui)}")
        tui.wait_field(INPUT_HINT)
        tui.log(f"{cfg['scenario']}: /mouse confirmed, reporting on")
        if cfg["scenario"] == "scroll-sigterm":
            os.kill(tui.pid, signal.SIGTERM)
        else:
            tui.keys(b"\x04")
        code = tui.wait_exit(10)
        check(code == 0, f"exit code {code}, expected 0")
        check_restored(tui)
        return {"modes": modes(tui)}
    except Failure:
        tui.show("failure")
        tui.kill()
        raise


def mouse_off(cfg):
    tui = Tui(cfg, 80, 16)
    try:
        choose_trust(tui, False)
        tui.wait_for(INPUT_HINT, 20)
        tui.pump(0.3)
        check(not any(mode.startswith("+1") and mode != "+1049" for mode in modes(tui)),
              f"mouse reporting was switched on: {modes(tui)}")
        tui.keys(b"\x04")
        code = tui.wait_exit(10)
        check(code == 0, f"exit code {code}, expected 0")
        check_restored(tui)
        return {"modes": modes(tui)}
    except Failure:
        tui.show("failure")
        tui.kill()
        raise


def paste_with_y(tui):
    """The whole paste stays in the field. Even a confirmed paste cannot answer."""
    # An answer right after the question would not count anyway.
    tui.pump(0.8)
    tui.keys(b"pasted line\ry")
    tui.pump(0.8)
    tui.enter()
    tui.wait_for("Проверьте текст", 5)
    check("в очереди: pasted line" not in tui.text(), "pasted message entered the queue")
    tui.pump(0.8)
    tui.enter()
    tui.wait_for("Наберите ответ вручную", 5)
    tui.pump(0.8)


def clear_restored(tui, draft):
    check(tui.wait_until(lambda: tui.text().rstrip().endswith("> " + draft), 5),
          f"missing draft {draft!r} after the question")
    tui.keys(b"\x15")


def line_file_offer(tui, cwd):
    path = os.path.join(cwd, "test image.png")
    with open(path, "wb") as f:
        f.write(b"sample")
    tui.keys(b"\x1b[200~" + f'"{path}"\r\n'.encode() + b"\x1b[201~")
    tui.enter(SUBMIT_GAP)
    tui.wait_for("Прикрепить файл test image.png к вопросу?", 5)
    tui.pump(0.8)
    match = re.search(r"наберите ([a-z2-7]{4})\.", tui.text())
    check(match, "expected a code to select the file")
    start = len(tui.raw)
    tui.keys(b"\x1b[200~" + match.group(1).encode() + b"\x1b[201~")
    tui.enter(SUBMIT_GAP)
    check(tui.wait_until(lambda: "Наберите ответ вручную".encode() in tui.raw[start:], 5),
          "expected a request to type the code")
    tui.enter(SUBMIT_GAP)
    tui.wait_for("Вложений нет", 5)
    clear_restored(tui, match.group(1))


def line_trust(cfg):
    cfg["env"]["TERM"] = "dumb"
    tui = Tui(cfg, 100, 40)
    try:
        tui.wait_for("[q] Выйти", 20)
        paste_with_y(tui)
        tui.type("n\r")
        tui.wait_for("/help", 20)
        clear_restored(tui, "pasted line\ny")
        line_file_offer(tui, cfg["cwd"])
        tui.keys(b"/quit")
        tui.pump(0.6)
        tui.enter()
        tui.pump(0.8)
        check(tui.status is None, "the first Enter ran /quit")
        tui.enter()
        code = tui.wait_exit(10)
        check(code == 0, f"exit code {code}, expected 0")
        return {"screen": tui.text(), "exit_code": code}
    except Failure:
        tui.show("failure")
        tui.kill()
        raise


def line_lf(cfg):
    check(os.environ.get("GITHUB_ACTIONS") == "true", "CI only")
    cfg["env"]["TERM"] = "dumb"
    tui = Tui(cfg, 120, 80)

    def sendline(text, result):
        hint = "Проверьте текст"
        before = tui.text().count(hint)
        tui.keys((text + "\n").encode())
        tui.pump(0.6)
        check(tui.status is None and result not in tui.text(), f"early result for {text!r}")
        check(tui.text().count(hint) == before, "expected the LF in the draft")
        tui.keys(b"\n")
        check(tui.wait_until(lambda: tui.text().count(hint) > before, 5), "expected a hint")
        tui.pump(0.7)
        check(tui.status is None and result not in tui.text(), f"awaiting confirmation of {text!r}")
        if text == "y":
            check(tui.text().count("[q] Выйти: y") == 2, "expected the question with the draft")
        tui.keys(b"\n")

    try:
        tui.wait_for("[q] Выйти", 20)
        tui.pump(0.8)
        sendline("y", "/help")
        tui.wait_for("Наберите ответ вручную", 5)
        tui.pump(0.8)
        tui.type("n\n")
        tui.wait_for("/help", 20)
        clear_restored(tui, "y")
        sendline("Пример", "Строка принята.")
        tui.wait_for("Строка принята.", 20)
        tui.pump(1.0)
        sendline("/quit", "Неизвестная команда")
        code = tui.wait_exit(10)
        check(code == 0, f"exit code {code}, expected 0")
        check(not tui.raw_mode(), "expected cooked mode after /quit")
        return {"exit_code": code}
    except Failure:
        tui.show("failure")
        tui.kill()
        raise


def send_path_text(tui):
    tui.wait_for("Отправить путь как текст", 5)
    tui.pump(0.8)
    for ch in "/text":
        tui.keys(ch.encode())
        tui.pump(0.08)
    tui.enter(SUBMIT_GAP)
    tui.wait_for("Строка принята.", 20)
    tui.pump(0.8)
    tui.keys(b"\x04")
    check(tui.wait_exit(10) == 0, "expected a normal exit")
    return {"screen": tui.text()}


def line_missing(cfg):
    check(os.environ.get("GITHUB_ACTIONS") == "true", "CI only")
    cfg["args"] = ["--no-tui", "--trust-project"]
    tui = Tui(cfg, 100, 40)
    try:
        check(tui.wait_until(lambda: tui.text().rstrip().endswith(">"), 20), "expected prompt")
        path = os.path.join(cfg["cwd"], "новый отчёт.png")
        tui.keys(b'\x1b[200~"' + path.encode() + b'"\x1b[201~')
        tui.enter(SUBMIT_GAP)
        tui.wait_for("Файл не найден", 5)
        tui.wait_for("/attach", 5)
        check("Чтобы прикрепить файл, наберите" not in tui.text(), "expected only the text choice")
        tui.pump(0.8)
        for ch in "~/next.png":
            tui.keys(ch.encode())
            tui.pump(0.08)
        tui.enter(SUBMIT_GAP)
        tui.wait_for("Ответ не принят", 5)
        check(tui.wait_until(lambda: tui.text().count("Файл не найден") == 2, 5),
              "expected another choice for the original path")
        return send_path_text(tui)
    finally:
        if tui.status is None:
            tui.show("failure")
            tui.kill()


def line_edit(cfg):
    check(os.environ.get("GITHUB_ACTIONS") == "true", "CI only")
    cfg["args"] = ["--no-tui", "--trust-project"]
    tui = Tui(cfg, 40, 40)

    def field(value, timeout=5):
        check(tui.wait_until(lambda: tui.text().rstrip().endswith(("> " + value).rstrip()), timeout),
              f"expected current draft {value!r}")

    try:
        # A long project path can wrap the banner in the middle of "/help".
        field("", timeout=20)
        prefix = "a" * 29
        tui.keys(prefix.encode() + b"bc\x1b[D")
        field(prefix + "bc")
        tui.keys(b"\x1a")
        tui.wait_for("job stopped", 5)
        check(not tui.raw_mode(), "expected cooked input during suspension")
        tui.resize(40, 32)
        resume_at = len(tui.raw)
        tui.keys(b"\r")
        check(tui.wait_until(tui.raw_mode, 5), "expected raw input after resume")
        field(prefix + "b\nc")
        check(b"\nc" in tui.raw[resume_at:], "expected explicit wrap at the new width")
        tui.keys(b"!")
        field(prefix + "b\n!c")
        tui.keys(b"\x15")
        field("")
        draft = "x" * 29
        tui.keys(draft.encode() + "界".encode())
        tui.wait_for("界", 5)
        tui.keys(b"\x7f")
        field(draft)
        tui.keys(b"\x15")
        field("")
        check(draft not in tui.text(), "Ctrl+U left the previous input on screen")
        missing = os.path.join(cfg["cwd"], "missing.png")
        tui.keys(b"\x1b[200~" + missing.encode() + b"\x1b[201~")
        tui.enter(SUBMIT_GAP)
        tui.wait_for("Файл не найден", 5)
        tui.wait_for("/attach", 5)
        tui.wait_for("/text", 5)
        tui.enter(SUBMIT_GAP)
        tui.wait_for("Вложений нет.", 5)
        field("")
        path = os.path.join(cfg["cwd"], "пример.png")
        with open(path, "wb") as f:
            f.write(b"sample")
        tui.keys(b"\x1b[200~" + path.encode() + b"\x1b[201~")
        tui.enter(SUBMIT_GAP)
        tui.wait_for("Прикрепить файл пример.png к\nвопросу?", 5)
        return send_path_text(tui)
    finally:
        if tui.status is None:
            tui.show("failure")
            tui.kill()


def line_interrupt(cfg):
    check(os.environ.get("GITHUB_ACTIONS") == "true", "CI only")
    cfg["env"]["TERM"] = "dumb"
    tui = Tui(cfg, 100, 40)
    try:
        tui.wait_for("[q] Выйти", 20)
        tui.pump(0.8)
        tui.type("n\r")
        tui.wait_for("/help", 20)
        # pty.fork starts an orphaned process group. No shell can resume it.
        start = len(tui.raw)
        tui.keys(b"ac\x1b[D")
        tui.wait_for("> ac", 5)
        tui.keys(b"\x1a")
        tui.keys(b"b")
        tui.wait_for("> abc", 5)
        tui.keys(b"\x15")
        check(b"\x1b[J" not in tui.raw[start:], "TERM=dumb received a screen erase")
        tui.type("Проверь сборку\r")
        tui.wait_for("Идёт проверка.", 20)
        check(tui.raw_mode(), "expected raw input during the turn")
        tui.keys(b"\x04")
        check(tui.wait_until(lambda: not tui.raw_mode(), 5), "expected cooked mode after Ctrl+D")
        check(tui.status is None, "turn ended before Ctrl+C")
        tui.keys(b"\x03")
        code = tui.wait_exit(5)
        check(code == 0, f"exit code {code}, expected 0")
        return {"screen": tui.text(), "exit_code": code}
    except Failure:
        tui.show("failure")
        tui.kill()
        raise


def line_continuation(cfg):
    check(os.environ.get("GITHUB_ACTIONS") == "true", "CI only")
    cfg["args"] = ["--no-tui", "--trust-project"]
    tui = Tui(cfg, 100, 60)
    try:
        check(tui.wait_until(lambda: tui.text().rstrip().endswith(">"), 20), "expected prompt")
        tui.keys(b"\x1b[200~" + "Тест".encode() + b"\x1b[201~")
        tui.enter(SUBMIT_GAP)
        tui.wait_for("Строка 2 ответа.", 20)
        if cfg["scenario"] == "line-correct":
            prefix, tail = "не надо, ", "да"
            tui.type(prefix + "нет")
        elif cfg["scenario"] in ("line-typing", "line-escape"):
            prefix, tail = "всег", "да"
            tui.type(prefix)
        else:
            prefix, tail = "draft", "y"
            tui.wait_for("Строка 22 ответа.", 20)
            tui.keys(prefix.encode())
            until = time.monotonic() + 8
            while "[n] нет:" not in tui.text() and time.monotonic() < until:
                os.write(tui.master, b"x")
                prefix += "x"
                tui.pump(0.01)
        tui.wait_for("[n] нет:", 20)
        if cfg["scenario"] == "line-correct":
            for _ in range(3):
                tui.pump(0.2)
                tui.keys(b"\x7f")
            tui.pump(0.6)
        tui.type(tail)
        if cfg["scenario"] != "line-correct":
            tui.enter(0.8)
        tui.wait_for("Текст остался в черновике. Поле ответа пусто", 5)
        tui.wait_for("около двух секунд", 5)
        if cfg["scenario"] == "line-escape":
            tui.keys(b"\x1b")
            tui.wait_for("Прервано", 10)
            check(tui.wait_until(lambda: tui.text().rstrip().endswith("> " + prefix + tail), 5),
                  "expected the draft immediately after Esc")
            tui.keys(b"\x15\x04")
            check(tui.wait_exit(10) == 0, "expected a normal exit")
            return {"screen": tui.text()}
        if cfg["scenario"] == "line-typing":
            tui.pump(0.22)
            tui.type("да")
            tui.enter(SUBMIT_GAP)
            tail += "да"
        check(tui.wait_until(lambda: tui.text().rstrip().endswith("[n] нет:"), 5),
              "expected an empty field for the answer")
        tui.pump(DRAFT_GAP)
        tui.keys(b"y")
        tui.enter(SUBMIT_GAP)
        tui.wait_for("Наберите ответ ещё раз", 5)
        check(tui.wait_until(lambda: tui.text().rstrip().endswith("[n] нет:"), 5),
              "expected a repeated question")
        tui.pump(DRAFT_GAP)
        tui.keys(b"y")
        tui.enter(SUBMIT_GAP)
        tui.wait_for("smoke-ok готов.", 20)
        check(tui.wait_until(lambda: tui.text().replace("\n", "").rstrip().endswith("> " + prefix + tail), 10),
              "expected the complete draft")
        if cfg["scenario"] == "line-correct":
            early_attachment_path(tui)
        tui.keys(b"\x15\x04")
        check(tui.wait_exit(10) == 0, "expected a normal exit")
        return {"screen": tui.text()}
    finally:
        if tui.status is None:
            tui.show("failure")
            tui.kill()


def early_attachment_path(tui):
    tui.keys(b"\x15")
    tui.keys(b"\x1b[200~/attach\x1b[201~")
    tui.enter(SUBMIT_GAP)
    prompt = "Введите путь к файлу >"
    tui.wait_for(prompt, 5)
    start = len(tui.raw)
    tui.keys(b"\x1b[200~sample.txt\x1b[201~")
    check(tui.wait_until(lambda: "Поле ответа пусто".encode() in tui.raw[start:], 5),
          "expected a notice for the pasted path without Enter")
    check(tui.wait_until(lambda: tui.text().rstrip().endswith(prompt), 5), "expected an empty path field")
    tui.keys(b"\x04")
    tui.keys(b"\x03")
    check(tui.wait_until(lambda: tui.text().rstrip().endswith("> sample.txt"), 5),
          "expected the path back after leaving the question")


def line_command(cfg):
    check(os.environ.get("GITHUB_ACTIONS") == "true", "CI only")
    cfg["args"] = ["--no-tui", "--trust-project", "--mode", "auto-edit"]
    rewind = cfg["scenario"] == "line-rewind"
    tui = Tui(cfg, 200, 120)
    try:
        check(tui.wait_until(lambda: tui.text().rstrip().endswith(">"), 20), "expected prompt")
        tui.keys(b"\x1b[200~" + "Тест".encode() + b"\x1b[201~")
        tui.enter(SUBMIT_GAP)
        tui.wait_for("Готовлю файлы." if rewind else "Часть 1 сло", 20)
        command = "/rewind" if rewind else "/help"
        tui.keys(b"\x1b[200~" + command.encode() + b"\x1b[201~")
        tui.enter(SUBMIT_GAP)
        tui.wait_for("в очереди: " + command, 5)
        draft = "draft" * 100
        tui.keys(draft.encode())
        if rewind:
            rewind_files(tui, cfg["cwd"])
        else:
            tui.wait_for("вывод увидит и модель.", 20)
        expected = "> " + draft[:198] + "\n" + draft[198:398] + "\n" + draft[398:]
        check(tui.wait_until(lambda: tui.text().rstrip().endswith(expected), 10),
              "expected three draft rows after the command")
        if not rewind:
            raw = tui.raw.decode().replace("\r", "")
            start = raw.index("Команды:\n")
            end = raw.index("вывод увидит и модель.", start) + len("вывод увидит и модель.")
            report = "\n".join(row.rstrip() for row in raw[start:end].splitlines())
            check("\n" + report + "\n" + expected in tui.text(), "incomplete help report")
        tui.keys(b"\x15\x04")
        check(tui.wait_exit(10) == 0, "expected a normal exit")
        return {"screen": tui.text()}
    finally:
        if tui.status is None:
            tui.show("failure")
            tui.kill()


def rewind_files(tui, cwd):
    number = "Номер (Enter - отмена):"
    tui.wait_for(number, 20)
    names = ["first.txt", "last.txt"]
    for name in names:
        path = os.path.join(cwd, name)
        check(os.path.isfile(path), "missing " + name)
        with open(path, "wb") as f:
            f.write(b"updated")
    # Confirm a fresh choice after the queued command.
    for expected in ["Наберите ответ ещё раз", "Что вернуть к месту"]:
        tui.pump(DRAFT_GAP)
        tui.keys(b"1")
        tui.enter(SUBMIT_GAP)
        tui.wait_for(expected, 5)
        check(tui.wait_until(lambda: tui.text().rstrip().endswith(number), 5), "expected number")
    tui.pump(DRAFT_GAP)
    tui.keys(b"3")
    tui.enter(SUBMIT_GAP)
    tui.wait_for("Вернуть и эти файлы", 5)
    check("могут быть ваши правки" in tui.text(), "missing confirmation heading")
    rows = tui.text().split("могут быть ваши правки")[-1].splitlines()
    for name in names:
        check("  " + name in rows, "missing file in confirmation: " + name)
    check("draft" not in tui.text().split("Файлы готовы.")[-1], "draft at file question")
    tui.enter(DRAFT_GAP)


def refused_pastes(tui):
    tui.wait_for("Строка 2 ответа.", 20)
    tui.keys(b"draft!\x1b[D")
    tui.wait_for("[n] нет:", 20)
    for text in [b" one\r\ntwo ", b"y"]:
        tui.pump(DRAFT_GAP)
        start = len(tui.raw)
        tui.keys(b"\x1b[200~" + text + b"\x1b[201~")
        tui.enter(SUBMIT_GAP)
        check(tui.wait_until(lambda: "Наберите ответ вручную".encode() in tui.raw[start:], 5),
              "expected refusal of the paste")
        check(tui.wait_until(lambda: tui.text().rstrip().endswith("[n] нет:"), 5),
              "expected an empty answer field")
        check("в очереди:" not in tui.text() and "smoke-ok готов." not in tui.text(),
              "a paste was queued or approved the command")
    # The original draft still needs the full quiet interval. An early y
    # continues it, and the next possible approval must be repeated.
    tui.pump(0.8)
    tui.keys(b"y")
    tui.enter(SUBMIT_GAP)
    tui.wait_for("Текст остался в черновике. Поле ответа пусто", 5)
    tui.pump(DRAFT_GAP)
    tui.keys(b"y")
    tui.enter(SUBMIT_GAP)
    tui.wait_for("Наберите ответ ещё раз", 5)
    tui.pump(DRAFT_GAP)
    tui.keys(b"y")
    tui.enter(SUBMIT_GAP)
    tui.wait_for("smoke-ok готов.", 20)
    return "> draft one\ntwo yy!"


def line_draft(cfg):
    check(os.environ.get("GITHUB_ACTIONS") == "true", "CI only")
    cfg["args"] = ["--no-tui", "--trust-project"]
    tui = Tui(cfg, 100, 60)
    draft = "draft"
    try:
        check(tui.wait_until(lambda: tui.text().rstrip().endswith(">"), 20), "expected prompt")
        tui.keys(b"\x1b[200~" + "Тест".encode() + b"\x1b[201~")
        tui.enter(SUBMIT_GAP)
        if cfg["scenario"] == "line-pastes":
            expected = refused_pastes(tui)
        elif cfg["scenario"] == "line-permission":
            tui.wait_for("Строка 2 ответа.", 20)
            draft *= 23
            tui.keys(draft.encode() + b"\x1b[H")
            tui.wait_for("Разрешить?", 20)
            tui.pump(DRAFT_GAP)
            check("draft" not in tui.text(), "draft visible in permission question")
            check(tui.text().rstrip().endswith("[n] нет:"), "nonempty permission field")
            tui.keys(b"y")
            tui.enter(SUBMIT_GAP)
            tui.wait_for("Наберите ответ ещё раз", 5)
            check(tui.wait_until(lambda: tui.text().rstrip().endswith("[n] нет:"), 5),
                  "expected a fresh answer field")
            tui.pump(DRAFT_GAP)
            tui.keys(b"y")
            tui.enter(SUBMIT_GAP)
            tui.wait_for("smoke-ok готов.", 20)
            expected = "> " + draft[:98] + "\n" + draft[98:]
        else:
            tui.wait_for("Часть 1 сло", 20)
            tui.type(draft)
            if cfg["scenario"] == "line-stream":
                tui.wait_for("Часть 5 слова.", 15)
                check(tui.wait_until(lambda: tui.text().rstrip().endswith("\n" + draft), 2),
                      "draft did not stay below the stream")
                rows = tui.text().rstrip().splitlines()
                for i in range(1, 6):
                    check(f"Часть {i} слова." in rows, f"broken line {i} of reply")
            tui.wait_for("Конец", 20)
            expected = "> " + draft
        check(tui.wait_until(lambda: tui.text().rstrip().endswith(expected), 10),
              "draft missing at prompt without another key")
        if cfg["scenario"] == "line-permission":
            tui.keys(b"x")
            tui.wait_for("> xdraft", 5)
        tui.keys(b"\x15\x04")
        check(tui.wait_exit(10) == 0, "expected a normal exit")
        return {"screen": tui.text()}
    finally:
        if tui.status is None:
            tui.show("failure")
            tui.kill()


def line_queue(cfg):
    cfg["env"]["TERM"] = "dumb"
    tui = Tui(cfg, 100, 40)
    try:
        tui.wait_for("[q] Выйти", 20)
        tui.pump(0.8)
        tui.type("n\r")
        tui.wait_for("/help", 20)
        tui.type("Проверь сборку\r")
        tui.wait_for("Строка 2", 20)
        tui.type("только без тестов\r")
        tui.wait_for("в очереди: только без тестов", 5)
        tui.wait_for("Разрешить?", 20)
        tui.pump(0.8)
        tui.type("и коротко ответь\r")
        tui.wait_for("в очереди: и коротко ответь", 5)
        paste_with_y(tui)
        start = len(tui.raw)
        tui.type("y\r")
        check(tui.wait_until(lambda: b"pasted line" in tui.raw[start:], 5),
              "expected the refused line after the answer")
        start = len(tui.raw)
        tui.enter()
        check(tui.wait_until(lambda: "Проверьте текст".encode() in tui.raw[start:], 5),
              "a second Enter after y must only show a fresh hint")
        tui.wait_for("передано модели: и коротко ответь", 20)
        tui.wait_for("Учтено.", 20)
        tui.pump(1.0)
        check("в очереди: pasted line".encode() not in tui.raw[start:],
              "the extra Enter queued the refused line")
        clear_restored(tui, "pasted line\ny")
        tui.type("/quit\r")
        code = tui.wait_exit(10)
        check(code == 0, f"exit code {code}, expected 0")
        return {"screen": tui.text(), "exit_code": code}
    except Failure:
        tui.show("failure")
        tui.kill()
        raise


def path_offers(tui, cwd):
    path = os.path.join(cwd, "my scan.pdf")
    with open(path, "wb") as f:
        f.write(b"sample")
    question = "Прикрепить файл my scan.pdf к вопросу?"
    for draft, marked in [(f'"{path}"', True), (f'"{path}"\n', True), (f"'{path}'", False),
                          (path.replace(" ", r"\ "), False)]:
        tui.wait_field(INPUT_HINT)
        if marked:
            tui.keys(b"\x1b[200~" + draft.encode() + b"\x1b[201~")
        else:
            tui.keys(draft.encode())
        if not marked or draft.endswith("\n"):
            tui.wait_for("scan.pdf", 5)
            tui.enter(SUBMIT_GAP)
        tui.wait_for(question, 5)
        tui.keys(b"\x1b")
        check(tui.wait_gone(question, 5), "Esc did not close the attachment question")
        tui.wait_for("scan.pdf", 5)
        if draft.endswith("\n"):
            tui.keys(b"\x15")
        tui.keys(b"\x15")
        tui.wait_field(INPUT_HINT)
    missing = os.path.join(cwd, "absent.pdf")
    tui.keys(f'"{missing}"'.encode())
    tui.wait_for("absent.pdf", 5)
    tui.enter(SUBMIT_GAP)
    tui.wait_for("Файл не найден", 5)
    tui.wait_for("полсекунды", 5)
    tui.keys(b"\x15")
    tui.wait_field(INPUT_HINT)


def field(cfg):
    editor = os.path.join(cfg["cwd"], os.pardir, "editor.sh")
    with open(editor, "w", encoding="utf-8") as f:
        f.write("stty raw -echo\nprintf 'EDITOR-SCREEN\\r\\n'\nprintf 'from-the-editor' > \"$1\"\n")
    cfg["env"].pop("VISUAL", None)
    cfg["env"]["EDITOR"] = f"sh '{editor}'"
    tui = Tui(cfg, 100, 32)
    try:
        choose_trust(tui, True)
        tui.wait_for(INPUT_HINT, 20)
        tui.pump(0.3)
        path_offers(tui, cfg["cwd"])
        command(tui, "!echo own-$((40+2))")
        tui.wait_for("own-42", 20)
        tui.wait_for("exit code: 0", 5)
        tui.pump(1.0)
        # Split both paste markers across writes, with a pause before the embedded Enter.
        tui.wait_field(INPUT_HINT)
        tui.keys(b"\x1b[20")
        tui.keys(b"0~draft")
        tui.keys(b"\r\x1b[2")
        check(tui.field() == INPUT_HINT, "partial paste reached the field")
        tui.keys(b"01~")
        tui.wait_field("draft")
        tui.keys(b"\x07")
        tui.wait_for("from-the-editor", 20)
        tui.pump(0.3)
        check("EDITOR-SCREEN" not in tui.text(), "the editor's screen is still shown:\n" + tui.text())
        check("✓ доверенный" in tui.text(), "the screen was not drawn again:\n" + tui.text())
        check("own-42" in tui.text(), "the dialogue is gone:\n" + tui.text())
        tui.keys(b"\x15")
        tui.keys(b"\x12")
        tui.type("own-")
        tui.wait_for("Поиск в истории: own-", 10)
        tui.wait_for("› !echo own-$", 10)
        tui.keys(b"\x1b")
        check(tui.wait_gone("Поиск в истории", 5), "Esc did not close the search")
        tui.keys(b"\x04")
        code = tui.wait_exit(10)
        check(code == 0, f"exit code {code}, expected 0")
        check(not tui.raw_mode(), "the terminal was left in raw mode")
        check(tui.alt_events == [ALT_ENTER, ALT_LEAVE] * 3, f"screens: {tui.alt_events}")
    except Failure:
        tui.show("failure")
        tui.kill()
        raise
    tui = Tui(cfg, 100, 32)
    try:
        tui.wait_for(INPUT_HINT, 20)
        tui.pump(0.3)
        tui.keys(b"\x1b[A")
        tui.wait_for("› !echo own-$", 10)
        tui.keys(b"\x15")
        tui.pump(0.2)
        tui.keys(b"\x04")
        code = tui.wait_exit(10)
        check(code == 0, f"exit code {code}, expected 0")
        return {"exit_code": code}
    except Failure:
        tui.show("failure")
        tui.kill()
        raise


def main():
    with open(sys.argv[1], encoding="utf-8") as f:
        cfg = json.load(f)
    scenarios = {"turn": turn, "comment-tab": comment_tab,
                 "no-cursor-reply": no_cursor_reply, "no-key": no_key,
                 "phrases": phrases, "scroll": scroll, "scroll-sigterm": scroll,
                 "mouse-off": mouse_off, "line-queue": line_queue, "line-trust": line_trust,
                 "line-lf": line_lf, "line-edit": line_edit, "line-missing": line_missing,
                 "line-interrupt": line_interrupt,
                 "line-stream": line_draft, "line-draft": line_draft, "line-permission": line_draft,
                 "line-typing": line_continuation, "line-burst": line_continuation,
                 "line-correct": line_continuation, "line-escape": line_continuation,
                 "line-pastes": line_draft, "line-help": line_command, "line-rewind": line_command,
                 "field": field}
    try:
        result = scenarios[cfg["scenario"]](cfg)
    except Failure as e:
        print(f"FAILED: {e}", flush=True)
        return 1
    print("RESULT " + json.dumps(result, ensure_ascii=False), flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
