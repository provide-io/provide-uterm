//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using Provide.Uterm.ControlChannel;

namespace Provide.Uterm.Hub;

/// <summary>The frames that wait for one browser, in order, within <see cref="MaxChars"/>.</summary>
internal sealed class WaitingFrames<T>
{
    /// <summary>How many characters may wait for one browser.</summary>
    internal const int MaxChars = 1 << 20;

    internal readonly record struct Held(T Frame, int Chars, bool Output);

    internal Queue<Held> Frames { get; private set; } = new();

    internal long Chars { get; private set; }

    /// <summary>Output was dropped, for which the last screen is to be sent.</summary>
    internal bool Missed { get; set; }

    /// <summary>Let a frame wait; false if there is too much even without the output.</summary>
    internal bool Keep(T frame, int chars, bool output)
    {
        if (output && Missed) return true;
        Frames.Enqueue(new Held(frame, chars, output));
        Chars += chars;
        if (Chars <= MaxChars) return true;
        Forget(held => held.Output);
        Missed = true;
        return Chars <= MaxChars;
    }

    internal void Forget(Func<Held, bool> which)
    {
        Frames = new Queue<Held>(Frames.Where(held => !which(held)));
        Chars = Frames.Sum(held => (long)held.Chars);
    }

    /// <summary>The frame that has waited longest.</summary>
    internal T Take()
    {
        var held = Frames.Dequeue();
        Chars -= held.Chars;
        return held.Frame;
    }
}

/// <summary>The outboxes of one session, and whether to print more for them.</summary>
internal sealed class SessionPace
{
    private readonly HashSet<BrowserOutbox> _outboxes = [];

    // Pending while all browsers that read are well behind: what a sender waits for.
    private TaskCompletionSource? _held;

    /// <summary>What an outbox and its pace are changed under.</summary>
    internal Lock Gate { get; } = new();

    internal bool IsEmpty
    {
        get { lock (Gate) return _outboxes.Count == 0; }
    }

    /// <summary>Done while a browser keeps up, or none is reading. Caller holds <see cref="Gate"/>.</summary>
    internal Task GoOn => _held?.Task ?? Task.CompletedTask;

    internal void Add(BrowserOutbox outbox)
    {
        lock (Gate)
        {
            _outboxes.Add(outbox);
            Look();
        }
    }

    /// <summary>Caller holds <see cref="Gate"/>.</summary>
    internal void Remove(BrowserOutbox outbox)
    {
        _outboxes.Remove(outbox);
        Look();
    }

    /// <summary>Say anew whether to go on, after an outbox changed. Caller holds <see cref="Gate"/>.</summary>
    internal void Look()
    {
        var reading = _outboxes.Where(outbox => outbox.IsReading).ToList();
        if (reading.Count > 0 && reading.TrueForAll(outbox => outbox.IsFarBehind))
        {
            _held ??= new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        }
        else
        {
            _held?.TrySetResult();
            _held = null;
        }
    }
}

/// <summary>What an outbox asks of the connection and of the session that its browser is in.</summary>
internal sealed class OutboxOptions
{
    /// <summary>Send a frame; done once the connection has taken it.</summary>
    public required Func<string, Task> Deliver { get; init; }

    /// <summary>Close the connection. It throws nothing, and may be asked twice.</summary>
    public required Func<WebSocketCloseStatus, string, Task> Close { get; init; }

    /// <summary>The frame of the last screen, as this browser may see it; null for none.</summary>
    public required Func<Task<string?>> LastScreen { get; init; }

    /// <summary>Ask the worker for a new screen.</summary>
    public required Func<Task> AskForScreen { get; init; }

    /// <summary>After what time without a read a browser is given up.</summary>
    public required TimeSpan IdleLimit { get; init; }

    public required Action<string> Log { get; init; }

    public TimeProvider Time { get; init; } = TimeProvider.System;
}

