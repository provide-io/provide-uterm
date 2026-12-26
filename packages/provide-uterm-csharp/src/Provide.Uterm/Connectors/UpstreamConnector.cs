//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Security.Cryptography;
using System.Text;
using Provide.Uterm.Hub;
using Provide.Uterm.Screen;
using Provide.Uterm.Server;
using Provide.Uterm.Shell;
using FrameList = System.Collections.Generic.IReadOnlyList<System.Collections.Generic.Dictionary<string, object?>>;

namespace Provide.Uterm.Connectors;

/// <summary>
/// A session with another server: what that says is shown under a few lines of the session's
/// own, and what is typed goes to it. The types <c>telnet</c>, <c>ssh</c> and <c>websocket</c>
/// are this one, each with its own <see cref="IUpstreamWire"/> and its own words. A wire is
/// made with whether addresses that are not public are off limits.
/// </summary>
internal abstract class UpstreamConnector : IPolledConnector
{
    /// <summary>The keys that every one of them takes.</summary>
    private protected static readonly string[] CommonKeys = ["input_mode", "hub_overlay", "block_private_connector_targets"];

    /// <summary>How long a session whose write failed is still read for what the other side said last.</summary>
    internal static readonly TimeSpan LastOutput = TimeSpan.FromSeconds(2);

    private const int Cols = 80;
    private const int Rows = 25;
    private const int BufferedChars = 32_000;

    // A half character that is typed becomes a question mark, as everywhere else.
    private protected static readonly Encoding Utf8 =
        Encoding.GetEncoding("utf-8", new EncoderReplacementFallback("?"), DecoderFallback.ReplacementFallback);

    private readonly object _gate = new();
    private readonly CancellationTokenSource _over = new();
    private readonly string _type;
    private readonly string _sessionId;
    private readonly string _displayName;
    private readonly bool _isOverlaid;
    private readonly bool _blocksPrivate;
    private readonly IUpstreamWire _wire;
    private readonly Action<string> _log;
    private Task<UpstreamData?>? _reading;
    private string _inputMode;
    private string _screen = "";
    private string _banner = "";
    private bool _isConnected;
    private bool _isPaused;
    private long _received;

    private protected UpstreamConnector(
        string type, string sessionId, string displayName, IReadOnlyDictionary<string, object?> config,
        Func<bool, IUpstreamWire> wire, Action<string> log)
    {
        _type = type;
        _sessionId = sessionId;
        _displayName = displayName;
        _inputMode = ConnectorConfig.Text(config, "input_mode", "open");
        _isOverlaid = !config.ContainsKey("hub_overlay") || ConnectorConfig.IsSet(config, "hub_overlay");
        _blocksPrivate = ConnectorConfig.IsSet(config, "block_private_connector_targets");
        _wire = wire(_blocksPrivate);
        _log = log;
    }

    /// <summary>The address of the other side, as it may be shown.</summary>
    private protected abstract string Upstream { get; }

    /// <summary>What an output is called that came of it.</summary>
    private protected abstract string Label { get; }

    private protected abstract string PromptId { get; }

    /// <summary>The lines of the analysis that say where it leads.</summary>
    private protected abstract IEnumerable<string> Whereabouts { get; }

    private string ModeLabel => _inputMode == "open" ? "Shared input" : "Exclusive hijack";

    /// <summary>What was typed, as the other side reads it.</summary>
    private protected abstract byte[] Encode(string typed);

    /// <summary>What there is to show when the other side has ended.</summary>
    private protected virtual string? Farewell => null;

    private protected void Announce(string banner) => _banner = banner;

    public async Task OpenAsync(CancellationToken ct)
    {
        await _wire.ConnectAsync(ct).ConfigureAwait(false);
        if (_wire.Peer is { } peer)
        {
            // It was dialled by an address that had been judged; this is the one that was reached.
            try
            {
                EgressGuard.AssertPeerAllowed(peer, _blocksPrivate);
            }
            catch (EgressBlockedException)
            {
                await _wire.DisconnectAsync().ConfigureAwait(false);
                _log($"{_type}_connector_peer_blocked session_id={_sessionId} upstream={Upstream} peer_ip={peer}");
                throw;
            }
        }

        lock (_gate)
        {
            _isConnected = true;
            _banner = $"Connected to {Upstream}";
        }
    }

    public async Task EndAsync()
    {
        Disconnected();
        await _wire.DisconnectAsync().ConfigureAwait(false);
    }

    public bool IsConnected()
    {
        lock (_gate) return _isConnected;
    }

    private void Disconnected()
    {
        lock (_gate) _isConnected = false;
        _over.Cancel();
    }

    public async Task WaitForOutputAsync(CancellationToken ct)
    {
        Task reading;
        lock (_gate)
        {
            if (!_isConnected) return;
            reading = _reading ??= _wire.ReceiveAsync(_over.Token);
        }

        // How it went is asked when it is taken.
        await Task.WhenAny(reading).WaitAsync(ct).ConfigureAwait(false);
    }

    public FrameList Poll()
    {
        Task<UpstreamData?> read;
        lock (_gate)
        {
            if (!_isConnected || _reading is not { IsCompleted: true } ready) return [];
            read = ready;
            _reading = null;
            if (read.IsCompletedSuccessfully && read.Result is { } data) return Received(data);
        }

        if (read.IsFaulted) _log($"{_type}_connector receive failed: {read.Exception!.InnerException!.Message}");
        Disconnected();
        lock (_gate) return Farewell is { } farewell ? Said(farewell) : Received(null);
    }

    /// <summary>Text and its size on the wire. A null read ends the stream and flushes any pending bytes.</summary>
    private protected virtual (string? Text, int Size) Decode(UpstreamData? data) =>
        data is null ? (null, 0) : (data.IsText ? Utf8.GetString(data.Bytes) : Cp437.Decode(data.Bytes), data.Bytes.Length);

