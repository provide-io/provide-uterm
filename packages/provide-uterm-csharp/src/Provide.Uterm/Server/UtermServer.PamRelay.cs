//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections.Concurrent;
using System.Net.Http.Headers;
using System.Text;
using System.Text.Json;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.TunnelClient;

namespace Provide.Uterm.Server;

public sealed partial class UtermServer
{
    private readonly ConcurrentDictionary<string, PamBridge> _pamBridges = new(StringComparer.Ordinal);

    private async Task StopPamRelayAsync(string id)
    {
        if (_pamBridges.TryRemove(id, out var bridge)) await bridge.StopAsync().ConfigureAwait(false);
    }

    // A relay outage never vetoes a local login. Only forward the notification's public fields.
    private async Task RelayAsync(PamEvent login, SessionDefinition? session = null)
    {
        var pam = _deps.Config.Pam;
        if (string.IsNullOrWhiteSpace(pam.RelayUrl) || string.IsNullOrWhiteSpace(pam.RelayToken)) return;
        var proxy = _deps.Config.Security.EgressProxyUrl;
        var timeout = TimeSpan.FromSeconds(5);
        var stopping = _sweeping.Token;
        using var http = new HttpClient(PinnedHttp.CreateHandler(timeout, proxy));
        async Task<byte[]?> PostAsync(string path, object content)
        {
            try
            {
                SecureUrl.Require(pam.RelayUrl, "pam.relay_url");
                using var request = new HttpRequestMessage(HttpMethod.Post, pam.RelayUrl.TrimEnd('/') + path)
                {
                    Content = new ByteArrayContent(JsonSerializer.SerializeToUtf8Bytes(content)),
                };
                request.Headers.Authorization = new AuthenticationHeaderValue("Bearer", pam.RelayToken);
                request.Content.Headers.ContentType = new MediaTypeHeaderValue("application/json");
                var result = await PinnedHttp.SendCheckedAsync(http, request, proxy, timeout, stopping).ConfigureAwait(false);
                if (result.Status is >= 200 and < 300) return result.Body;
            }
            catch (Exception) { /* No URL, token or login data in diagnostics. */ }
            _deps.Hub.Log("warning", "pam_relay_forward_failed");
            return null;
        }

        var fields = new Dictionary<string, object?>
        {
            ["event"] = login.Event, ["username"] = login.Username, ["tty"] = login.Tty, ["pid"] = login.Pid,
        };
        if (login.Event == "open") fields["mode"] = login.Mode;
        await PostAsync("/api/pam-events", fields).ConfigureAwait(false);
        if (session is null) return;
        var id = session.SessionId;
        var display = $"{login.Username} ({(login.Tty.Length == 0 ? "pam" : login.Tty)})";
        var body = await PostAsync("/api/tunnels", new { session_id = id, display_name = display, tunnel_type = "terminal" }).ConfigureAwait(false);
        if (body is null) return;

        PamBridge? bridge = null;
        try
        {
            using var doc = JsonDocument.Parse(body);
            var data = doc.RootElement;
            var endpoint = data.GetProperty("ws_endpoint").GetString();
            var token = data.GetProperty("worker_token").GetString();
            if (!Uri.TryCreate(endpoint, UriKind.Absolute, out var uri) || uri.Scheme is not ("ws" or "wss")
                || uri.UserInfo.Length > 0 || string.IsNullOrWhiteSpace(token)) throw new InvalidOperationException();
            SecureUrl.Require(new UriBuilder(uri) { Scheme = uri.Scheme == "ws" ? "http" : "https" }.Uri.AbsoluteUri, "ws_endpoint");
            using var limit = CancellationTokenSource.CreateLinkedTokenSource(stopping);
            limit.CancelAfter(timeout);
            var route = await EgressGuard.AssertWebhookTargetAllowedAsync(endpoint, proxy).WaitAsync(limit.Token).ConfigureAwait(false);
            using var handler = new TunnelRoute(route, PinnedHttp.CreateHandler(timeout, proxy));
            using var invoker = new HttpMessageInvoker(handler, disposeHandler: false);
            // Claim the relay before it can register a browser or send the first screen.
            // A deletion either already claimed the ID or will wait for this bridge to leave.
            lock (_retiringLock)
            {
                if (stopping.IsCancellationRequested || _retiringIds.ContainsKey(id) || _pamBridges.ContainsKey(id)
                    || !_deps.Registry.TryGetDefinition(id, out var current) || !ReferenceEquals(current, session)) return;
                bridge = new PamBridge(id, _deps.Hub, new TunnelClient.Client(endpoint, token), session.ConnectorType != "pty_capture", stopping);
                _pamBridges[id] = bridge;
            }

            await bridge.StartAsync(invoker, limit.Token).ConfigureAwait(false);
            bridge = null;
        }
        catch (Exception) { _deps.Hub.Log("warning", "pam_tunnel_start_failed"); }
        finally
        {
            if (bridge is not null)
            {
                await bridge.StopAsync().ConfigureAwait(false);
                _pamBridges.TryRemove(new(id, bridge));
            }
        }
    }

    private sealed class TunnelRoute(EgressRoute route, HttpMessageHandler handler) : DelegatingHandler(handler)
    {
        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
        {
            PinnedHttp.Pin(request, route);
            return base.SendAsync(request, cancellationToken);
        }
    }

    internal sealed class RelayInput(bool writable)
    {
        private readonly System.Text.Decoder _decoder = Encoding.UTF8.GetDecoder();

