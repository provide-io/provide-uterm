//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Security.Cryptography;
using System.Text;
using Provide.Uterm.Connectors;
using Provide.Uterm.Screen;
using Provide.Uterm.Hub;

namespace Provide.Uterm.Shell;

/// <summary>Config for <see cref="UshellConnector"/>. Port of Go shell.ConnectorConfig.</summary>
public sealed class UshellConnectorConfig
{
    public string InputMode { get; init; } = InputModes.Open;
    public string DisplayName { get; init; } = "";
    public ShellContext? Context { get; init; }
    public Dictionary<string, object?>? ExtraCtx { get; init; }
    public HttpClient? HttpClient { get; init; }
    public Func<byte[], int, int, string, (IReadOnlyList<string> Frames, double Fps)>? RenderImage { get; init; }
}

/// <summary>
/// A small command shell that needs no program. Port of the reference's
/// <c>UshellConnector</c>. What it says by itself, the welcome and the frames of an
/// animation, waits to be polled; what is typed is answered at once.
/// </summary>
public sealed class UshellConnector : IPolledConnector
{
    private readonly object _gate = new();
    private readonly string _sessionId;
    private readonly LineBuffer _buf = new();
    private readonly CommandDispatcher _dispatcher;
    private readonly List<Dictionary<string, object?>> _pending = [];

    /// <summary>
    /// What was handed out so far, for whoever comes late. Not what still waits: nobody has
    /// seen that, and everybody is going to.
    /// </summary>
    private readonly KeptScreen _shown = new();

    /// <summary>The most frames that wait to be polled before what moves waits for them.</summary>
    internal const int MaxPending = 256;

    private string _inputMode;
    private bool _connected;
    private bool _welcomed;
    private bool _flowPaused;
    private CancellationTokenSource? _animation;
    private TaskCompletionSource _due = new(TaskCreationOptions.RunContinuationsAsynchronously);

    public UshellConnector(string sessionId, UshellConnectorConfig? config = null)
    {
        config ??= new UshellConnectorConfig();
        _sessionId = sessionId;
        _inputMode = ValidMode(config.InputMode);
        DisplayName = string.IsNullOrEmpty(config.DisplayName) ? sessionId : config.DisplayName;
        var ctx = config.Context ?? new ShellContext
        {
            Values = config.ExtraCtx is null
                ? new Dictionary<string, object?>()
                : new Dictionary<string, object?>(config.ExtraCtx),
        };
        _dispatcher = new CommandDispatcher(ctx, config.HttpClient, config.RenderImage);
    }

    public string SessionId => _sessionId;
    public string DisplayName { get; }

    public Task OpenAsync(CancellationToken ct)
    {
        lock (_gate)
        {
            _connected = true;
            NoteWhatIsDue();
        }

        return Task.CompletedTask;
    }

    public Task EndAsync()
    {
        lock (_gate)
        {
            _connected = false;
            StopAnimation();
            NoteWhatIsDue();
        }

        return Task.CompletedTask;
    }

    public bool IsConnected()
    {
        lock (_gate) return _connected;
    }

    /// <inheritdoc/>
    public Task WaitForOutputAsync(CancellationToken ct)
    {
        lock (_gate) return _due.Task.WaitAsync(ct);
    }

    /// <summary>To be called with the lock held, after whatever may change what <see cref="Poll"/> would give.</summary>
    private void NoteWhatIsDue()
    {
        if (!_connected || (!_flowPaused && (!_welcomed || _pending.Count > 0))) _due.TrySetResult();
        else if (_due.Task.IsCompleted) _due = new(TaskCreationOptions.RunContinuationsAsynchronously);
    }

    /// <summary>The welcome reflects the latest input mode, including a change before the first poll.</summary>
    public IReadOnlyList<Dictionary<string, object?>> Poll()
    {
        lock (_gate)
        {
            if (!_connected || _flowPaused) return [];
            if (!_welcomed)
            {
                _welcomed = true;
                NoteWhatIsDue();
                return [ShellFrames.WorkerHello(_inputMode), .. HandOut([ShellFrames.Term(ShellOutput.Banner + ShellOutput.Prompt)])];
            }

            var frames = _pending.ToList();
            _pending.Clear();
            NoteWhatIsDue();
            return HandOut(frames);
        }
    }

    /// <summary>Give frames to whoever asked, and keep them for whoever comes late.</summary>
    private List<Dictionary<string, object?>> HandOut(List<Dictionary<string, object?>> frames)
    {
        lock (_gate)
        {
            foreach (var frame in frames) _shown.Add((string)frame["data"]!);
        }

        return frames;
    }

    /// <summary>
    /// Take what was typed and do the lines it completes, one after the other. A line may
    /// ask the web, which takes its time: <paramref name="ct"/> ends the wait.
    /// </summary>
    public async Task<IReadOnlyList<Dictionary<string, object?>>> AnswerInputAsync(string data, CancellationToken ct)
    {
        string echo;
        IReadOnlyList<string> completed;
        lock (_gate)
        {
            _buf.Feed(data);
            echo = _buf.TakeEcho();
            completed = _buf.TakeCompleted();
        }

        var frames = new List<Dictionary<string, object?>>();
        if (echo.Length > 0) frames.Add(ShellFrames.Term(echo));
        foreach (var line in completed)
        {
            if (line == LineBuffer.CtrlC)
            {
                lock (_gate) StopAnimation();
            }

            var result = await _dispatcher.DispatchAsync(line, ct).ConfigureAwait(false);
            if (result.Animated is null) frames.AddRange(result.Text.Select(ShellFrames.Term));
            else if (!StartAnimation(result.Animated)) break;
        }

        return HandOut(frames);
    }

