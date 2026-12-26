//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Security.Cryptography;
using System.Text;
using Provide.Uterm.Hub;
using Provide.Uterm.Screen;
using Provide.Uterm.Session;
using Provide.Uterm.Shell;
using Provide.Uterm.TermSession;

namespace Provide.Uterm.Connectors;

/// <summary>
/// The connector <c>shell</c>, which every session is unless it says otherwise: a small
/// conversation in memory that starts no program and reaches nothing. The commands of
/// <c>ushell</c> are not among its own. Port of the reference's <c>ShellSessionConnector</c>.
/// </summary>
public sealed class ReferenceShellConnector : IHostedConnector, IConnector
{
    private const int Cols = 80;
    private const int Rows = 25;
    private const int TranscriptLimit = 10;
    private const int LongestNickname = 24;

    private readonly object _gate = new();
    private readonly string _sessionId;
    private readonly string _displayName;
    private readonly Queue<(string Speaker, string Text)> _transcript = [];
    private readonly List<Dictionary<string, object?>> _said = [];
    private bool _connected;
    private string _inputMode;
    private bool _paused;
    private int _turns;
    private string _nickname = "";
    private string? _lastCommand;
    private string _banner = "";

    public ReferenceShellConnector(string sessionId, string displayName, IReadOnlyDictionary<string, object?> config)
    {
        ConnectorConfig.RefuseUnknown(config, ["input_mode"], "unknown shell connector_config keys: ");
        _sessionId = sessionId;
        _displayName = displayName;
        _inputMode = ConnectorConfig.Text(config, "input_mode", "open");
        Reset();
    }

    /// <inheritdoc/>
    public Func<Dictionary<string, object?>, Task<bool>>? Show { get; set; }

    public string InputMode
    {
        get { lock (_gate) return _inputMode; }
    }

    private string ModeLabel => _inputMode == "open" ? "Shared input" : "Exclusive hijack";

    private void Reset()
    {
        _paused = false;
        _turns = 0;
        _nickname = "user";
        _lastCommand = null;
        _banner = "Ready. Type /help for commands.";
        _transcript.Clear();
        Append("system", "Session online.");
        Append("session", "Use /help, /mode open, /mode hijack, /clear, /status, /reset.");
    }

    private void Append(string speaker, string text)
    {
        _transcript.Enqueue((speaker, text));
        if (_transcript.Count > TranscriptLimit) _transcript.Dequeue();
    }

    public IReadOnlyList<Dictionary<string, object?>> Open()
    {
        lock (_gate) _connected = true;
        return [];
    }

    Task<IReadOnlyList<Dictionary<string, object?>>> IHostedConnector.OpenAsync(CancellationToken ct) => Task.FromResult(Open());

    Task IHostedConnector.EndAsync()
    {
        Stop();
        return Task.CompletedTask;
    }

    public void Stop()
    {
        lock (_gate) _connected = false;
    }

    public bool IsConnected()
    {
        lock (_gate) return _connected;
    }

    public Task<IReadOnlyList<Dictionary<string, object?>>> AnswerInputAsync(string data, CancellationToken ct)
    {
        lock (_gate) return Task.FromResult(Answer(data));
    }

    private IReadOnlyList<Dictionary<string, object?>> Answer(string data)
    {
        var text = PyText.PyStrip(data.Replace('\r', '\n').Replace('\t', ' '));
        if (text.Length == 0) return Said("Empty input ignored.");
        _turns++;
        if (text[0] != '/')
        {
            Append("user", $"{_nickname}: {text}");
            return Said("Input accepted.", "session", $"session: received \"{text}\"");
        }

        var parts = text.Split(' ', 2);
        var arg = PyText.PyStrip(parts.ElementAtOrDefault(1) ?? "");
        _lastCommand = parts[0];
        switch (parts[0])
        {
            case "/help":
                return Said(
                    "Command help printed below.",
                    "system",
                    "Commands: /help /clear /mode open|hijack /status /nick <name> /say <text> /shell /reset");
            case "/clear":
                return Cleared();
            case "/status":
                return Said("Session status printed below.", "system", $"mode={_inputMode} paused={_paused} turns={_turns}");
            case "/shell":
                return Said("Shell response appended.", "session", "This hosted server is the reference implementation.");
            case "/reset":
                Reset();
                _banner = "Session reset.";
                return [ShellFrames.WorkerHello(_inputMode), Snapshot()];
            case "/mode" when arg.ToLowerInvariant() is "open" or "hijack":
                return Changed(arg.ToLowerInvariant());
            case "/mode":
                return Said("Usage: /mode open|hijack", "system", "usage: /mode open|hijack");
            case "/nick" when arg.Length > 0:
                _nickname = CodePoints.First(arg, LongestNickname);
                return Said($"Nickname set to {_nickname}.", "system", $"nickname: {_nickname}");
            case "/nick":
                return Said("Usage: /nick <name>", "system", "usage: /nick <name>");
            case "/say" when arg.Length > 0:
                return Said("Message appended.", "user", $"{_nickname}: {arg}");
            case "/say":
                return Said("Usage: /say <text>", "system", "usage: /say <text>");
            default:
                return Said($"Unknown command: {parts[0]}", "system", $"unknown command: {parts[0]}");
        }
    }