        internal string Read(TunnelFrame frame)
        {
            if (!writable || frame.IsEof || frame.Channel != TunnelProtocol.ChannelData) return "";
            var chars = new char[_decoder.GetCharCount(frame.Payload, false)];
            _decoder.GetChars(frame.Payload, chars, false);
            return new string(chars);
        }
    }

    // One policy-aware browser per relay. The outbox keeps slow relays off the worker's send path.
    internal sealed class PamBridge(string id, TermHub hub, TunnelClient.Client tunnel, bool writable, CancellationToken stopping)
        : IAbortableBrowserWs, IPolicySubject
    {
        private readonly CancellationTokenSource _ended = CancellationTokenSource.CreateLinkedTokenSource(stopping);
        private readonly ControlFrameDecoder _decoder = new(new DecoderOptions { MaxControlPayloadBytes = hub.MaxWsMessageBytes });
        private BrowserOutbox? _outbox;
        private bool _registered;
        private bool _hasOutput;
        private volatile bool _behind;
        private Task? _reader;
        private readonly Lock _stopGate = new();
        private Task? _stop;
        private readonly TaskCompletionSource _started = new(TaskCreationOptions.RunContinuationsAsynchronously);

        public string SubjectId => "pam-relay:" + id;
        public string? TenantId => null;
        public IReadOnlyList<string> Roles => ["admin"];
        public bool OnlyWatches => false;
        public bool IsActive => !_ended.IsCancellationRequested;
        public void Abort() => _ended.Cancel();

        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default) =>
            _outbox!.SendAsync(payload, cancellationToken);

        internal async Task StartAsync(HttpMessageInvoker invoker, CancellationToken ct)
        {
            try
            {
                using var limit = CancellationTokenSource.CreateLinkedTokenSource(ct, _ended.Token);
                await OpenAsync(invoker, limit.Token).ConfigureAwait(false);
            }
            finally { _started.TrySetResult(); }
        }

        private async Task OpenAsync(HttpMessageInvoker invoker, CancellationToken ct)
        {
            await tunnel.ConnectPinnedAsync(invoker, ct).ConfigureAwait(false);
            await tunnel.SendFrameAsync(TunnelControl.OpenTerminalFrame(80, 24), ct).ConfigureAwait(false);
            _outbox = new BrowserOutbox(new SessionPace(), new OutboxOptions
            {
                Deliver = DeliverAsync,
                Close = (_, _) => { Abort(); return Task.CompletedTask; },
                LastScreen = () => Task.FromResult<string?>(null),
                AskForScreen = AskAsync,
                IdleLimit = hub.WsIdleTimeout,
                Log = _ => hub.Log("warning", "pam_tunnel_slow"),
            });
            var state = hub.Conn.RegisterBrowser(id, this, "admin", deferBroadcast: true);
            _registered = true;
            var initial = await hub.ShownToAsync((Dictionary<string, object?>?)state["initial_snapshot"],
                hub.PreparePolicyContext(id, this, "output"), ct).ConfigureAwait(false);
            if (initial is not null) await SendTextAsync(ControlChannelCodec.EncodeControlFrame(initial), ct).ConfigureAwait(false);
            if (state["worker_online"] is true) await AskAsync().WaitAsync(ct).ConfigureAwait(false);
            await hub.Conn.ActivateBrowserBroadcastsAsync(id, this, ct).ConfigureAwait(false);
            _reader = ReadAsync();
        }

        private Task AskAsync()
        {
            _behind = true;
            return hub.Screens.RequestAsync(id, this, _ended.Token);
        }

        private async Task DeliverAsync(string message)
        {
            foreach (var chunk in _decoder.Feed(message))
            {
                string output;
                if (chunk is DataChunk raw)
                {
                    _hasOutput = true;
                    output = raw.Data;
                }
                else if (chunk is ControlChunk frame && frame.Control.GetValueOrDefault("type") is "snapshot"
                    && (!_hasOutput || _behind))
                {
                    _behind = false;
                    output = "\x1b[H\x1b[2J" + (frame.Control.GetValueOrDefault("screen") as string ?? "").Replace("\n", "\r\n", StringComparison.Ordinal);
                }
                else continue;
                if (output.Length > 0) await tunnel.SendDataAsync(Encoding.UTF8.GetBytes(output), _ended.Token).ConfigureAwait(false);
            }
        }

        private async Task ReadAsync()
        {
            var input = new RelayInput(writable);
            try
            {
                while (IsActive)
                {
                    var frame = await tunnel.RecvAsync(_ended.Token).ConfigureAwait(false);
                    if (frame.IsEof) break;
                    var typed = input.Read(frame);
                    if (typed.Length == 0) continue;
                    await hub.SendWorkerAsync(id, new()
                    {
                        ["type"] = "input", ["data"] = typed, ["ts"] = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() / 1000.0,
                    }, _ended.Token).ConfigureAwait(false);
                }
            }
            catch (Exception) { if (IsActive) hub.Log("warning", "pam_tunnel_ended"); }
            finally { await LeaveAsync().ConfigureAwait(false); }
        }

        private async Task LeaveAsync()
        {
            Abort();
            if (_outbox is not null) await _outbox.StopAsync().ConfigureAwait(false);
            if (_registered)
            {
                hub.Conn.CleanupBrowser(id, this);
                hub.Router.PruneIfIdle(id);
            }
            await tunnel.DisposeAsync().ConfigureAwait(false);
        }

        internal Task StopAsync()
        {
            lock (_stopGate) return _stop ??= StopCoreAsync();
        }

        private async Task StopCoreAsync()
        {
            Abort();
            await _started.Task.ConfigureAwait(false);
            await (_reader ?? LeaveAsync()).ConfigureAwait(false);
            _ended.Dispose();
        }
    }
}