    private FrameList Received(UpstreamData? data)
    {
        var (text, size) = Decode(data);
        _received += size;
        if (text is null) return [];
        _screen = CodePoints.Last(_screen + text, BufferedChars);
        var said = Said($"Received {_received} bytes from {Label} upstream.");
        return [new() { ["type"] = "term", ["data"] = text, ["ts"] = ShellFrames.NowTs() }, .. said];
    }

    /// <summary>
    /// Type it. The other side may say so much meanwhile that it reads nothing until somebody
    /// reads that; and one that is found gone is still read to its end.
    /// </summary>
    public async Task<FrameList> AnswerInputAsync(string data, CancellationToken ct)
    {
        if (!IsConnected()) return [GetSnapshot()];
        List<Dictionary<string, object?>> said = [];
        try
        {
            var sending = _wire.SendAsync(Encode(data), ct);
            while (!sending.IsCompleted && IsConnected())
            {
                await Task.WhenAny(sending, WaitForOutputAsync(ct)).ConfigureAwait(false);
                ct.ThrowIfCancellationRequested();
                said.AddRange(Poll());
            }

            // The other side may have ended meanwhile, and what is sent to nobody may never end.
            await sending.WaitAsync(LastOutput, ct).ConfigureAwait(false);
        }
        catch (Exception failed) when (!ct.IsCancellationRequested)
        {
            _log($"{_type}_connector send failed: {failed.Message}");
            said.AddRange(await LastWordsAsync(ct).ConfigureAwait(false));
            Disconnected();
            return [.. said, GetSnapshot()];
        }

        lock (_gate) return [.. said, .. Said($"Sent {CodePoints.Count(data)} characters upstream.")];
    }

    /// <summary>What it had still said. One that stays silent without ending is given up.</summary>
    private async Task<FrameList> LastWordsAsync(CancellationToken ct)
    {
        List<Dictionary<string, object?>> said = [];
        using var limit = CancellationTokenSource.CreateLinkedTokenSource(ct);
        limit.CancelAfter(LastOutput);
        try
        {
            while (IsConnected())
            {
                await WaitForOutputAsync(limit.Token).ConfigureAwait(false);
                said.AddRange(Poll());
            }
        }
        catch (OperationCanceledException) when (!ct.IsCancellationRequested)
        {
            // That was long enough.
        }

        return said;
    }

    private FrameList Said(string banner)
    {
        _banner = banner;
        return [Snapshot()];
    }

    public FrameList HandleControl(string action)
    {
        lock (_gate)
        {
            _isPaused = action switch { "pause" => true, "resume" => false, _ => _isPaused };
            return Said(action switch
            {
                "pause" => "Exclusive control active.",
                "resume" => "Exclusive control released.",
                "step" => "Step requested. Awaiting upstream output.",
                _ => $"Ignored control action: {action}",
            });
        }
    }

    public FrameList SetMode(string mode)
    {
        if (mode is not (InputModes.Open or InputModes.Hijack)) throw new ArgumentException($"invalid mode: {mode}");
        lock (_gate)
        {
            _inputMode = mode;
            if (mode == InputModes.Open) _isPaused = false;
            return [ShellFrames.WorkerHello(mode), .. Said($"Input mode set to {ModeLabel}.")];
        }
    }

    public FrameList ClearScreen()
    {
        lock (_gate)
        {
            _screen = "";
            return Said("Screen buffer cleared.");
        }
    }

    public Dictionary<string, object?> GetSnapshot()
    {
        lock (_gate) return Snapshot();
    }

    private string Overlaid()
    {
        if (!_isOverlaid) return _screen;
        List<string> lines =
        [
            $"\x1b[1;35m[{_displayName} ({_sessionId})]\x1b[0m",
            new('-', 60),
            $"\x1b[32mUpstream:\x1b[0m {Upstream}",
            $"\x1b[32mMode:\x1b[0m {ModeLabel}",
            $"\x1b[32mControl:\x1b[0m {(_isPaused ? "Paused for hijack" : "Live")}",
            $"\x1b[33m{_banner}\x1b[0m",
            "",
            .. PyText.PySplitLines(_screen),
        ];
        return string.Join('\n', lines.TakeLast(Rows));
    }

    private Dictionary<string, object?> Snapshot()
    {
        var screen = Overlaid();
        var lines = PyText.PySplitLines(screen);
        return new Dictionary<string, object?>
        {
            ["type"] = "snapshot",
            ["screen"] = screen,
            ["cursor"] = new Dictionary<string, object?>
            {
                ["x"] = Math.Min(lines.Count == 0 ? 0 : CodePoints.Count(lines[^1]), Cols - 1),
                ["y"] = Math.Clamp(lines.Count - 1, 0, Rows - 1),
            },
            ["cols"] = Cols,
            ["rows"] = Rows,
            ["screen_hash"] = Convert.ToHexStringLower(SHA256.HashData(Utf8.GetBytes(screen)))[..16],
            ["cursor_at_end"] = true,
            ["has_trailing_space"] = false,
            ["prompt_detected"] = new Dictionary<string, object?> { ["prompt_id"] = PromptId },
            ["ts"] = ShellFrames.NowTs(),
        };
    }

    public string GetAnalysis()
    {
        lock (_gate)
        {
            return string.Join('\n',
            [
                $"[{_type} session analysis — worker: {_sessionId}]",
                .. Whereabouts,
                $"input_mode: {_inputMode}",
                $"paused: {_isPaused}",
                $"bytes_received: {_received}",
                $"connected: {_isConnected}",
            ]);
        }
    }
}