    private IReadOnlyList<Dictionary<string, object?>> Said(string banner, string? speaker = null, string text = "")
    {
        _banner = banner;
        if (speaker is not null) Append(speaker, text);
        return [Snapshot()];
    }

    private IReadOnlyList<Dictionary<string, object?>> Cleared()
    {
        _transcript.Clear();
        return Said("Transcript cleared.");
    }

    private IReadOnlyList<Dictionary<string, object?>> Changed(string mode)
    {
        _inputMode = mode;
        if (mode == "open") _paused = false;
        return [ShellFrames.WorkerHello(mode), .. Said($"Input mode set to {ModeLabel}.", "system", $"mode: {ModeLabel}")];
    }

    public IReadOnlyList<Dictionary<string, object?>> HandleControl(string action)
    {
        lock (_gate)
        {
            switch (action)
            {
                case "pause":
                    _paused = true;
                    return Said("Exclusive control active. Input is still accepted.", "system", "control: hijack acquired");
                case "resume":
                    _paused = false;
                    return Said("Exclusive control released.", "system", "control: released");
                case "step":
                    _turns++;
                    return Said("Single-step acknowledged.", "system", $"control: single step #{_turns}");
                default:
                    return Said($"Ignored unknown control action: {action}", "system", $"control: ignored {action}");
            }
        }
    }

    public IReadOnlyList<Dictionary<string, object?>> SetMode(string mode)
    {
        if (mode is not ("open" or "hijack")) throw new ArgumentException($"invalid mode: {mode}");
        lock (_gate) return Changed(mode);
    }

    public IReadOnlyList<Dictionary<string, object?>> ClearScreen()
    {
        lock (_gate) return Cleared();
    }

    public Dictionary<string, object?> GetSnapshot()
    {
        lock (_gate) return Snapshot();
    }

    private Dictionary<string, object?> Snapshot()
    {
        List<string> lines =
        [
            $"\x1b[1;36m[{_displayName} ({_sessionId})]\x1b[0m",
            new('-', 60),
            $"\x1b[32mMode:\x1b[0m {ModeLabel}",
            $"\x1b[32mControl:\x1b[0m {(_paused ? "Paused for hijack" : "Live")}",
            "\x1b[32mHelp:\x1b[0m /help /mode open|hijack /clear /nick /say /status /shell /reset",
            $"\x1b[33m{_banner}\x1b[0m",
            "",
            "\x1b[1mTranscript\x1b[0m",
            .. _transcript.Select(entry => $"{entry.Speaker,7}: {entry.Text}"),
            "",
            $"{_nickname}> ",
        ];
        var screen = string.Join('\n', lines.TakeLast(Rows));
        var shown = PyText.PySplitLines(screen);
        return new Dictionary<string, object?>
        {
            ["type"] = "snapshot",
            ["screen"] = screen,
            ["cursor"] = new Dictionary<string, object?>
            {
                ["x"] = Math.Min(shown[^1].EnumerateRunes().Count(), Cols - 1),
                ["y"] = Math.Min(shown.Count - 1, Rows - 1),
            },
            ["cols"] = Cols,
            ["rows"] = Rows,
            ["screen_hash"] = Convert.ToHexStringLower(SHA256.HashData(Encoding.UTF8.GetBytes(screen)))[..16],
            ["cursor_at_end"] = true,
            ["has_trailing_space"] = false,
            ["prompt_detected"] = new Dictionary<string, object?> { ["prompt_id"] = "shell_prompt" },
            ["ts"] = ShellFrames.NowTs(),
        };
    }

    public string GetAnalysis()
    {
        lock (_gate)
        {
            return string.Join(
                '\n',
                $"[interactive shell analysis — worker: {_sessionId}]",
                $"input_mode: {_inputMode}",
                $"paused: {_paused}",
                $"turn_counter: {_turns}",
                $"transcript_entries: {_transcript.Count}",
                $"last_command: {_lastCommand ?? "(none)"}",
                "prompt_visible: True");
        }
    }

    // As an IConnector it keeps its answers until they are asked for.

    Task IConnector.StartAsync(CancellationToken cancellationToken)
    {
        Keep(Open());
        return Task.CompletedTask;
    }

    Task IConnector.StopAsync(CancellationToken cancellationToken)
    {
        Stop();
        return Task.CompletedTask;
    }

    async Task IConnector.HandleInputAsync(string data, CancellationToken cancellationToken) =>
        Keep(await AnswerInputAsync(data, cancellationToken).ConfigureAwait(false));

    void IConnector.HandleControl(string action) => Keep(HandleControl(action));

    void IConnector.SetMode(string mode) => Keep(SetMode(mode));

    void IConnector.Clear() => Keep(ClearScreen());

    Session.Snapshot IConnector.Snapshot() => new() { Screen = GetSnapshot()["screen"]!.ToString()!, Cols = Cols, Rows = Rows };

    string IConnector.Analysis() => GetAnalysis();

    IReadOnlyList<Dictionary<string, object?>> IConnector.Events()
    {
        lock (_gate)
        {
            var said = _said.ToList();
            _said.Clear();
            return said;
        }
    }

    TransportSession? IConnector.Session() => null;

    private void Keep(IReadOnlyList<Dictionary<string, object?>> frames)
    {
        lock (_gate) _said.AddRange(frames);
    }
}
