//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Runtime.InteropServices;

namespace Provide.Uterm.Pty;

/// <summary>
/// Unix PTY via libc openpty + posix_spawn (safe from multi-threaded .NET).
/// Master fd is exposed as a <see cref="SafeUnixFdStream"/>.
/// </summary>
internal static class NativeUnixPty
{
    [StructLayout(LayoutKind.Sequential)]
    internal struct Winsize
    {
        public ushort ws_row;
        public ushort ws_col;
        public ushort ws_xpixel;
        public ushort ws_ypixel;
    }

    // Opaque handles for posix_spawn file actions / attrs.
    //
    // This was 256, which is SMALLER THAN THE REAL STRUCT on glibc and was
    // corrupting the heap on every native spawn. Measured on x86_64 glibc 2.42:
    //
    //     sizeof(posix_spawn_file_actions_t) =  80
    //     sizeof(posix_spawnattr_t)          = 336
    //
    // posix_spawnattr_t carries two sigset_t members (128 bytes each on glibc),
    // so posix_spawnattr_init wrote 336 bytes into a 256-byte AllocHGlobal
    // block and ran 80 bytes past the end of it. The damage lands in whatever
    // glibc put next, so the process dies later and elsewhere -- the test host
    // aborted with "malloc(): invalid size (unsorted)" and "corrupted
    // double-linked list", never at the overflow itself.
    //
    // That is why the LiveParity/pty batch was skipped on CI as a "native host
    // residual" rather than fixed: the crash never pointed at this line.
    //
    // 1024 is not a guess at a size, it is a refusal to guess: it is 3x the
    // largest known layout, and these are two short-lived allocations per
    // spawn, so the slack costs nothing. Darwin's are pointer-sized and musl's
    // are far smaller; any future libc that exceeds this would have to more
    // than triple glibc's.
    private const int SpawnOpaqueBytes = 1024;

    [DllImport("libc", SetLastError = true)]
    private static extern int openpty(out int amaster, out int aslave, IntPtr name, IntPtr termp, ref Winsize winp);

    [DllImport("libc", SetLastError = true)]
    private static extern int close(int fd);

    [DllImport("libc", SetLastError = true)]
    private static extern int ioctl(int fd, UIntPtr request, ref Winsize arg);

    [DllImport("libc", SetLastError = true, EntryPoint = "ioctl")]
    private static extern int ioctl_apple_arm64(
        int fd, UIntPtr request, IntPtr x2, IntPtr x3, IntPtr x4, IntPtr x5, IntPtr x6, IntPtr x7, ref Winsize arg);

    [DllImport("libc", SetLastError = true)]
    private static extern int fcntl(int fd, int cmd, int arg);

    [DllImport("libc", SetLastError = true, EntryPoint = "fcntl")]
    private static extern int fcntl_apple_arm64(
        int fd, int cmd, IntPtr x2, IntPtr x3, IntPtr x4, IntPtr x5, IntPtr x6, IntPtr x7, int arg);

    /// <summary>
    /// ioctl and fcntl take a variable number of arguments. Apple's arm64 passes those on
    /// the stack, where a call that is declared like any other does not put them, and the
    /// callee reads whatever lies there. Six arguments nobody reads fill the registers.
    /// </summary>
    private static bool VariadicOnStack =>
        OperatingSystem.IsMacOS() && RuntimeInformation.ProcessArchitecture == Architecture.Arm64;

    private static int Fcntl(int fd, int cmd, int arg) =>
        VariadicOnStack ? fcntl_apple_arm64(fd, cmd, 0, 0, 0, 0, 0, 0, arg) : fcntl(fd, cmd, arg);

    [DllImport("libc", SetLastError = true)]
    private static extern int tcgetattr(int fd, IntPtr termios);

    [DllImport("libc", SetLastError = true)]
    private static extern int tcsetattr(int fd, int actions, IntPtr termios);

    [DllImport("libc", SetLastError = true)]
    private static extern int posix_spawn(
        out int pid,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string path,
        IntPtr fileActions,
        IntPtr attrp,
        IntPtr argv,
        IntPtr envp);

    [DllImport("libc", SetLastError = true)]
    private static extern int posix_spawn_file_actions_init(IntPtr fileActions);

    [DllImport("libc", SetLastError = true)]
    private static extern int posix_spawn_file_actions_destroy(IntPtr fileActions);

    [DllImport("libc", SetLastError = true)]
    private static extern int posix_spawn_file_actions_adddup2(IntPtr fileActions, int fildes, int newfildes);

