// Test-only Win32 bridge for the headless ConPTY smoke test.
using System;
using System.ComponentModel;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using Microsoft.Win32.SafeHandles;

namespace NaparnikSmoke
{
    public sealed class Unavailable : Exception
    {
        public Unavailable(string message) : base(message) { }
    }

    internal static class Native
    {
        internal const string Kernel = "kernel32.dll";

        [StructLayout(LayoutKind.Sequential)]
        internal struct Coord
        {
            internal short X, Y;
            internal Coord(short x, short y) { X = x; Y = y; }
        }

        [StructLayout(LayoutKind.Sequential)]
        internal struct Rect
        {
            internal short Left, Top, Right, Bottom;
        }

        [StructLayout(LayoutKind.Sequential)]
        internal struct BufferInfo
        {
            internal Coord Size, Cursor;
            internal ushort Attributes;
            internal Rect Window;
            internal Coord MaxSize;
        }

        [StructLayout(LayoutKind.Sequential)]
        internal struct Cell
        {
            internal ushort Character, Attributes;
        }

        // INPUT_RECORD with a MOUSE_EVENT_RECORD.
        [StructLayout(LayoutKind.Sequential)]
        internal struct MouseInput
        {
            internal ushort EventType, Padding;
            internal Coord Position;
            internal uint Buttons, Keys, Flags;
        }

        [StructLayout(LayoutKind.Sequential)]
        internal struct Startup
        {
            internal int Size;
            internal IntPtr Reserved, Desktop, Title;
            internal int X, Y, XSize, YSize, XChars, YChars, Fill, Flags;
            internal short ShowWindow, ReservedSize;
            internal IntPtr Bytes, Input, Output, Error, Attributes;
        }

        [StructLayout(LayoutKind.Sequential)]
        internal struct ProcessInfo
        {
            internal IntPtr Process, Thread;
            internal uint Pid, Tid;
        }

        [DllImport(Kernel, SetLastError = true)]
        internal static extern bool CreatePipe(out SafeFileHandle read, out SafeFileHandle write,
            IntPtr security, uint capacity);

        [DllImport(Kernel)]
        internal static extern int CreatePseudoConsole(Coord size, SafeFileHandle input,
            SafeFileHandle output, uint flags, out IntPtr pty);

        [DllImport(Kernel)]
        internal static extern int ResizePseudoConsole(IntPtr pty, Coord size);

        [DllImport(Kernel)]
        internal static extern void ClosePseudoConsole(IntPtr pty);

        [DllImport(Kernel, SetLastError = true)]
        internal static extern bool InitializeProcThreadAttributeList(IntPtr list, int count,
            uint flags, ref UIntPtr size);

        [DllImport(Kernel, SetLastError = true)]
        internal static extern bool UpdateProcThreadAttribute(IntPtr list, uint flags,
            UIntPtr attribute, IntPtr value, UIntPtr size, IntPtr previous, IntPtr returnedSize);

        [DllImport(Kernel)]
        internal static extern void DeleteProcThreadAttributeList(IntPtr list);

