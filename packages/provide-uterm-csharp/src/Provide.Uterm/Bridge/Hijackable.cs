//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Transports;

namespace Provide.Uterm.Bridge;

/// <summary>
/// Checkpoint hijackability primitives a worker embeds.
/// Port of packages/provide-uterm-go/bridge/hijackable.go.
/// </summary>
public sealed class Hijackable
{
    private readonly object _lock = new();
    private bool _hijacked;
    private int _stepTokens;
    private DateTime _lastProgress = DateTime.UtcNow;
    private TaskCompletionSource _gate = CreateOpenGate();
    private CancellationTokenSource? _watchdogCts;
    private Task? _watchdogTask;

    private static TaskCompletionSource CreateOpenGate()
    {
        var tcs = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        tcs.TrySetResult();
        return tcs;
    }

    private static TaskCompletionSource CreateClosedGate() =>
        new(TaskCreationOptions.RunContinuationsAsynchronously);

    public async Task AwaitIfHijacked(CancellationToken cancellationToken = default)
    {
        Task waitTask;
        lock (_lock)
        {
            if (!_hijacked)
            {
                return;
            }

            if (_stepTokens > 0)
            {
                _stepTokens--;
                return;
            }

            waitTask = _gate.Task;
        }

        await waitTask.WaitAsync(cancellationToken);
    }

    public void SetHijacked(bool enabled)
    {
        lock (_lock)
        {
            if (enabled == _hijacked)
            {
                return;
            }

            _hijacked = enabled;
            if (enabled)
            {
                _stepTokens = 0;
                _gate = CreateClosedGate();
            }
            else
            {
                _gate.TrySetResult();
                _gate = CreateOpenGate();
            }
        }
    }

    public void RequestStep(int tokens = 2)
    {
        lock (_lock)
        {
            if (!_hijacked)
            {
                return;
            }

            // Checkpoints consume tokens on entry. A waiter already blocked
            // on the resume gate stays there until the hijack ends.
            _stepTokens += Math.Clamp(tokens, 0, 100 - _stepTokens);
        }
    }

    public bool IsHijacked()
    {
        lock (_lock)
        {
            return _hijacked;
        }
    }

    public void MarkProgress()
    {
        lock (_lock)
        {
            _lastProgress = DateTime.UtcNow;
        }
    }

    public void StartWatchdog(TimeSpan? stuckTimeout = null, TimeSpan? checkInterval = null, Action? onStuck = null)
    {
        stuckTimeout ??= TimeSpan.FromSeconds(120);
        checkInterval ??= TimeSpan.FromSeconds(5);
        if (checkInterval < TimeSpan.FromMilliseconds(500))
        {
            checkInterval = TimeSpan.FromMilliseconds(500);
        }

        StopWatchdog();
        var cts = new CancellationTokenSource();
        _watchdogCts = cts;
        _watchdogTask = Task.Run(async () =>
        {
            while (!cts.IsCancellationRequested)
            {
                try
                {
                    await Task.Delay(checkInterval.Value, cts.Token);
                }
                catch (OperationCanceledException)
                {
                    break;
                }

                DateTime last;
                lock (_lock)
                {
                    last = _lastProgress;
                }

                if (DateTime.UtcNow - last >= stuckTimeout)
                {
                    try
                    {
                        onStuck?.Invoke();
                    }
                    catch
                    {
                    }
                }
            }
        }, cts.Token);
    }

    public void StopWatchdog()
    {
        var cts = _watchdogCts;
        _watchdogCts = null;
        if (cts is not null)
        {
            cts.Cancel();
            cts.Dispose();
        }
    }
}

/// <summary>Worker-side link contract (connection lifecycle hooks).</summary>
public interface IWorkerLink
{
    Task ConnectAsync(Uri hubUri, CancellationToken cancellationToken = default);
    Task DisconnectAsync(CancellationToken cancellationToken = default);
    Task SendTerminalAsync(byte[] data, CancellationToken cancellationToken = default);
    Task SendControlAsync(IReadOnlyDictionary<string, object?> frame, CancellationToken cancellationToken = default);
    bool IsConnected { get; }
}

/// <summary>Worker-side terminal and control output to the hub.</summary>
public sealed class TermBridge : IWorkerLink, IAsyncDisposable
{
    public int MaxMessageBytes { get; }

    public TermBridge(int maxMessageBytes = WebSocketTransport.DefaultMaxMessageBytes) =>
        MaxMessageBytes = WebSocketTransport.MessageLimit(maxMessageBytes);

    private WebSocketTransport? _link;
    private Task _reading = Task.CompletedTask;

    public bool IsConnected => _link?.IsConnected() == true;

    public async Task ConnectAsync(Uri hubUri, CancellationToken cancellationToken = default)
    {
        await DisconnectAsync(cancellationToken).ConfigureAwait(false);
        var link = await OpenAsync(hubUri.AbsoluteUri, null, MaxMessageBytes, cancellationToken).ConfigureAwait(false);
        _link = link;
        _reading = ReadRepliesAsync(link);
    }

    // A persistent worker consumes the control channel itself instead of discarding replies.
    internal static async Task<WebSocketTransport> OpenAsync(string url, string? token, int limit, CancellationToken ct)
    {
        var link = new WebSocketTransport { MaxMessageBytes = limit };
        var options = new ConnectOptions { Ws = new WsOptions { Url = url } };
        if (token is not null) options.Ws.Headers["Authorization"] = "Bearer " + token;
        try
        {
            await link.ConnectAsync("", 0, options, ct).ConfigureAwait(false);
            return link;
        }
        catch
        {
            await link.DisposeAsync().ConfigureAwait(false);
            throw;
        }
    }

    // ClientWebSocket processes pings, pongs and a peer's close only during a read.
    // This output-only link has no consumer for the hub's application messages.
    private static async Task ReadRepliesAsync(WebSocketTransport link)
    {
        try
        {
            while (link.IsConnected())
            {
                await link.ReceiveMessageAsync(Timeout.InfiniteTimeSpan, CancellationToken.None).ConfigureAwait(false);
            }
        }
        catch (Exception ended) when (ended is TransportClosedException or InvalidOperationException or OperationCanceledException)
        {
            // A close, an overlong message or a local disconnect ends this link.
        }
    }

    public async Task DisconnectAsync(CancellationToken cancellationToken = default)
    {
        if (_link is not { } link) return;
        _link = null;
        await link.DisconnectAsync(cancellationToken).ConfigureAwait(false);
        await _reading.ConfigureAwait(false);
    }

    public Task SendTerminalAsync(byte[] data, CancellationToken cancellationToken = default) =>
        SendAsync(ControlChannel.ControlChannelCodec.EncodeTerminalData(Screen.Cp437.Decode(data)), cancellationToken);

    public Task SendControlAsync(IReadOnlyDictionary<string, object?> frame, CancellationToken cancellationToken = default) =>
        SendAsync(ControlChannel.ControlChannelCodec.EncodeControlFrame(frame), cancellationToken);

    private async Task SendAsync(string text, CancellationToken cancellationToken)
    {
        var link = _link ?? throw new InvalidOperationException("not connected");
        await link.SendAsync(System.Text.Encoding.UTF8.GetBytes(text), cancellationToken).ConfigureAwait(false);
    }

    public async ValueTask DisposeAsync() => await DisconnectAsync();
}