    [DllImport("libc", SetLastError = true)]
    private static extern int posix_spawn_file_actions_addclose(IntPtr fileActions, int fildes);

    [DllImport("libc")]
    private static extern int posix_spawn_file_actions_addchdir_np(IntPtr fileActions, string path);

    [DllImport("libc")]
    private static extern int posix_spawn_file_actions_addclosefrom_np(IntPtr fileActions, int first);

    [DllImport("libc", SetLastError = true)]
    private static extern int posix_spawnattr_init(IntPtr attr);

    [DllImport("libc", SetLastError = true)]
    private static extern int posix_spawnattr_destroy(IntPtr attr);

    [DllImport("libc", SetLastError = true)]
    private static extern int posix_spawnattr_setflags(IntPtr attr, short flags);

    [DllImport("libc", SetLastError = true)]
    private static extern int posix_spawnattr_setsigdefault(IntPtr attr, IntPtr signals);

    [DllImport("libc", SetLastError = true)]
    private static extern int posix_spawnattr_setsigmask(IntPtr attr, IntPtr signals);

    [DllImport("libc", SetLastError = true)]
    private static extern int posix_spawn_file_actions_addopen(
        IntPtr fileActions, int fildes, [MarshalAs(UnmanagedType.LPUTF8Str)] string path, int flags, uint mode);

    [DllImport("libc", SetLastError = true)]
    private static extern int sigemptyset(IntPtr signals);

    [DllImport("libc", SetLastError = true)]
    private static extern int sigaddset(IntPtr signals, int signal);

    [DllImport("libc", SetLastError = true)]
    private static extern int ttyname_r(int fd, [Out] byte[] name, nint size);

    // SETSIGDEF and SETSIGMASK, and SETSID, which has another number on Darwin than on Linux.
    private static short SpawnFlags => (short)(0x0004 | 0x0008 | (OperatingSystem.IsMacOS() ? 0x0400 : 0x0080));

    private const int ReadWrite = 2;

    // SIGHUP, SIGINT, SIGQUIT, SIGPIPE, SIGTERM: what .NET or whoever started the server ignores.
    private static readonly int[] HeardAgain = [1, 2, 3, 13, 15];

    // More than any sigset_t: 128 bytes with glibc.
    private const int SignalsBytes = 256;

    private static UIntPtr Tiocswinsz =>
        RuntimeInformation.IsOSPlatform(OSPlatform.OSX)
            ? (UIntPtr)0x80087467UL
            : (UIntPtr)0x5414UL;

    private static UIntPtr Tiocgwinsz =>
        RuntimeInformation.IsOSPlatform(OSPlatform.OSX)
            ? (UIntPtr)0x40087468UL
            : (UIntPtr)0x5413UL;

    // More than any termios: 72 bytes on Darwin, 60 on Linux.
    internal const int TermiosBytes = 256;

    private const int FSetFd = 2;
    private const int FdCloexec = 1;
    private const int FGetFl = 3;
    private const int FSetFl = 4;

    internal static bool IsSupported =>
        RuntimeInformation.IsOSPlatform(OSPlatform.Linux) ||
        RuntimeInformation.IsOSPlatform(OSPlatform.OSX);

    internal static bool TryProbeOpenPty(out string detail)
    {
        if (!IsSupported)
        {
            detail = "POSIX PTY unsupported on this platform";
            return false;
        }

        try
        {
            var size = SizeOf(80, 24);
            if (openpty(out var master, out var slave, IntPtr.Zero, IntPtr.Zero, ref size) != 0)
            {
                var errno = Marshal.GetLastPInvokeError();
                detail = $"openpty failed (errno={errno})";
                return false;
            }

            try
            {
                detail = "POSIX PTY allocation works";
                return true;
            }
            finally
            {
                _ = close(master);
                _ = close(slave);
            }
        }
        catch (Exception ex)
        {
            detail = ex.Message;
            return false;
        }
    }

    private static Winsize SizeOf(int cols, int rows) => new()
    {
        ws_row = (ushort)Math.Clamp(rows, 1, 9999), ws_col = (ushort)Math.Clamp(cols, 1, 9999),
    };