        [DllImport(Kernel, CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
        internal static extern bool CreateProcessW(string application, StringBuilder commandLine,
            IntPtr processSecurity, IntPtr threadSecurity, bool inheritHandles, uint flags,
            IntPtr environment, string directory, ref Startup startup, out ProcessInfo process);

        [DllImport(Kernel, SetLastError = true)]
        internal static extern bool CloseHandle(IntPtr handle);

        [DllImport(Kernel, SetLastError = true)]
        internal static extern uint WaitForSingleObject(IntPtr handle, uint milliseconds);

[DllImport(Kernel, SetLastError = true)]
        internal static extern bool TerminateProcess(IntPtr handle, uint code);

        [DllImport(Kernel, SetLastError = true)]
        internal static extern bool GetExitCodeProcess(IntPtr handle, out uint code);

        [DllImport(Kernel, SetLastError = true)]
        internal static extern bool SetHandleInformation(SafeFileHandle handle, uint mask, uint flags);

        [DllImport(Kernel, CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
        internal static extern bool WriteConsoleW(SafeFileHandle console, string text, uint length,
            out uint written, IntPtr reserved);

        [DllImport(Kernel, CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
        internal static extern SafeFileHandle CreateFileW(string name, uint access, uint sharing,
            IntPtr security, uint disposition, uint flags, IntPtr template);

        [DllImport(Kernel, CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
        internal static extern bool WriteConsoleInputW(SafeFileHandle console, ref MouseInput input,
            uint length, out uint written);

        [DllImport(Kernel, CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
        internal static extern bool PeekConsoleInputW(SafeFileHandle console, [Out] byte[] records,
            uint length, out uint read);

        [DllImport(Kernel, SetLastError = true)]
        internal static extern bool FlushConsoleInputBuffer(SafeFileHandle console);

        [DllImport(Kernel)]
        internal static extern uint GetProcessId(IntPtr process);

        [DllImport(Kernel, CharSet = CharSet.Unicode, ExactSpelling = true)]
        internal static extern uint GetConsoleTitleW(StringBuilder title, uint size);

        [DllImport(Kernel, SetLastError = true)]
        internal static extern bool GetConsoleMode(SafeFileHandle console, out uint mode);

        [DllImport(Kernel, SetLastError = true)]
        internal static extern bool GetConsoleScreenBufferInfo(SafeFileHandle console, out BufferInfo info);

        [DllImport(Kernel, CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
        internal static extern bool ReadConsoleOutputW(SafeFileHandle console, [Out] Cell[] cells,
            Coord size, Coord origin, ref Rect region);

        internal static IntPtr Start(string application, string arguments, string directory,
            Startup startup, uint attribute, IntPtr value, uint valueSize, bool inherit)
        {
            UIntPtr bytes = UIntPtr.Zero;
            InitializeProcThreadAttributeList(IntPtr.Zero, 1, 0, ref bytes);
            if (bytes == UIntPtr.Zero)
                throw new Win32Exception(Marshal.GetLastWin32Error(), "Attribute list size");
            IntPtr attributes = Marshal.AllocHGlobal(checked((int)bytes.ToUInt64()));
            bool ready = false;
            try
            {
                Check(InitializeProcThreadAttributeList(attributes, 1, 0, ref bytes),
                    "InitializeProcThreadAttributeList");
                ready = true;
                Check(UpdateProcThreadAttribute(attributes, 0, (UIntPtr)attribute,
                    value, new UIntPtr(valueSize), IntPtr.Zero, IntPtr.Zero), "UpdateProcThreadAttribute");

                startup.Size = Marshal.SizeOf(typeof(Startup));
                startup.Attributes = attributes;
                ProcessInfo process;
                var command = new StringBuilder("\"" + application + "\" " + arguments);
                const uint extendedStartupInfo = 0x00080000;
                Check(CreateProcessW(application, command, IntPtr.Zero, IntPtr.Zero,
                    inherit, extendedStartupInfo, IntPtr.Zero, directory, ref startup, out process),
                    "CreateProcessW");
                CloseHandle(process.Thread);
                return process.Process;
            }
            finally
            {
                if (ready) DeleteProcThreadAttributeList(attributes);
                Marshal.FreeHGlobal(attributes);
            }
        }

        internal static void Check(bool ok, string method)
        {
            if (!ok) throw new Win32Exception(Marshal.GetLastWin32Error(), method);
        }
    }

    public sealed class ConPty : IDisposable
    {
        private IntPtr console, actor;
        private FileStream input, output;
        private Thread reader;
        private readonly MemoryStream written = new MemoryStream();

        public ConPty(string program, string arguments, string directory, short width, short height)
        {
            SafeFileHandle ptyIn, keyboard, display, ptyOut;
            Native.Check(Native.CreatePipe(out ptyIn, out keyboard, IntPtr.Zero, 0), "CreatePipe(input)");
            using (ptyIn)
            using (keyboard)
            {
                Native.Check(Native.CreatePipe(out display, out ptyOut, IntPtr.Zero, 0), "CreatePipe(output)");
                using (ptyOut)
                {
                    try
                    {
                        Create(width, height, ptyIn, ptyOut);
                        input = new FileStream(Duplicate(keyboard), FileAccess.Write, 256, false);
                        output = new FileStream(display, FileAccess.Read, 4096, false);
                        reader = new Thread(Drain);
                        reader.IsBackground = true;
                        reader.Start();
                        Launch(program, arguments, directory);
                    }
                    catch
                    {
                        ptyIn.Dispose();
                        ptyOut.Dispose();
                        if (output == null) display.Dispose();
                        Dispose();
                        throw;
                    }
                }
            }
        }

        [DllImport(Native.Kernel)]
        private static extern IntPtr GetCurrentProcess();

        [DllImport(Native.Kernel, SetLastError = true)]
        private static extern bool DuplicateHandle(IntPtr fromProcess, SafeFileHandle original,
            IntPtr toProcess, out SafeFileHandle copy, uint access, bool inherit, uint options);

        private static SafeFileHandle Duplicate(SafeFileHandle original)
        {
            SafeFileHandle copy;
            IntPtr process = GetCurrentProcess();
            Native.Check(DuplicateHandle(process, original, process, out copy, 0, false, 2),
                "DuplicateHandle");
            return copy;
        }

        private void Create(short width, short height, SafeFileHandle read, SafeFileHandle write)
        {
            int result;
            try
            {
                result = Native.CreatePseudoConsole(new Native.Coord(width, height), read, write, 0,
                    out console);
            }
            catch (EntryPointNotFoundException)
            {
                throw new Unavailable("CreatePseudoConsole is not exported by this version of Windows");
            }
            if (result != 0)
                throw new Unavailable("CreatePseudoConsole HRESULT 0x" + result.ToString("X8"));
        }

        private void Launch(string application, string arguments, string directory)
        {
            const uint pseudoConsoleAttribute = 0x00020016;
            actor = Native.Start(application, arguments, directory, new Native.Startup(),
                pseudoConsoleAttribute, console, (uint)IntPtr.Size, false);
        }

        private void Drain()
        {
            var bytes = new byte[4096];
            try
            {
                int count;
                while ((count = output.Read(bytes, 0, bytes.Length)) > 0)
                    lock (written) written.Write(bytes, 0, count);
            }
            catch (IOException) { }
        }

        // The window titles the terminal was told so far, oldest first.
        public string[] Titles()
        {
            string text;
            lock (written) text = Encoding.UTF8.GetString(written.ToArray());
            MatchCollection found = Regex.Matches(text, "\x1b\\][02];([^\x07\x1b]*)");
            var titles = new string[found.Count];
            for (int i = 0; i < titles.Length; i++) titles[i] = found[i].Groups[1].Value;
            return titles;
        }

        public void Resize(short width, short height)
        {
            int result = Native.ResizePseudoConsole(console, new Native.Coord(width, height));
            if (result != 0)
                throw new InvalidOperationException("ResizePseudoConsole HRESULT 0x" + result.ToString("X8"));
        }

        public void Send(string keys)
        {
            byte[] bytes = Encoding.UTF8.GetBytes(keys);
            input.Write(bytes, 0, bytes.Length);
            input.Flush();
        }

        public bool ActorAlive {
            get { return Native.WaitForSingleObject(actor, 0) == 258; }
        }

        public void Dispose()
        {
            if (actor != IntPtr.Zero)
            {
                if (ActorAlive) Native.TerminateProcess(actor, 1);
                Native.CloseHandle(actor);
                actor = IntPtr.Zero;
            }
            if (input != null) input.Dispose();
            // The reader stays active during close: older ConPTY can block if its output pipe fills.
            if (console != IntPtr.Zero)
            {
                Native.ClosePseudoConsole(console);
                console = IntPtr.Zero;
            }
            if (reader != null) reader.Join();
            if (output != null) output.Dispose();
        }
    }

    // Creating a pseudoconsole attaches the observer, but does not guarantee its standard handles
    // point to that console: the CI driver has redirected handles. Reopen the private console and
    // supply only its handles to the app instead of passing those redirects through.
    public sealed class ConsoleApp : IDisposable
    {
        private IntPtr process;

        private ConsoleApp(IntPtr process) { this.process = process; }

        public uint Id { get { return Native.GetProcessId(process); } }

        public static ConsoleApp Launch(string application, string arguments, string directory)
        {
            using (var input = Screen.OpenConsole("CONIN$", true))
            using (var output = Screen.OpenConsole("CONOUT$", true))
            {
                var distinct = new IntPtr[] { input.DangerousGetHandle(), output.DangerousGetHandle() };
                var handles = GCHandle.Alloc(distinct, GCHandleType.Pinned);
                try
                {
                    var startup = new Native.Startup();
                    startup.Flags = 0x00000100; // STARTF_USESTDHANDLES
                    startup.Input = distinct[0];
                    startup.Output = distinct[1];
                    startup.Error = distinct[1];
                    const uint handleListAttribute = 0x00020002;
                    return new ConsoleApp(Native.Start(application, arguments, directory, startup,
                        handleListAttribute, handles.AddrOfPinnedObject(), (uint)(IntPtr.Size * distinct.Length), true));
                }
                finally { handles.Free(); }
            }
        }

        public bool HasExited
        {
            get
            {
                uint state = Native.WaitForSingleObject(process, 0);
                Native.Check(state != uint.MaxValue, "WaitForSingleObject(app)");
                return state == 0;
            }
        }

        public uint ExitCode
        {
            get
            {
                uint code;
                Native.Check(Native.GetExitCodeProcess(process, out code), "GetExitCodeProcess");
                return code;
            }
        }

        public void Kill()
        {
            if (!HasExited && !Native.TerminateProcess(process, 1) && !HasExited)
                Native.Check(false, "TerminateProcess(app)");
        }

        public void Dispose()
        {
            if (process == IntPtr.Zero) return;
            try { Kill(); }
            finally
            {
                Native.CloseHandle(process);
                process = IntPtr.Zero;
            }
        }
    }

    public sealed class Screen
    {
        public int Width;
        public int CursorX, CursorY;
        public uint InputMode;
        public string Title;
        public string[] Rows;

        internal static SafeFileHandle OpenConsole(string name, bool inherit = false)
        {
            const uint genericReadWrite = 0xc0000000;
            SafeFileHandle handle = Native.CreateFileW(name, genericReadWrite, 3, IntPtr.Zero,
                3, 0, IntPtr.Zero);
            Native.Check(!handle.IsInvalid, "Open " + name);
            if (inherit && !Native.SetHandleInformation(handle, 1, 1))
            {
                int error = Marshal.GetLastWin32Error();
                handle.Dispose();
                throw new Win32Exception(error, "SetHandleInformation(" + name + ")");
            }
            return handle;
        }

        public static void WriteLine(string line)
        {
            using (var console = OpenConsole("CONOUT$"))
            {
                string text = line + "\r\n";
                uint written;
                Native.Check(Native.WriteConsoleW(console, text, (uint)text.Length, out written,
                    IntPtr.Zero), "WriteConsoleW");
                if (written != text.Length) throw new IOException("Short WriteConsoleW");
            }
        }

        // One notch of the wheel up, as the console queues it for the application.
        public static void WheelUp()
        {
            using (var console = OpenConsole("CONIN$"))
            {
                var input = new Native.MouseInput {
                    EventType = 2, Position = new Native.Coord(5, 2), Buttons = 120u << 16, Flags = 4
                };
                uint written;
                Native.Check(Native.WriteConsoleInputW(console, ref input, 1, out written), "WriteConsoleInputW");
            }
        }

        public static void EmptyInput()
        {
            using (var input = OpenConsole("CONIN$"))
                Native.Check(Native.FlushConsoleInputBuffer(input), "FlushConsoleInputBuffer");
        }

        // The records that wait in the input: the kind; of a key: pressed or not, the key and how often.
        public static string WaitingInput()
        {
            var records = new byte[20 * 64];
            uint count;
            using (var input = OpenConsole("CONIN$"))
                Native.Check(Native.PeekConsoleInputW(input, records, 64, out count), "PeekConsoleInputW");
            var all = new string[count];
            for (int i = 0, at = 0; i < count; i++, at += 20)
                all[i] = records[at] != 1 ? "event " + records[at] : (records[at + 4] != 0 ? "press " : "release ")
                    + records[at + 10] + " x" + records[at + 8];
            return string.Join(", ", all);
        }

        private static string TitleNow()
        {
            var title = new StringBuilder(512);
            Native.GetConsoleTitleW(title, 512);
            return title.ToString();
        }

        // The time (Stopwatch ticks, one clock for every process) the text is first on the screen; 0: never.
        public static long AwaitText(string text, int milliseconds)
        {
            var waited = System.Diagnostics.Stopwatch.StartNew();
            while (waited.ElapsedMilliseconds < milliseconds)
            {
                Screen screen = Capture();
                long now = System.Diagnostics.Stopwatch.GetTimestamp();
                if (screen != null && Array.Exists(screen.Rows, row => row.Contains(text))) return now;
                Thread.Sleep(5);
            }
            return 0;
        }

        public static Screen Capture()
        {
            // Open fresh handles: an old CONOUT$ handle retains its buffer across an alternate-screen switch.
            using (var input = OpenConsole("CONIN$"))
            using (var output = OpenConsole("CONOUT$"))
            {
                uint mode;
                Native.BufferInfo info;
                Native.Check(Native.GetConsoleMode(input, out mode), "GetConsoleMode");
                Native.Check(Native.GetConsoleScreenBufferInfo(output, out info), "GetConsoleScreenBufferInfo");
                Native.Rect window = info.Window;
                short width = checked((short)(window.Right - window.Left + 1));
                short height = checked((short)(window.Bottom - window.Top + 1));
                Native.Coord size = new Native.Coord(width, height);
                var cells = new Native.Cell[width * height];
                Native.Rect read = window;
                Native.Check(Native.ReadConsoleOutputW(output, cells, size, new Native.Coord(0, 0),
                    ref read), "ReadConsoleOutputW");
                if (read.Right != window.Right || read.Bottom != window.Bottom)
                    return null; // ConPTY resized between queries; next snapshot gets the new window.
                return new Screen {
                    Width = width, CursorX = info.Cursor.X - window.Left, CursorY = info.Cursor.Y - window.Top,
                    InputMode = mode, Title = TitleNow(), Rows = ToRows(cells, width, height)
                };
            }
        }

        private static string[] ToRows(Native.Cell[] cells, int width, int height)
        {
            string[] rows = new string[height];
            char[] line = new char[width];
            for (int y = 0; y < height; ++y)
            {
                for (int x = 0; x < width; ++x)
                {
                    ushort value = cells[y * width + x].Character;
                    line[x] = value == 0 ? ' ' : (char)value;
                }
                rows[y] = new string(line).TrimEnd();
            }
            return rows;
        }
    }
}