    public IReadOnlyList<Dictionary<string, object?>> HandleControl(string action)
    {
        if (action == "snapshot_request") return [GetSnapshot()];
        if (action is "flow_pause" or "flow_resume")
        {
            lock (_gate)
            {
                _flowPaused = action == "flow_pause";
                NoteWhatIsDue();
            }
        }

        return [];
    }

    public Dictionary<string, object?> GetSnapshot()
    {
        string screen;
        int typed;
        lock (_gate)
        {
            screen = _shown.Text;
            typed = _buf.Length;
        }

        return new Dictionary<string, object?>
        {
            ["type"] = "snapshot",
            ["screen"] = screen,
            // Of an empty screen a viewer takes it as it is, and the welcome comes next.
            ["cursor"] = screen.Length == 0
                ? new Dictionary<string, object?> { ["x"] = 0, ["y"] = 0 }
                : new Dictionary<string, object?> { ["x"] = ShellOutput.Prompt.Length + typed, ["y"] = 1 },
            ["cols"] = 80,
            ["rows"] = 24,
            ["screen_hash"] = ScreenHash(screen),
            ["cursor_at_end"] = true,
            ["has_trailing_space"] = false,
            ["prompt_detected"] = new Dictionary<string, object?> { ["prompt_id"] = "ushell_prompt" },
            ["ts"] = ShellFrames.NowTs(),
        };
    }

    public string GetAnalysis()
    {
        lock (_gate)
        {
            return string.Join(
                '\n',
                $"[ushell analysis — session: {_sessionId}]",
                $"connected: {_connected}",
                $"current_line: {PyText.PyRepr(_buf.CurrentLine())}");
        }
    }

    public IReadOnlyList<Dictionary<string, object?>> ClearScreen()
    {
        lock (_gate)
        {
            _buf.Clear();
            return HandOut([ShellFrames.Term(ShellOutput.ClearScreen + ShellOutput.Prompt)]);
        }
    }

    public IReadOnlyList<Dictionary<string, object?>> SetMode(string mode)
    {
        lock (_gate)
        {
            _inputMode = ValidMode(mode);
            return [ShellFrames.WorkerHello(_inputMode)];
        }
    }

    private static string ValidMode(string mode) => mode is InputModes.Open or InputModes.Hijack
        ? mode : throw new ArgumentException($"invalid mode: {mode}");

    /// <summary>Begin to show what moves, in place of what did. False when the session is over: nobody would end it.</summary>
    private bool StartAnimation(AnimatedResult result)
    {
        lock (_gate)
        {
            if (!_connected) return false;
            StopAnimation();
            var mine = _animation = new CancellationTokenSource();
            _ = Task.Run(() => StreamAnimationAsync(result, mine), CancellationToken.None);
            return true;
        }
    }

    /// <summary>
    /// End the animation, if there is one, with what it drew and nobody has seen yet. Whoever
    /// ends it has the prompt or the next frames to show. To be called with the lock held.
    /// </summary>
    private void StopAnimation()
    {
        // Not at once: what waits for this may go on in this very call, and the lock is held.
        _ = _animation?.CancelAsync();
        _animation = null;
        _pending.Clear();
        NoteWhatIsDue();
    }

    private async Task StreamAnimationAsync(AnimatedResult result, CancellationTokenSource mine)
    {
        var delay = result.Fps > 0 ? TimeSpan.FromSeconds(1.0 / result.Fps) : TimeSpan.FromMilliseconds(100);
        try
        {
            do
            {
                foreach (var frame in result.Frames)
                {
                    do await Task.Delay(delay, mine.Token).ConfigureAwait(false);
                    while (!TryAdd(frame, mine));
                }
            }
            while (result.Loop);

            while (!TryAdd(ShellOutput.Prompt, mine)) await Task.Delay(delay, mine.Token).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            // It was stopped.
        }
    }

    /// <summary>
    /// Leave a frame for the next poll. False when nobody can follow: then the animation
    /// stands still, and is no film of the past afterwards.
    /// </summary>
    private bool TryAdd(string text, CancellationTokenSource mine)
    {
        lock (_gate)
        {
            mine.Token.ThrowIfCancellationRequested();
            if (!ReferenceEquals(_animation, mine)) throw new OperationCanceledException();
            if (_flowPaused || _pending.Count >= MaxPending) return false;
            _pending.Add(ShellFrames.Term(text));
            NoteWhatIsDue();
            return true;
        }
    }

    private static string ScreenHash(string screen)
    {
        var hash = SHA256.HashData(Encoding.UTF8.GetBytes(screen));
        // Deterministic short decimal-like hint (not FNV but stable across process)
        var n = BitConverter.ToUInt64(hash, 0);
        var s = n.ToString(System.Globalization.CultureInfo.InvariantCulture);
        return s.Length > 16 ? s[..16] : s;
    }
}