    /// <summary>
    /// Start a program on a terminal of its own, to which Ctrl-C and a hang-up go as they do for
    /// one that a person has started. The terminal has its size before the program is there to
    /// see it, and does not echo unless <paramref name="echo"/> is set.
    /// </summary>
    /// <exception cref="ProgramStartException">There is no such program, or it cannot be run.</exception>
    internal static SafeUnixFdStream Spawn(
        string file, string[] args, int cols, int rows, IReadOnlyDictionary<string, string> environment, bool echo = false, bool switching = false, string? cwd = null)
    {
        var ws = SizeOf(cols, rows);
        if (openpty(out var master, out var slave, IntPtr.Zero, IntPtr.Zero, ref ws) != 0)
        {
            throw new InvalidOperationException("openpty failed: " + Marshal.GetLastPInvokeError());
        }

        // No other program that this process starts gets either end.
        _ = Fcntl(master, FSetFd, FdCloexec);
        _ = Fcntl(slave, FSetFd, FdCloexec);
        _ = Fcntl(master, FSetFl, Fcntl(master, FGetFl, 0) | (OperatingSystem.IsMacOS() ? 0x0004 : 0x0800)); // O_NONBLOCK
        if (!echo) SetNoEcho(slave);

        // The first program of a new session that opens a terminal has it as its own, by
        // which Ctrl-C reaches it. A descriptor that it is given does not do that.
        var name = new byte[1024];
        var path = ttyname_r(slave, name, name.Length) == 0
            ? System.Text.Encoding.UTF8.GetString(name, 0, Array.IndexOf(name, (byte)0))
            : null;

        // posix_spawn file actions: slave → 0/1/2, close master in child.
        var actionsMem = Marshal.AllocHGlobal(SpawnOpaqueBytes);
        var attrMem = Marshal.AllocHGlobal(SpawnOpaqueBytes);
        var signals = Marshal.AllocHGlobal(SignalsBytes);
        string[] argTexts = [file, .. args];
        var envTexts = environment.Select(one => $"{one.Key}={one.Value}").ToArray();
        var argv = IntPtr.Zero;
        var envp = IntPtr.Zero;
        try
        {
            Zero(actionsMem, SpawnOpaqueBytes);
            Zero(attrMem, SpawnOpaqueBytes);
            if (posix_spawn_file_actions_init(actionsMem) != 0)
            {
                throw new InvalidOperationException("posix_spawn_file_actions_init failed");
            }

            if (posix_spawnattr_init(attrMem) != 0)
            {
                throw new InvalidOperationException("posix_spawnattr_init failed");
            }

            if (posix_spawnattr_setflags(attrMem, SpawnFlags) != 0)
            {
                throw new InvalidOperationException("posix_spawnattr_setflags failed");
            }

            _ = sigemptyset(signals);
            _ = posix_spawnattr_setsigmask(attrMem, signals);
            foreach (var one in HeardAgain) _ = sigaddset(signals, one);
            _ = posix_spawnattr_setsigdefault(attrMem, signals);
            var opened = path is null
                ? posix_spawn_file_actions_adddup2(actionsMem, slave, 0)
                : posix_spawn_file_actions_addopen(actionsMem, 0, path, ReadWrite, 0);
            if (opened != 0 ||
                posix_spawn_file_actions_adddup2(actionsMem, 0, 1) != 0 ||
                posix_spawn_file_actions_adddup2(actionsMem, 0, 2) != 0 ||
                posix_spawn_file_actions_addclose(actionsMem, master) != 0 ||
                (slave > 2 && posix_spawn_file_actions_addclose(actionsMem, slave) != 0))
            {
                throw new InvalidOperationException("posix_spawn_file_actions setup failed");
            }

            if (cwd is not null && posix_spawn_file_actions_addchdir_np(actionsMem, cwd) != 0)
                throw new InvalidOperationException("cannot set the PTY working directory");

            if (switching && (posix_spawn_file_actions_addchdir_np(actionsMem, "/") != 0 ||
                posix_spawn_file_actions_addclosefrom_np(actionsMem, 3) != 0))
                throw new InvalidOperationException("cannot isolate the PTY program");

            argv = BuildTexts(argTexts);
            envp = BuildTexts(envTexts);
            var rc = posix_spawn(out var pid, file, actionsMem, attrMem, argv, envp);
            if (rc != 0)
            {
                throw new ProgramStartException(file, Marshal.GetPInvokeErrorMessage(rc), rc);
            }

            return new SafeUnixFdStream(master, slave, new UnixChild(pid));
        }
        catch
        {
            close(master);
            close(slave);
            throw;
        }
        finally
        {
            try { _ = posix_spawn_file_actions_destroy(actionsMem); } catch { /* ignore */ }
            try { _ = posix_spawnattr_destroy(attrMem); } catch { /* ignore */ }
            Marshal.FreeHGlobal(actionsMem);
            Marshal.FreeHGlobal(attrMem);
            Marshal.FreeHGlobal(signals);
            FreeTexts(argv, argTexts.Length);
            FreeTexts(envp, envTexts.Length);
        }
    }