/// <summary>
/// What a browser is still to be sent, when it reads more slowly than its session prints.
/// Port of <c>bridge/browser_outbox.py</c>.
///
/// A send waits for as long as the browser does not read, and whoever sends to a session
/// sends to every browser of it. So each browser has an outbox: a send that does not go
/// out at once is left to it, the frames after it wait there in order, and nobody else
/// notices. While every browser of a session is well behind, whoever sends waits, so that
/// a program does not print faster than anybody can read. One that does not read at all is
/// not waited for.
///
/// The outbox has a bound. Past it the terminal output in it is dropped, and so is what
/// follows, until the browser reads again: then it is sent the last screen, and the worker
/// is asked for a new one. The other frames are kept, since nothing repeats them. A browser
/// that is behind by the bound with those alone, or reads nothing for the time after which
/// an idle connection ends, is closed; when it connects again, it is told everything anew.
/// </summary>
internal sealed class BrowserOutbox
{
    /// <summary>With how many characters a browser is well behind.</summary>
    internal const int FarBehindChars = WaitingFrames<string>.MaxChars / 4;
    internal const WebSocketCloseStatus TooSlow = (WebSocketCloseStatus)1013;
    internal const string TooSlowReason = "reading too slowly";

    /// <summary>How long a send is waited for before it is left to the outbox. One to a browser that keeps up is done at once.</summary>
    internal static readonly TimeSpan Patience = TimeSpan.FromMilliseconds(20);

    /// <summary>
    /// How long a sender waits for browsers that are all well behind; then those that took
    /// nothing meanwhile are not reading. Less than the hub gives a send.
    /// </summary>
    internal static readonly TimeSpan HoldUp = TimeSpan.FromSeconds(2);

    /// <summary>How long what waits may take to go out before a close.</summary>
    internal static readonly TimeSpan LastWords = TimeSpan.FromSeconds(1);

    private readonly OutboxOptions _options;
    private readonly SessionPace _pace;
    private WaitingFrames<string> _waiting = new();
    private Task? _writer;
    private Task? _closing;
    private long _taken;
    private bool _busy; // A frame is on its way, or left to the writer.
    private bool _stuck; // It took nothing while a sender waited.
    private bool _ended;

    internal BrowserOutbox(SessionPace pace, OutboxOptions options)
    {
        _pace = pace;
        _options = options;
        pace.Add(this);
    }

    /// <summary>Whether the browser gets all the output, if late.</summary>
    internal bool IsReading => !(_stuck || _waiting.Missed || _ended);

    /// <summary>Whether so much waits that no more should be printed if nobody else keeps up.</summary>
    internal bool IsFarBehind => _waiting.Chars > FarBehindChars;

    /// <summary>Whether a frame is terminal output, which the next screen makes up for.</summary>
    internal static bool IsOutput(string text) =>
        // A quote within a string is escaped, so this is no text on the screen.
        !text.StartsWith(ControlChannelCodec.Dle + ControlChannelCodec.Stx, StringComparison.Ordinal)
        || text.Contains("\"type\":\"snapshot\"", StringComparison.Ordinal);

    /// <summary>
    /// Send the browser a frame, or let it wait. A cancelled caller does not wait any
    /// longer; the frame goes out all the same.
    /// </summary>
    internal async Task SendAsync(string text, CancellationToken cancellationToken = default)
    {
        Task? goOn = null;
        long taken;
        lock (_pace.Gate)
        {
            if (_ended || _closing is not null) throw new WebSocketException(TooSlowReason);
            taken = _taken;
            if (_busy)
            {
                if (!_waiting.Keep(text, text.Length, IsOutput(text))) DropAll();
                _pace.Look();
                goOn = _pace.GoOn;
            }

            _busy = true;
        }

        if (goOn is not null)
        {
            await HoldUpAsync(goOn, taken, cancellationToken).ConfigureAwait(false);
            return;
        }

        var sending = DeliverAsync(text);
        try
        {
            await sending.WaitAsync(Patience, _options.Time, cancellationToken).ConfigureAwait(false);
        }
        catch (TimeoutException) when (!sending.IsFaulted)
        {
            // It is the writer's now, unless it has just gone out.
        }
        finally
        {
            lock (_pace.Gate)
            {
                // One that ended meanwhile has too much waiting: the writer closes the connection.
                if (sending.IsCompleted && !_ended && _waiting is { Frames.Count: 0, Missed: false }) _busy = false;
                else _writer = Task.Run(() => WriteAsync(sending), CancellationToken.None);
            }
        }
    }

