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

    [DllImport("libc", SetLastError = true)]
    private static extern int posix_spawnattr_init(IntPtr attr);

    [DllImport("libc", SetLastError = true)]
    private static extern int posix_spawnattr_destroy(IntPtr attr);

    [DllImport("libc", SetLastError = true)]
    private static extern int posix_spawnattr_setflags(IntPtr attr, short flags);

    // POSIX_SPAWN_SETSID = 0x0400 on Darwin and Linux glibc.
    private const short PosixSpawnSetsid = 0x0400;

    private static UIntPtr Tiocswinsz =>
        RuntimeInformation.IsOSPlatform(OSPlatform.OSX)
            ? (UIntPtr)0x80087467UL
            : (UIntPtr)0x5414UL;

    // More than any termios: 72 bytes on Darwin, 60 on Linux.
    private const int TermiosBytes = 256;

    private const int FSetFd = 2;
    private const int FdCloexec = 1;
    private const int FGetFl = 3;
    private const int FSetFl = 4;

    internal static bool IsSupported =>
        RuntimeInformation.IsOSPlatform(OSPlatform.Linux) ||
        RuntimeInformation.IsOSPlatform(OSPlatform.OSX);

    private static Winsize SizeOf(int cols, int rows) => new()
    {
        ws_row = (ushort)Math.Clamp(rows, 1, 9999), ws_col = (ushort)Math.Clamp(cols, 1, 9999),
    };

    /// <summary>
    /// Start a program on a terminal of its own. The terminal has its size, and does not
    /// echo, before the program is there to see it.
    /// </summary>
    internal static SafeUnixFdStream Spawn(
        string file, string[] args, int cols, int rows, IReadOnlyDictionary<string, string> environment)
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
        SetNoEcho(slave);

        // posix_spawn file actions: slave → 0/1/2, close master in child.
        var actionsMem = Marshal.AllocHGlobal(SpawnOpaqueBytes);
        var attrMem = Marshal.AllocHGlobal(SpawnOpaqueBytes);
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

            _ = posix_spawnattr_setflags(attrMem, PosixSpawnSetsid);
            if (posix_spawn_file_actions_adddup2(actionsMem, slave, 0) != 0 ||
                posix_spawn_file_actions_adddup2(actionsMem, slave, 1) != 0 ||
                posix_spawn_file_actions_adddup2(actionsMem, slave, 2) != 0 ||
                posix_spawn_file_actions_addclose(actionsMem, master) != 0 ||
                (slave > 2 && posix_spawn_file_actions_addclose(actionsMem, slave) != 0))
            {
                throw new InvalidOperationException("posix_spawn_file_actions setup failed");
            }

            argv = BuildTexts(argTexts);
            envp = BuildTexts(envTexts);
            var rc = posix_spawn(out var pid, file, actionsMem, attrMem, argv, envp);
            if (rc != 0)
            {
                throw new InvalidOperationException("posix_spawn failed: " + rc);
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

/// <summary>
/// A program that this process started and has to wait for. Once it has been waited for
/// its number may be another program's, so nothing is sent there any more.
/// </summary>
internal sealed class UnixChild(int pid)
{
    private const int SigKill = 9;
    private const int Wnohang = 1;

    private readonly object _lock = new();
    private bool _ended;

    internal bool HasEnded()
    {
        lock (_lock)
        {
            // Another answer than 0 is its number, or that somebody else has waited for it.
            return _ended = _ended || waitpid(pid, out _, Wnohang) != 0;
        }
    }

    internal void Kill()
    {
        lock (_lock)
        {
            if (!_ended) _ = kill(pid, SigKill);
        }
    }

    [DllImport("libc", SetLastError = true)]
    private static extern int kill(int pid, int sig);

    [DllImport("libc", SetLastError = true)]
    private static extern int waitpid(int pid, out int status, int options);
}

/// <summary>
/// Our end of a terminal and the program on the other. The program's end is open here too
/// for as long as the program is there: macOS throws away the last output of a program
/// 0.6 s after its end when nobody has read it and nobody else has the terminal open.
/// </summary>
internal sealed class SafeUnixFdStream(int master, int slave, UnixChild child) : Stream
{
    // What another try may answer: EAGAIN, on Linux and on Darwin.
    private const int NotNow = -1;

    private readonly object _lock = new();
    private int _slave = slave;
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

    private int ReadOnce(Span<byte> buffer)
    {
        lock (_lock)
        {
            ObjectDisposedException.ThrowIf(_disposed, this);
            var n = ReadAvailable(buffer);
            if (n == NotNow && _slave >= 0 && child.HasEnded())
            {
                // What it wrote after the read above is still there. Then the terminal
                // ends as soon as nobody has it open, we included.
                n = ReadAvailable(buffer);
                if (n == NotNow)
                {
                    CloseSlave();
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

    private int WriteOnce(ReadOnlySpan<byte> buffer)
    {
        lock (_lock)
        {
            ObjectDisposedException.ThrowIf(_disposed, this);
            if (child.HasEnded()) throw new IOException("write failed: the program has ended");
            var n = (int)write(master, ref MemoryMarshal.GetReference(buffer), buffer.Length);
            if (n >= 0) return n;
            var error = Marshal.GetLastPInvokeError();
            return error is 11 or 35 ? NotNow : throw new IOException("write failed: " + error);
        }
    }

    public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();
    public override void SetLength(long value) => throw new NotSupportedException();

    private void CloseSlave()
    {
        if (_slave >= 0) _ = close(_slave);
        _slave = -1;
    }

    /// <summary>
    /// End the program and the terminal. Ours is closed before the program is waited for:
    /// one that has ended may still wait for somebody to read what it said.
    /// </summary>
    protected override void Dispose(bool disposing)
    {
        lock (_lock)
        {
            if (!_disposed)
            {
                _disposed = true;
                child.Kill();
                _ = close(master);
                CloseSlave();
                SpinWait.SpinUntil(child.HasEnded, TimeSpan.FromSeconds(5));
            }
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