    private static void SetNoEcho(int slave)
    {
        var termios = Marshal.AllocHGlobal(TermiosBytes);
        try
        {
            if (tcgetattr(slave, termios) != 0) return;
            // c_lflag is the fourth of the flags: 8 bytes each on Darwin, 4 on Linux. ECHO is 8 on both.
            var at = OperatingSystem.IsMacOS() ? 24 : 12;
            Marshal.WriteInt32(termios, at, Marshal.ReadInt32(termios, at) & ~0x8);
            _ = tcsetattr(slave, 0, termios);
        }
        finally
        {
            Marshal.FreeHGlobal(termios);
        }
    }

    internal static void SetSize(int masterFd, int cols, int rows)
    {
        var ws = SizeOf(cols, rows);
        var rc = VariadicOnStack
            ? ioctl_apple_arm64(masterFd, Tiocswinsz, 0, 0, 0, 0, 0, 0, ref ws)
            : ioctl(masterFd, Tiocswinsz, ref ws);
        if (rc != 0)
        {
            throw new InvalidOperationException("TIOCSWINSZ failed: " + Marshal.GetLastPInvokeError());
        }
    }

    /// <summary>The columns and rows of a terminal; 80 and 24 if it does not know them.</summary>
    internal static (int Columns, int Rows) SizeOf(int terminal)
    {
        var ws = new Winsize();
        _ = VariadicOnStack
            ? ioctl_apple_arm64(terminal, Tiocgwinsz, 0, 0, 0, 0, 0, 0, ref ws)
            : ioctl(terminal, Tiocgwinsz, ref ws);
        return ws is { ws_col: > 0, ws_row: > 0 } ? (ws.ws_col, ws.ws_row) : (80, 24);
    }

    private static void Zero(IntPtr p, int n)
    {
        for (var i = 0; i < n; i++)
        {
            Marshal.WriteByte(p, i, 0);
        }
    }

    /// <summary>A C array of texts, with a null after the last.</summary>
    private static IntPtr BuildTexts(string[] texts)
    {
        var n = texts.Length + 1;
        var ptrs = new IntPtr[n];
        for (var i = 0; i < texts.Length; i++)
        {
            ptrs[i] = Marshal.StringToCoTaskMemUTF8(texts[i]);
        }

        var block = Marshal.AllocCoTaskMem(IntPtr.Size * n);
        for (var i = 0; i < n; i++)
        {
            Marshal.WriteIntPtr(block, i * IntPtr.Size, ptrs[i]);
        }

        return block;
    }

    private static void FreeTexts(IntPtr argv, int stringCount)
    {
        if (argv == IntPtr.Zero)
        {
            return;
        }

        for (var i = 0; i < stringCount; i++)
        {
            var p = Marshal.ReadIntPtr(argv, i * IntPtr.Size);
            if (p != IntPtr.Zero)
            {
                Marshal.FreeCoTaskMem(p);
            }
        }

        Marshal.FreeCoTaskMem(argv);
    }
}

/// <summary>A program that could not be started.</summary>
internal sealed class ProgramStartException(string file, string reason, int error = 0) : Exception($"cannot start {file}: {reason}")
{
    internal string File { get; } = file;

    internal string Reason { get; } = reason;
    internal int Error { get; } = error;
}

/// <summary>
/// A program that this process started and has to wait for. Its number, which is that of its
/// group too, may be another program's once it has been waited for. So that is done last,
/// when nothing is sent there any more; until then it is only looked at.
/// </summary>
internal sealed class UnixChild(int pid)
{
    internal const int HangUp = 1;
    internal const int Killed = 9;

    private const int Wnohang = 1;
    private const int Wexited = 4;
    private const int ByNumber = 1; // P_PID

    private readonly object _lock = new();
    private bool _ended;
    private bool _waitedFor;

    private static int Wnowait => OperatingSystem.IsMacOS() ? 0x20 : 0x01000000;

