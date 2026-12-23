# Windows ConPTY resize smoke

Run on Windows with ConPTY support and the built-in Windows PowerShell:

```
cargo test -p naparnik-cli --test tui_conpty --locked -- --test-threads=1 --nocapture
```

The driver uses the actual Naparnik executable and an isolated, local synthetic response. It
samples the active console buffer and caret using the native console API. The response waits
for both resizes, so the 120 → 62 → 100 column reflow is checked while it is still streaming.
The test also checks the draft, makes an edit at the preserved caret, then exits normally
and checks that the shell buffer, console input mode, and transcript are restored correctly.
It does not use real credentials, install packages, or interact with Windows Terminal GUI.

`CONPTY_UNAVAILABLE`, `CONPTY_TIMEOUT`, and `CONPTY_SCENARIO` distinguish a missing native
facility, a stalled test, and a broken scenario. None are treated as a passing test.

The test is part of the workspace tests, so a native Windows run of them includes it. In CI,
consult the individual smoke result, not just the workflow badge.
