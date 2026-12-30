//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Runtime.InteropServices;

namespace Provide.Uterm.Pty;

internal interface ILocalTerminal : IDisposable
{
    void Start();
    Task<int> ReadAsync(Memory<byte> buffer, CancellationToken ct);
    (int Columns, int Rows) Size();
    void Write(ReadOnlySpan<byte> data);
}

/// <summary>
/// The terminal that this program was started in, with every key as it is pressed. Port of
/// <c>TtyProxy</c>. Disposed of, the terminal is as it was before.
/// </summary>
internal sealed class LocalUnixTerminal : ILocalTerminal
{
    private const int Flush = 2; // TCSAFLUSH, on Darwin and on Linux.
    private const short IsThereInput = 1; // POLLIN
    private const int ToLook = 100;

    private readonly int _input;
    private readonly int _output;
    private readonly byte[] _before = new byte[NativeUnixPty.TermiosBytes];
    private bool _isRaw;

    /// <exception cref="InvalidOperationException">There is no terminal.</exception>
    internal LocalUnixTerminal(int input = 0, int output = 1)
    {
        (_input, _output) = (input, output);
        if (!IsTerminal(input)) throw new InvalidOperationException("standard input is no terminal");
    }

    internal static bool IsTerminal(int descriptor) => NativeUnixPty.IsSupported && isatty(descriptor) == 1;

    /// <summary>From now on no key means anything to the terminal itself.</summary>
    public void Start()
    {
        _ = tcgetattr(_input, _before);
        var raw = _before.ToArray();
        cfmakeraw(raw);
        _ = tcsetattr(_input, Flush, raw);
        _isRaw = true;
    }

    /// <summary>What is typed next; nothing once nobody can type any more. It looks for the end now and then.</summary>
    public async Task<int> ReadAsync(Memory<byte> buffer, CancellationToken ct)
    {
        // A read that waits cannot be given up, and would eat the next key of whoever is there afterwards.
        while (await Task.Run(() => IsTyped(ToLook), ct).ConfigureAwait(false) == false) ct.ThrowIfCancellationRequested();
        return Math.Max(0, (int)read(_input, ref MemoryMarshal.GetReference(buffer.Span), buffer.Length));
    }

    private bool IsTyped(int milliseconds)
    {
        var asked = new Asked { Descriptor = _input, Events = IsThereInput };
        return poll(ref asked, 1, milliseconds) != 0;
    }

    /// <summary>How many columns and rows it has.</summary>
    public (int Columns, int Rows) Size() => NativeUnixPty.SizeOf(_output);

    /// <summary>Show it all.</summary>
    /// <exception cref="IOException">Nobody sees it.</exception>
    public void Write(ReadOnlySpan<byte> data)
    {
        while (data.Length > 0)
        {
            var count = (int)write(_output, ref MemoryMarshal.GetReference(data), data.Length);
            if (count < 0) throw new IOException("the terminal is gone");
            data = data[count..];
        }
    }

    public void Dispose()
    {
        if (_isRaw) _ = tcsetattr(_input, Flush, _before);
        _isRaw = false;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct Asked
    {
        public int Descriptor;
        public short Events;
        public short Answered;
    }

    [DllImport("libc")]
    private static extern int isatty(int fd);

    [DllImport("libc")]
    private static extern int tcgetattr(int fd, [Out] byte[] termios);

    [DllImport("libc")]
    private static extern int tcsetattr(int fd, int actions, byte[] termios);

    [DllImport("libc")]
    private static extern void cfmakeraw([In, Out] byte[] termios);

    [DllImport("libc")]
    private static extern int poll(ref Asked asked, nuint count, int milliseconds);

    [DllImport("libc")]
    private static extern nint read(int fd, ref byte buffer, nint count);

    [DllImport("libc")]
    private static extern nint write(int fd, ref readonly byte buffer, nint count);
}