    internal bool HasEnded()
    {
        lock (_lock)
        {
            if (_ended) return true;
            // What it says begins with the signal, or with 0 if there is nothing to say.
            var said = new int[64];
            // It fails when somebody else has waited for the program.
            if (waitid(ByNumber, pid, said, Wnohang | Wexited | Wnowait) != 0) _waitedFor = _ended = true;
            else _ended = said[0] != 0;
            return _ended;
        }
    }

    /// <summary>Send a signal to the program, or to all of its group.</summary>
    internal void Send(int signal, bool toAll)
    {
        lock (_lock)
        {
            if (!_waitedFor) _ = kill(toAll ? -pid : pid, signal);
        }
    }

    internal int? ExitCode { get; private set; }

    /// <summary>Whether it has ended, and nothing is left of it.</summary>
    internal bool IsWaitedFor()
    {
        lock (_lock)
        {
            if (_waitedFor) return true;
            var result = waitpid(pid, out var status, Wnohang);
            if (result == 0 || (result < 0 && Marshal.GetLastPInvokeError() == 4)) return false;
            if (result == pid)
            {
                var signal = status & 0x7f;
                ExitCode = signal == 0 ? (status >> 8) & 0xff : 128 + signal;
            }
            _waitedFor = true;
            return true;
        }
    }

    [DllImport("libc", SetLastError = true)]
    private static extern int kill(int pid, int sig);

    [DllImport("libc", SetLastError = true)]
    private static extern int waitpid(int pid, out int status, int options);

    [DllImport("libc", SetLastError = true)]
    private static extern int waitid(int kind, int id, [Out] int[] said, int options);
}

/// <summary>
/// Our end of a terminal and the program on the other. The program's end is open here too
/// for as long as the program is there: macOS throws away the last output of a program
/// 0.6 s after its end when nobody has read it and nobody else has the terminal open.
/// </summary>
internal sealed class SafeUnixFdStream(int master, int slave, UnixChild child) : Stream
{
    /// <summary>How often, and how many times, a program that was told to go is looked for.</summary>
    private static readonly TimeSpan Look = TimeSpan.FromMilliseconds(50);

    private const int Looks = 20;

    private static readonly TimeSpan LongestEnd = TimeSpan.FromSeconds(5);

    // What another try may answer: EAGAIN, on Linux and on Darwin.
    private const int NotNow = -1;

    private readonly object _lock = new();
    private int _slave = slave;
    private long? _drainUntil;
    private int _hungUp;
    private bool _disposed;

    /// <summary>Whether everything the program said has been read, and it has gone.</summary>
    internal bool AtEnd { get; private set; }

    public override bool CanRead => true;
    public override bool CanSeek => false;
    public override bool CanWrite => true;
    public override long Length => throw new NotSupportedException();
    public override long Position
    {
        get => throw new NotSupportedException();
        set => throw new NotSupportedException();
    }

    internal void Resize(int cols, int rows)
    {
        lock (_lock)
        {
            ObjectDisposedException.ThrowIf(_disposed, this);
            NativeUnixPty.SetSize(master, cols, rows);
        }
    }

    public override void Flush()
    {
    }

    public override int Read(byte[] buffer, int offset, int count) =>
        ReadAsync(buffer.AsMemory(offset, count)).AsTask().GetAwaiter().GetResult();

    public override async ValueTask<int> ReadAsync(Memory<byte> buffer, CancellationToken cancellationToken = default)
    {
        while (true)
        {
            cancellationToken.ThrowIfCancellationRequested();
            var n = ReadOnce(buffer.Span);
            if (n != NotNow) return n;
            await Task.Delay(15, cancellationToken).ConfigureAwait(false);
        }
    }

    internal int ReadOnce(Span<byte> buffer)
    {
        lock (_lock)
        {
            ObjectDisposedException.ThrowIf(_disposed, this);
            if (AtEnd || Environment.TickCount64 >= _drainUntil)
            {
                AtEnd = true;
                return 0;
            }
            var n = ReadAvailable(buffer);
            if (n == NotNow && _slave >= 0 && child.HasEnded())
            {
                // Pick up anything written between our first read and the exit.
                n = ReadAvailable(buffer);
                if (n == NotNow)
                {
                    CloseSlave();
                    // Another writer can keep the slave open. Bound the wait for
                    // final output even if that writer never closes its descriptor.
                    _drainUntil = Environment.TickCount64 + 2000;
                    n = ReadAvailable(buffer);
                }
            }

            AtEnd = n == 0 && buffer.Length > 0;
            return n;
        }
    }

