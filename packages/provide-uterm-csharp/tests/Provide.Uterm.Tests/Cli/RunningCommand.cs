//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using Provide.Uterm.Cli;

namespace Provide.Uterm.Tests.Cli;

/// <summary>A command as somebody runs it in a terminal: it says things, and ends by itself or with Ctrl-C.</summary>
internal sealed class RunningCommand : IAsyncDisposable
{
    internal static readonly TimeSpan Soon = TimeSpan.FromSeconds(30);

    private readonly Action _usual = Root.WaitForCancel;
    private readonly TaskCompletionSource _isStopped = new(TaskCreationOptions.RunContinuationsAsynchronously);
    private readonly Written _out = new();
    private readonly Written _err = new();
    private readonly Task<int> _status;

    internal RunningCommand(params string[] args)
    {
        Root.WaitForCancel = () => _isStopped.Task.GetAwaiter().GetResult();
        _status = Task.Run(() => Root.ExecuteAsync(args, _out, _err));
    }

    /// <summary>What a command writes, which can be read while it runs.</summary>
    private sealed class Written : TextWriter
    {
        private readonly StringBuilder _text = new();

        public override Encoding Encoding => Encoding.UTF8;

        public override void Write(char value)
        {
            lock (_text) _text.Append(value);
        }

        public override void Write(string? value)
        {
            lock (_text) _text.Append(value);
        }

        public override void WriteLine(string? value) => Write(value + "\n");

        public override void WriteLine() => Write("\n");

        public override string ToString()
        {
            lock (_text) return _text.ToString();
        }
    }

    internal string Out => _out.ToString();

    internal string Err => _err.ToString();

    internal bool IsOver => _status.IsCompleted;

    /// <summary>Returns when the command has said it, or cannot say it any more.</summary>
    internal async Task SaysAsync(string what)
    {
        using var limit = new CancellationTokenSource(Soon);
        while (!Out.Contains(what, StringComparison.Ordinal) && !Err.Contains(what, StringComparison.Ordinal) && !IsOver)
        {
            await Task.Delay(5, limit.Token);
        }
    }

    internal void Stop() => _isStopped.TrySetResult();

    /// <summary>How it ended, by itself, and what it said.</summary>
    internal async Task<(int Status, string Out, string Err)> EndAsync(TimeSpan? within = null) =>
        (await _status.WaitAsync(within ?? Soon), Out, Err);

    /// <summary>A command that is stopped as soon as it has said <paramref name="what"/>, or ends without.</summary>
    internal static (int Status, string Out, string Err) Until(string what, params string[] args) => Task.Run(async () =>
    {
        await using var one = new RunningCommand(args);
        await one.SaysAsync(what);
        one.Stop();
        return await one.EndAsync();
    }).GetAwaiter().GetResult();

    public async ValueTask DisposeAsync()
    {
        Stop();
        try
        {
            await _status.WaitAsync(Soon);
        }
        finally
        {
            Root.WaitForCancel = _usual;
        }
    }
}
