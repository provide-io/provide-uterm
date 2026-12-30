//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Threading.Channels;
using Provide.Uterm.Pty;

namespace Provide.Uterm.Tests.Cli;

/// <summary>Exercise the command loops independently of native PTY availability.</summary>
internal sealed class MemoryTerminal : ILocalTerminal
{
    private readonly Channel<byte> _input = Channel.CreateBounded<byte>(256);
    private readonly Channel<string> _output = Channel.CreateBounded<string>(128);
    private string _pending = "";
    internal bool Active { get; private set; }
    public void Start() => Active = true;
    public (int Columns, int Rows) Size() => (120, 24);

    public async Task<int> ReadAsync(Memory<byte> buffer, CancellationToken ct)
    {
        var first = await _input.Reader.ReadAsync(ct);
        buffer.Span[0] = first;
        var count = 1;
        while (count < buffer.Length && _input.Reader.TryRead(out var next)) buffer.Span[count++] = next;
        return count;
    }

    internal void Type(string keys)
    {
        foreach (var key in Encoding.UTF8.GetBytes(keys)) Assert.True(_input.Writer.TryWrite(key));
    }

    public void Write(ReadOnlySpan<byte> data)
    {
        Assert.True(Active);
        Assert.True(_output.Writer.TryWrite(Encoding.UTF8.GetString(data)));
    }

    internal async Task UntilAsync(string expected)
    {
        using var limit = new CancellationTokenSource(RunningCommand.Soon);
        int at;
        while ((at = _pending.IndexOf(expected, StringComparison.Ordinal)) < 0)
        {
            _pending += await _output.Reader.ReadAsync(limit.Token);
            Assert.True(_pending.Length <= 1024 * 1024);
        }
        _pending = _pending[(at + expected.Length)..];
    }

    public void Dispose()
    {
        Active = false;
        _output.Writer.TryComplete();
        _input.Writer.TryComplete();
    }
}