    private int ReadAvailable(Span<byte> buffer)
    {
        var n = (int)read(master, ref MemoryMarshal.GetReference(buffer), buffer.Length);
        if (n >= 0) return n;
        return Marshal.GetLastPInvokeError() switch
        {
            11 or 35 => NotNow,
            5 => 0, // EIO, by which Linux says that nobody has the other end open.
            var error => throw new IOException("read failed: " + error),
        };
    }

    public override void Write(byte[] buffer, int offset, int count) =>
        Write(buffer.AsSpan(offset, count));

    /// <summary>Write all of it, however late the program reads: a terminal holds a few KB.</summary>
    public override void Write(ReadOnlySpan<byte> buffer)
    {
        while (buffer.Length > 0)
        {
            var n = WriteOnce(buffer);
            if (n == NotNow) Thread.Sleep(5);
            else buffer = buffer[n..];
        }
    }

    internal int WriteOnce(ReadOnlySpan<byte> buffer)
    {
        lock (_lock)
        {
            ObjectDisposedException.ThrowIf(_disposed, this);
            if (child.HasEnded()) throw new IOException("write failed: the program has ended");
            var n = (int)write(master, ref MemoryMarshal.GetReference(buffer), buffer.Length);
            if (n > 0) return n;
            var error = n == 0 ? 11 : Marshal.GetLastPInvokeError();
            return error is 11 or 35 ? NotNow : throw new IOException("write failed: " + error);
        }
    }

    /// <summary>
    /// Write all of it, unless that is given up: a program may read nothing for as long as it likes.
    /// </summary>
    public override async ValueTask WriteAsync(ReadOnlyMemory<byte> buffer, CancellationToken cancellationToken = default)
    {
        while (buffer.Length > 0)
        {
            var n = WriteOnce(buffer.Span);
            if (n == NotNow) await Task.Delay(5, cancellationToken).ConfigureAwait(false);
            else buffer = buffer[n..];
        }
    }

    public override Task WriteAsync(byte[] buffer, int offset, int count, CancellationToken cancellationToken) =>
        WriteAsync(buffer.AsMemory(offset, count), cancellationToken).AsTask();

    internal int? ExitCode => child.ExitCode;

    /// <summary>Tell the program that its terminal goes away. What it still says can be read.</summary>
    internal void HangUp()
    {
        // The share command can already have requested the final output.
        if (Interlocked.Exchange(ref _hungUp, 1) == 0) child.Send(UnixChild.HangUp, toAll: false);
    }

    public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();
    public override void SetLength(long value) => throw new NotSupportedException();

    private void CloseSlave()
    {
        if (_slave >= 0) _ = close(_slave);
        _slave = -1;
    }

    /// <summary>Give one caller exclusive use of the descriptors for shutdown.</summary>
    private bool BeginShutdown()
    {
        lock (_lock)
        {
            if (_disposed) return false;
            _disposed = true;
            return true;
        }
    }

    private void FinishShutdown()
    {
        child.Send(UnixChild.Killed, toAll: true);
        _ = close(master);
        CloseSlave();
    }

    /// <summary>
    /// Send the program a hangup and let it finish before closing the master.
    /// Closing it earlier can deliver a second hangup during cleanup.
    /// </summary>
    public async Task EndAsync()
    {
        if (!BeginShutdown()) return;
        try
        {
            HangUp();
            var discard = new byte[4096];
            for (var looked = 0; looked < Looks && !child.HasEnded(); looked++)
            {
                // Unread output can delay exit on macOS. The master is nonblocking.
                _ = read(master, ref discard[0], discard.Length);
                await Task.Delay(Look).ConfigureAwait(false);
            }
        }
        finally
        {
            FinishShutdown();
        }

        for (var until = DateTime.UtcNow + LongestEnd; !child.IsWaitedFor() && DateTime.UtcNow < until;) await Task.Delay(5).ConfigureAwait(false);
    }

    /// <summary>End the program, all of its group and the terminal at once.</summary>
    protected override void Dispose(bool disposing)
    {
        if (BeginShutdown())
        {
            FinishShutdown();
            SpinWait.SpinUntil(child.IsWaitedFor, LongestEnd);
        }

        base.Dispose(disposing);
    }

    [DllImport("libc", SetLastError = true)]
    private static extern nint read(int fd, ref byte buf, nint count);

    [DllImport("libc", SetLastError = true)]
    private static extern nint write(int fd, ref readonly byte buf, nint count);

    [DllImport("libc", SetLastError = true)]
    private static extern int close(int fd);
}
