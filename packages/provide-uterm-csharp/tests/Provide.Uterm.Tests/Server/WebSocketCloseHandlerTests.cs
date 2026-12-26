//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Diagnostics;
using System.Net.WebSockets;
using Provide.Uterm.Server;

namespace Provide.Uterm.Tests.Server;

public sealed class WebSocketCloseHandlerTests
{
    [Fact]
    public async Task NonCompletingCloseOutputIsBoundedAndAborted()
    {
        using var socket = new CloseSocket(completeClose: false);
        var watch = Stopwatch.StartNew();

        await WebSocketCloseHandler.CloseAndTerminateAsync(
            socket, WebSocketCloseStatus.ProtocolError, "bad", TimeSpan.FromMilliseconds(40));

        Assert.True(watch.Elapsed < TimeSpan.FromMilliseconds(500), $"close took {watch.Elapsed}");
        Assert.True(socket.CloseOutputCalled);
        Assert.True(socket.Aborted);
    }

    [Fact]
    public async Task ReceivedCloseIsAcknowledgedWithoutAbortWhenPeerCompletes()
    {
        using var socket = new CloseSocket(completeClose: true, WebSocketState.CloseReceived);

        await WebSocketCloseHandler.CloseAndTerminateAsync(
            socket, WebSocketCloseStatus.NormalClosure, "bye", TimeSpan.FromMilliseconds(40));

        Assert.True(socket.CloseOutputCalled);
        Assert.False(socket.Aborted);
        Assert.Equal(WebSocketState.Closed, socket.State);
    }

    [Fact]
    public async Task MissingPeerAcknowledgementIsWaitedForOnlyUntilDeadline()
    {
        using var socket = new CloseSocket(completeClose: true, closeOutputEndsSocket: false);
        var watch = Stopwatch.StartNew();

        await WebSocketCloseHandler.CloseAndTerminateAsync(
            socket, WebSocketCloseStatus.NormalClosure, "bye", TimeSpan.FromMilliseconds(40));

        Assert.True(watch.Elapsed >= TimeSpan.FromMilliseconds(30), $"close took {watch.Elapsed}");
        Assert.True(watch.Elapsed < TimeSpan.FromMilliseconds(500), $"close took {watch.Elapsed}");
        Assert.True(socket.Aborted);
    }

    [Fact]
    public async Task A_browser_that_never_accepts_the_close_frame_is_aborted()
    {
        foreach (var row in SecurityCorpus.Rows("slowbrowser_golden.json", "blocked_close", 2))
        {
            using var socket = new CloseSocket(completeClose: false);
            var browser = new UtermServer.BrowserWsConn(socket);
            var code = (WebSocketCloseStatus)row[0].GetInt32();
            var reason = row[1].GetString()!;
            await browser.CloseOutputAsync(code, reason).WaitAsync(TimeSpan.FromSeconds(5));
            Assert.Equal((code, reason), socket.Attempted);
            Assert.True(socket.Aborted);
        }
    }

    [Fact]
    public async Task A_close_waiting_behind_a_blocked_frame_aborts_without_another_write()
    {
        using var socket = new CloseSocket(completeClose: true);
        var browser = new UtermServer.BrowserWsConn(socket);
        using var cancel = new CancellationTokenSource(TimeSpan.FromSeconds(10));
        var writing = browser.SendTextAsync("frame", cancel.Token);
        await browser.CloseOutputAsync(WebSocketCloseStatus.NormalClosure, "bye")
            .WaitAsync(TimeSpan.FromSeconds(5));
        Assert.False(socket.CloseOutputCalled);
        Assert.True(socket.Aborted);
        await cancel.CancelAsync();
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() => writing);
    }

    private sealed class CloseSocket : WebSocket
    {
        private readonly bool _completeClose;
        private readonly TaskCompletionSource _never = new(TaskCreationOptions.RunContinuationsAsynchronously);
        private readonly TaskCompletionSource<WebSocketReceiveResult> _neverReceive =
            new(TaskCreationOptions.RunContinuationsAsynchronously);
        private readonly bool _closeOutputEndsSocket;
        private WebSocketState _state;

        public CloseSocket(
            bool completeClose,
            WebSocketState state = WebSocketState.Open,
            bool closeOutputEndsSocket = true)
        {
            _completeClose = completeClose;
            _state = state;
            _closeOutputEndsSocket = closeOutputEndsSocket;
        }

        public (WebSocketCloseStatus Code, string? Reason)? Attempted { get; private set; }
        public bool CloseOutputCalled => Attempted.HasValue;
        public bool Aborted { get; private set; }
        public override WebSocketCloseStatus? CloseStatus => null;
        public override string? CloseStatusDescription => null;
        public override WebSocketState State => _state;
        public override string? SubProtocol => null;

        public override void Abort()
        {
            Aborted = true;
            _state = WebSocketState.Aborted;
        }

        public override Task CloseAsync(WebSocketCloseStatus closeStatus, string? statusDescription,
            CancellationToken cancellationToken) => CloseOutputAsync(closeStatus, statusDescription, cancellationToken);

        public override Task CloseOutputAsync(WebSocketCloseStatus closeStatus, string? statusDescription,
            CancellationToken cancellationToken)
        {
            Attempted = (closeStatus, statusDescription);
            if (!_completeClose) return _never.Task;
            _state = _closeOutputEndsSocket ? WebSocketState.Closed : WebSocketState.CloseSent;
            return Task.CompletedTask;
        }

        public override void Dispose() => _state = WebSocketState.Closed;

        public override Task<WebSocketReceiveResult> ReceiveAsync(ArraySegment<byte> buffer,
            CancellationToken cancellationToken) => _neverReceive.Task;

        public override Task SendAsync(ArraySegment<byte> buffer, WebSocketMessageType messageType,
            bool endOfMessage, CancellationToken cancellationToken) => Task.Delay(Timeout.Infinite, cancellationToken);
    }
}