    /// <summary>End the connection, once what waits has gone out or had its time to.</summary>
    internal Task CloseAsync(WebSocketCloseStatus status, string reason)
    {
        lock (_pace.Gate) return _closing ??= Task.Run(() => SayGoodbyeAsync(_writer, status, reason));
    }

    /// <summary>Send nothing more: the conversation is over, once its last words are out.</summary>
    internal async Task StopAsync()
    {
        Task? closing;
        lock (_pace.Gate) closing = _closing;
        if (closing is not null) await closing.ConfigureAwait(false);
        lock (_pace.Gate)
        {
            DropAll();
            _pace.Remove(this);
        }
    }

    private async Task SayGoodbyeAsync(Task? writer, WebSocketCloseStatus status, string reason)
    {
        if (writer is not null)
        {
            try
            {
                await writer.WaitAsync(LastWords, _options.Time).ConfigureAwait(false);
            }
            catch (TimeoutException)
            {
                // It does not read them.
            }

            lock (_pace.Gate) DropAll();
        }

        await _options.Close(status, reason).ConfigureAwait(false);
    }

    /// <summary>Wait while all of the session are well behind.</summary>
    private async Task HoldUpAsync(Task goOn, long taken, CancellationToken cancellationToken)
    {
        try
        {
            await goOn.WaitAsync(HoldUp, _options.Time, cancellationToken).ConfigureAwait(false);
        }
        catch (TimeoutException)
        {
            lock (_pace.Gate)
            {
                _stuck = _taken == taken;
                _pace.Look();
            }
        }
    }

    /// <summary>Caller holds the pace's gate.</summary>
    private void DropAll()
    {
        _ended = true;
        _waiting = new WaitingFrames<string>();
        _pace.Look();
    }

    /// <summary>As the connection sends it, except that it never throws before it returns.</summary>
    private async Task DeliverAsync(string text) => await _options.Deliver(text).ConfigureAwait(false);

    /// <summary>Send what waits, one after the other, until nothing does.</summary>
    private async Task WriteAsync(Task first)
    {
        var why = "it was stopped";
        try
        {
            await InTimeAsync(first).ConfigureAwait(false);
            while (Next() is { } next)
            {
                await (next.Missed ? CatchUpAsync() : InTimeAsync(DeliverAsync(next.Frame))).ConfigureAwait(false);
            }
        }
        catch (Exception error)
        {
            // It has gone, or read nothing for too long, or the screen may not be shown.
            why = error.GetType().Name;
            lock (_pace.Gate) DropAll();
        }

        bool ended;
        lock (_pace.Gate) ended = _ended;
        if (!ended) return;
        _options.Log($"browser_outbox_ended reason={why}");
        await _options.Close(TooSlow, TooSlowReason).ConfigureAwait(false);
    }

    /// <summary>What to send next. When that is nothing, senders deliver for themselves again.</summary>
    private (bool Missed, string Frame)? Next()
    {
        lock (_pace.Gate)
        {
            if (_ended) return null;
            if (_waiting.Missed) return (true, "");
            if (_waiting.Frames.Count > 0)
            {
                var frame = _waiting.Take();
                _pace.Look();
                return (false, frame);
            }

            _writer = null;
            _busy = false;
            return null;
        }
    }

    /// <summary>Send the last screen in place of the output that was dropped.</summary>
    private async Task CatchUpAsync()
    {
        var screen = await _options.LastScreen().ConfigureAwait(false);
        lock (_pace.Gate)
        {
            // What comes from here on is newer than that screen.
            _waiting.Missed = false;
            _pace.Look();
        }

        if (screen is not null) await InTimeAsync(DeliverAsync(screen)).ConfigureAwait(false);
        await _options.AskForScreen().ConfigureAwait(false);
    }

    /// <summary>Until the browser took the frame that is on its way.</summary>
    private async Task InTimeAsync(Task sending)
    {
        try
        {
            await sending.WaitAsync(_options.IdleLimit, _options.Time).ConfigureAwait(false);
        }
        finally
        {
            // One that is given up fails when the connection ends.
            _ = sending.ContinueWith(static t => _ = t.Exception, TaskScheduler.Default);
        }

        lock (_pace.Gate)
        {
            _taken++;
            _stuck = false;
            _pace.Look();
        }
    }
}
