//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Runtime.InteropServices;
using System.Text;
using Provide.Uterm.Pty;

namespace Provide.Uterm.Tests.Cli;

/// <summary>A terminal that a command is started in, and whoever sits in front of it.</summary>
internal sealed class OwnTerminal : IDisposable
{
    private readonly int _person;
    private readonly int _program;
    private readonly byte[] _settings;
    private readonly StringBuilder _shown = new();
    private readonly Thread _looks;

    private OwnTerminal(int person, int program)
    {
        (_person, _program) = (person, program);
        _settings = Settings();
        _looks = new Thread(Look) { IsBackground = true };
        _looks.Start();
    }

    internal static OwnTerminal Open(int columns = 80, int rows = 24)
    {
        Assert.Equal(0, openpty(out var person, out var program, 0, 0, 0));
        NativeUnixPty.SetSize(person, columns, rows);
        return new(person, program);
    }

    /// <summary>What the command sees of it.</summary>
    internal int ProgramDescriptor => _program;

    internal LocalUnixTerminal Terminal() => new(_program, _program);

    internal string Shown
    {
        get { lock (_shown) return _shown.ToString(); }
    }

    private byte[] Settings()
    {
        var held = new byte[NativeUnixPty.TermiosBytes];
        Assert.Equal(0, tcgetattr(_program, held));
        return held;
    }

    /// <summary>Whether its keys mean what they meant before a command had it.</summary>
    internal bool IsAsBefore() => Settings().SequenceEqual(_settings);

    /// <summary>A command throws away what was typed before it took the terminal.</summary>
    internal async Task UntilTakenAsync()
    {
        using var limit = new CancellationTokenSource(RunningCommand.Soon);
        while (IsAsBefore()) await Task.Delay(5, limit.Token);
    }

    internal void Resize(int columns, int rows) => NativeUnixPty.SetSize(_person, columns, rows);

    internal Task TypeAsync(string text)
    {
        var bytes = Encoding.UTF8.GetBytes(text);
        Assert.Equal(bytes.Length, write(_person, bytes, bytes.Length));
        return Task.CompletedTask;
    }

    internal async Task UntilShownAsync(string what)
    {
        using var limit = new CancellationTokenSource(RunningCommand.Soon);
        while (!Shown.Contains(what, StringComparison.Ordinal))
        {
            if (limit.IsCancellationRequested) Assert.Fail($"{what} is not shown, but {Shown}");
            await Task.Delay(5);
        }
    }

    internal void Forget()
    {
        lock (_shown) _shown.Clear();
    }

    private void Look()
    {
        var buffer = new byte[4096];
        var decoder = Encoding.UTF8.GetDecoder();
        var text = new char[4096];
        while (read(_person, buffer, buffer.Length) is var count and > 0)
        {
            var chars = decoder.GetChars(buffer, 0, (int)count, text, 0);
            lock (_shown) _shown.Append(text, 0, chars);
        }
    }

    public void Dispose()
    {
        // Nobody writes to it any more, which ends the looking.
        _ = close(_program);
        _looks.Join(RunningCommand.Soon);
        _ = close(_person);
    }

    [DllImport("libc")]
    private static extern int openpty(out int person, out int program, nint name, nint settings, nint size);

    [DllImport("libc")]
    private static extern int tcgetattr(int fd, [Out] byte[] settings);

    [DllImport("libc")]
    private static extern nint read(int fd, [Out] byte[] buffer, nint count);

    [DllImport("libc")]
    private static extern nint write(int fd, byte[] buffer, nint count);

    [DllImport("libc")]
    private static extern int close(int fd);
}
