// Test-only "editor": writes down the console it was given, reads keys up to "k" and an answer of the
// terminal, and changes the file it was asked to edit. What the runs wrote down is compared as text.
using System;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;

internal static class EditorProbe
{
    private const int KeyEvent = 1, RecordSize = 20;
    private const uint WaitMs = 10000;

    [DllImport("kernel32.dll")]
    private static extern IntPtr GetStdHandle(int id);

    [DllImport("kernel32.dll")]
    private static extern bool GetConsoleMode(IntPtr console, out uint mode);

    [DllImport("kernel32.dll")]
    private static extern bool SetConsoleMode(IntPtr console, uint mode);

    [DllImport("kernel32.dll")]
    private static extern uint GetConsoleCP();

    [DllImport("kernel32.dll")]
    private static extern uint GetConsoleOutputCP();

    [DllImport("kernel32.dll")]
    private static extern uint WaitForSingleObject(IntPtr handle, uint milliseconds);

    // An INPUT_RECORD has 20 bytes: the kind at 0; of a key: pressed at 4, how often at 8, the key at 10, the
    // character at 14.
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern bool PeekConsoleInputW(IntPtr console, [Out] byte[] records, uint length, out uint read);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern bool ReadConsoleInputW(IntPtr console, [Out] byte[] records, uint length, out uint read);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern bool WriteConsoleW(IntPtr console, string text, uint length, out uint written,
        IntPtr reserved);

    private static string Mode(string name, int id)
    {
        uint mode;
        bool console = GetConsoleMode(GetStdHandle(id), out mode);
        return name + ": " + (console ? "console, mode 0x" + mode.ToString("x") : "not a console");
    }

    private static string Describe(byte[] records, int at)
    {
        int kind = BitConverter.ToUInt16(records, at);
        if (kind != KeyEvent) return "event " + kind;
        bool down = BitConverter.ToInt32(records, at + 4) != 0;
        return (down ? "press " : "release ") + BitConverter.ToUInt16(records, at + 10) +
            " x" + BitConverter.ToUInt16(records, at + 8);
    }

    private static string Waiting(IntPtr input)
    {
        var records = new byte[RecordSize * 64];
        uint count;
        if (!PeekConsoleInputW(input, records, 64, out count)) return "unreadable";
        var all = new StringBuilder("[");
        for (int i = 0; i < count; i++) all.Append(i == 0 ? "" : ", ").Append(Describe(records, i * RecordSize));
        return all.Append("]").ToString();
    }

    // The characters typed up to and including `last`; what came until then when it does not come.
    // `taken` counts the records of every kind: releases and keys without a character too.
    private static string ReadUpTo(IntPtr input, char last, out int taken)
    {
        var typed = new StringBuilder();
        var record = new byte[RecordSize];
        taken = 0;
        while (WaitForSingleObject(input, WaitMs) == 0)
        {
            uint count;
            if (!ReadConsoleInputW(input, record, 1, out count)) return typed + " (failed)";
            taken++;
            char c = (char)BitConverter.ToUInt16(record, 14);
            if (BitConverter.ToUInt16(record, 0) != KeyEvent || BitConverter.ToInt32(record, 4) == 0 || c == 0)
                continue;
            typed.Append(c);
            if (c == last) return typed.ToString();
        }
        return typed + " (nothing more)";
    }

    private static int Main(string[] args)
    {
        string dir = Environment.GetEnvironmentVariable("EDITOR_PROBE_DIR");
        int run = 1, taken;
        while (File.Exists(Path.Combine(dir, "probe-" + run + ".ready"))) run++;
        string name = "probe-" + run;
        IntPtr input = GetStdHandle(-10), output = GetStdHandle(-11);
        var seen = new StringBuilder();
        seen.AppendLine(Mode("input", -10));
        seen.AppendLine(Mode("output", -11));
        seen.AppendLine(Mode("error", -12));
        seen.AppendLine("code pages: " + GetConsoleCP() + ", " + GetConsoleOutputCP());
        seen.AppendLine("waiting input: " + Waiting(input));

        uint inputMode, outputMode, written;
        GetConsoleMode(input, out inputMode);
        GetConsoleMode(output, out outputMode);
        SetConsoleMode(input, 0);
        File.WriteAllText(Path.Combine(dir, name + ".ready"), "");
        string typed = ReadUpTo(input, 'k', out taken);
        seen.AppendLine("typed: " + typed + ", records: " + taken);
        // ENABLE_VIRTUAL_TERMINAL_INPUT; the escape sequences on for the output.
        SetConsoleMode(input, 0x200);
        SetConsoleMode(output, outputMode | 4);
        WriteConsoleW(output, "\x1b[2J\x1b[3;5H\x1b[6n", 14, out written, IntPtr.Zero);
        seen.AppendLine("cursor: " + ReadUpTo(input, 'R', out taken).Replace('\x1b', '^'));
        SetConsoleMode(output, outputMode);
        SetConsoleMode(input, inputMode);

        File.AppendAllText(args[args.Length - 1], "-probed");
        string record = Path.Combine(dir, name + ".txt");
        File.WriteAllText(record + ".tmp", seen.ToString());
        File.Move(record + ".tmp", record);
        return 0;
    }
}
