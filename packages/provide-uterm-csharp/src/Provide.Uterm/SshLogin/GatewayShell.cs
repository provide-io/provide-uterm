//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.Sockets;
using System.Text;
using System.Threading.Channels;
using Microsoft.DevTunnels.Ssh;
using Microsoft.DevTunnels.Ssh.Events;
using Microsoft.DevTunnels.Ssh.IO;
using Microsoft.DevTunnels.Ssh.Messages;
using Provide.Uterm.Colors;
using SshBuffer = Microsoft.DevTunnels.Ssh.Buffer;

namespace Provide.Uterm.SshLogin;

/// <summary>One terminal of a visitor: a shell, and nothing but a shell.</summary>
internal sealed class GatewayShell : ITerminal
{
    /// <summary>How much typing is kept for a server that does not take it yet; a client has to wait then.</summary>
    internal const int MaxTypedBytes = 64 * 1024;

    private readonly SshChannel _channel;
    private readonly Allowance _allowance;
    private readonly Func<ITerminal, CancellationToken, Task<int>> _run;
    private readonly Action _endConnection;
    private readonly CancellationTokenSource _ended;
    private readonly Channel<byte[]> _typed = Channel.CreateUnbounded<byte[]>(new UnboundedChannelOptions { SingleReader = true, SingleWriter = true });

    private int _waiting;
    private string _term = "";
    private string _colorTerm = "";
    private volatile int _rows;

    internal GatewayShell(
        SshChannel channel, Allowance allowance, Func<ITerminal, CancellationToken, Task<int>> run, Action endConnection, CancellationToken connectionEnded)
    {
        (_channel, _allowance, _run, _endConnection) = (channel, allowance, run, endConnection);
        _ended = CancellationTokenSource.CreateLinkedTokenSource(connectionEnded);
        channel.DataReceived += (_, data) => Take(data);
        channel.Request += (_, request) => Answer(request);
        channel.Closed += (_, _) =>
        {
            IsOver = true;
            _ended.Cancel();
        };
    }

    internal bool IsOver { get; private set; }

    /// <summary>What the visitor sees, until it is over; nothing before they ask for a shell.</summary>
    internal Task Visit { get; private set; } = Task.CompletedTask;

    public int Rows => _rows;

    public ColorMode ColorMode { get; private set; }

    public async Task<byte[]> ReadAsync(CancellationToken cancellationToken)
    {
        if (!await _typed.Reader.WaitToReadAsync(cancellationToken).ConfigureAwait(false) || !_typed.Reader.TryRead(out var typed)) return [];
        Interlocked.Add(ref _waiting, -typed.Length);
        _channel.AdjustWindow((uint)typed.Length);
        return typed;
    }

    public async Task WriteAsync(byte[] data, CancellationToken cancellationToken)
    {
        if (data.Length == 0) return;
        try
        {
            // Not cancelled but left behind: half a packet would spoil the whole connection.
            await _channel.SendAsync(SshBuffer.From(data), CancellationToken.None).WaitAsync(cancellationToken).ConfigureAwait(false);
        }
        catch (Exception gone) when (gone is ObjectDisposedException or SshConnectionException or InvalidOperationException or IOException or SocketException)
        {
            throw new LeftException();
        }
    }

    private void Take(SshBuffer data)
    {
        if (data.Count == 0)
        {
            // They type no more; what the server still sends is still shown.
            _typed.Writer.TryComplete();
        }
        else if (data.Count > _channel.MaxPacketSize || Interlocked.Add(ref _waiting, data.Count) > MaxTypedBytes + _channel.MaxPacketSize)
        {
            // More than it was told that it may send.
            _endConnection();
        }
        else
        {
            _typed.Writer.TryWrite(data.ToArray());
        }
    }

    private void Answer(SshRequestEventArgs<ChannelRequestMessage> asked)
    {
        var fields = asked.Request.ConvertTo<AnyRequest>().Fields;
        switch (asked.RequestType)
        {
            case "env" when Visit == Task.CompletedTask:
                var (name, value) = (fields.ReadBinary(), fields.ReadBinary());
                if (!_allowance.Take(name.Count, value.Count))
                {
                    SshGateway.Log.Warn("gateway_too_much_environment");
                    asked.ResponseTask = EndAsync();
                    return;
                }

                if (Encoding.ASCII.GetString(name.ToArray()) == "COLORTERM") _colorTerm = Encoding.ASCII.GetString(value.ToArray());
                asked.IsAuthorized = true;
                break;
            case "pty-req":
                _term = fields.ReadString(Encoding.ASCII);
                Resize(ref fields);
                asked.IsAuthorized = true;
                break;
            case "window-change":
                Resize(ref fields);
                asked.IsAuthorized = true;
                break;
            case "shell" when Visit == Task.CompletedTask:
                ColorMode = ColorModes.OfTerminal(_term, _colorTerm) ?? ColorMode.Passthrough;
                var begin = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
                Visit = RunAsync(begin.Task);
                asked.IsAuthorized = true;
                // Not before the client knows that it has a shell.
                asked.ResponseContinuation = _ =>
                {
                    begin.SetResult();
                    return Task.CompletedTask;
                };
                break;
        }
    }

    private void Resize(ref SshDataReader fields) => _rows = WindowSize.Of(fields.ReadUInt32(), fields.ReadUInt32()).Rows;

    private async Task<SshMessage> EndAsync()
    {
        await GatewayConnection.Announcer.EndAsync(_channel.Session, SshDisconnectReason.ProtocolError, "Too much environment").ConfigureAwait(false);
        return new ChannelFailureMessage();
    }

    private async Task RunAsync(Task begin)
    {
        var status = 1u;
        try
        {
            await begin.WaitAsync(_ended.Token).ConfigureAwait(false);
            status = (uint)await _run(this, _ended.Token).ConfigureAwait(false);
        }
        catch (Exception end) when (end is OperationCanceledException or LeftException)
        {
            return;
        }
        catch (Exception fault)
        {
            ServerClient.Warn("gateway_visit_failed", "error", fault.GetType().Name);
        }

        // They may go first, which is no fault.
        var closed = _channel.CloseAsync(status, CancellationToken.None).ContinueWith(done => done.Exception, TaskScheduler.Default);
        await Task.WhenAny(closed, Task.Delay(Timeout.Infinite, _ended.Token)).ConfigureAwait(false);
    }

    /// <summary>A request of any type, with what follows its head.</summary>
    internal sealed class AnyRequest : ChannelRequestMessage
    {
        internal SshDataReader Fields { get; private set; }

        protected override void OnRead(ref SshDataReader reader)
        {
            base.OnRead(ref reader);
            Fields = reader;
        }
    }
}
