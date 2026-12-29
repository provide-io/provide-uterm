//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.Sockets;

namespace Provide.Uterm.TunnelClient;

/// <summary>
/// A local TCP port on the TCP channel of a tunnel. The channel carries one stream and names no
/// connection, so there is one at a time and others wait for their turn. What arrives while there
/// is none is for one that has gone, and is not given to the next. Port of <c>cli/_tcp_forward.py</c>.
/// </summary>
internal sealed class TcpForward(Client tunnel)
{
    private const int Chunk = 4096;

    private readonly SemaphoreSlim _free = new(1, 1);
    private readonly HashSet<TcpClient> _open = [];
    private Turn? _turn;
    private bool _isEnded;

    /// <summary>How long the far end may be silent once a connection has said all it had to say.</summary>
    internal TimeSpan Linger { get; init; } = TimeSpan.FromSeconds(5);

    /// <summary>How long a connection may take in nothing of what it is sent.</summary>
    internal TimeSpan ToTakeIn { get; init; } = TimeSpan.FromSeconds(30);

    /// <summary>What the far end does to the connection whose turn it is.</summary>
    private sealed class Turn(TcpClient connection)
    {
        private readonly CancellationTokenSource _over = new();
        private bool _isPatienceLimited;

        internal TcpClient Connection => connection;

        /// <summary>Done once the far end has ended it, or has been silent for too long.</summary>
        internal CancellationToken Over => _over.Token;

        internal void End() => _over.Cancel();

        internal void SaidAll(TimeSpan linger)
        {
            _isPatienceLimited = true;
            BePatient(linger);
        }

        /// <summary>How long the far end may still be silent, when that matters.</summary>
        internal void BePatient(TimeSpan time)
        {
            if (_isPatienceLimited) _over.CancelAfter(time);
        }
    }

    /// <summary>
    /// Take the connections that come to <paramref name="listener"/>, one after the other, until
    /// the tunnel ends or this is stopped. They end with it.
    /// </summary>
    /// <param name="port">What the far end is told of it.</param>
    internal async Task RunAsync(TcpListener listener, int port, CancellationToken ct)
    {
        using var over = CancellationTokenSource.CreateLinkedTokenSource(ct);
        var accepting = AcceptAsync(listener, over.Token);
        try
        {
            await tunnel.SendFrameAsync(TunnelControl.OpenTcpFrame(port), ct).ConfigureAwait(false);
            while (true) await TakeAsync(await tunnel.RecvMessageAsync(ct).ConfigureAwait(false)).ConfigureAwait(false);
        }
        catch (Exception error) when (Client.IsEnd(error))
        {
            // The tunnel is over.
        }

        await over.CancelAsync().ConfigureAwait(false);
        lock (_open)
        {
            _isEnded = true;
            _turn?.End();
            foreach (var one in _open) Abort(one);
        }

        await accepting.ConfigureAwait(false);
    }

    private async Task AcceptAsync(TcpListener listener, CancellationToken ct)
    {
        var served = new List<Task>();
        try
        {
            while (true)
            {
                served.RemoveAll(one => one.IsCompleted);
                served.Add(ServeAsync(await listener.AcceptTcpClientAsync(ct).ConfigureAwait(false), ct));
            }
        }
        catch (OperationCanceledException)
        {
            await Task.WhenAll(served).ConfigureAwait(false);
        }
    }

    /// <summary>What came through the tunnel, for the connection whose turn it is.</summary>
    private async Task TakeAsync(byte[] message)
    {
        if (_turn is not { Over.IsCancellationRequested: false } turn || message is not [TunnelProtocol.ChannelTcp, _, ..]) return;
        if (TunnelCodec.DecodeFrame(message).IsEof)
        {
            turn.End();
            return;
        }

        turn.BePatient(Timeout.InfiniteTimeSpan);
        using var limit = new CancellationTokenSource(ToTakeIn);
        try
        {
            await turn.Connection.GetStream().WriteAsync(message.AsMemory(2), limit.Token).ConfigureAwait(false);
        }
        catch (Exception error) when (error is IOException or OperationCanceledException or InvalidOperationException)
        {
            // It has gone, or takes in nothing: that ends the reading of it as well.
            Abort(turn.Connection);
        }

        turn.BePatient(Linger);
    }

    /// <summary>Take a connection, once those before it are done.</summary>
    private async Task ServeAsync(TcpClient connection, CancellationToken ct)
    {
        // The client forgets its socket when it is disposed of, which may be at any time.
        var socket = connection.Client;
        lock (_open)
        {
            if (_isEnded) Abort(connection);
            else _open.Add(connection);
        }

        try
        {
            await _free.WaitAsync(ct).ConfigureAwait(false);
            try
            {
                var turn = new Turn(connection);
                _turn = turn;
                await CarryAsync(turn, ct).ConfigureAwait(false);
            }
            finally
            {
                _turn = null;
                _free.Release();
            }

            // What it was sent may still be on its way, which holds up nobody.
            socket.Shutdown(SocketShutdown.Send);
        }
        catch (Exception error) when (error is OperationCanceledException or SocketException or ObjectDisposedException)
        {
            // The tunnel has ended, or the connection has.
        }
        finally
        {
            lock (_open) _open.Remove(connection);
            connection.Dispose();
        }
    }

    /// <summary>Send what the connection says, and then hear out the far end.</summary>
    private async Task CarryAsync(Turn turn, CancellationToken ct)
    {
        using var either = CancellationTokenSource.CreateLinkedTokenSource(ct, turn.Over);
        try
        {
            await SayAsync(turn.Connection, either.Token).ConfigureAwait(false);
            // One that the far end has ended says no more: the channel is the next one's.
            either.Token.ThrowIfCancellationRequested();
            await tunnel.SendFrameAsync(TunnelCodec.EncodeFrame(TunnelProtocol.ChannelTcp, [], TunnelProtocol.FlagEof), ct).ConfigureAwait(false);
            if (!turn.Connection.Connected) return;
            turn.SaidAll(Linger);
            await Task.Delay(Timeout.InfiniteTimeSpan, either.Token).ConfigureAwait(ConfigureAwaitOptions.SuppressThrowing);
        }
        catch (Exception error) when (Client.IsEnd(error))
        {
            // The far end or the tunnel has ended it, or there is nothing more to hear.
        }
    }

    private async Task SayAsync(TcpClient connection, CancellationToken ct)
    {
        var buffer = new byte[Chunk];
        while (true)
        {
            int count;
            try
            {
                count = await connection.GetStream().ReadAsync(buffer, ct).ConfigureAwait(false);
            }
            catch (Exception error) when (error is IOException or InvalidOperationException)
            {
                // It broke, which ends what it says as well.
                return;
            }

            if (count == 0) return;
            await tunnel.SendFrameAsync(TunnelCodec.EncodeFrame(TunnelProtocol.ChannelTcp, buffer.AsSpan(0, count)), ct).ConfigureAwait(false);
        }
    }

    /// <summary>End a connection at once, whatever is still on its way.</summary>
    private static void Abort(TcpClient connection)
    {
        try
        {
            connection.LingerState = new(true, 0);
        }
        catch (Exception error) when (error is SocketException or ObjectDisposedException or NullReferenceException)
        {
            // It has ended by itself.
        }

        connection.Dispose();
    }
}
