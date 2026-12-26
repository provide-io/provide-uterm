//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using System.Text;
using Provide.Uterm.Colors;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Server;

namespace Provide.Uterm.SshLogin;

/// <summary>The terminal of a visitor.</summary>
internal interface ITerminal
{
    int Rows { get; }

    ColorMode ColorMode { get; }

    /// <summary>What was typed; nothing at all when they have gone. What a cancelled read did not return comes with the next.</summary>
    Task<byte[]> ReadAsync(CancellationToken cancellationToken);

    Task WriteAsync(byte[] data, CancellationToken cancellationToken);
}

/// <summary>How long a visit waits for what.</summary>
/// <param name="Choice">For somebody who looks at the list of sessions.</param>
/// <param name="Reconnect">Before the server is asked again.</param>
/// <param name="Steady">A connection that lasted this long was one: the attempts are counted anew.</param>
internal sealed record Patience(TimeSpan Choice, TimeSpan Reconnect, TimeSpan Steady)
{
    internal static readonly Patience Usual = new(TimeSpan.FromSeconds(300), TimeSpan.FromSeconds(3), TimeSpan.FromSeconds(60));
}

/// <summary>
/// What a visitor of an SSH gateway sees: who they are, the sessions they may open, and the
/// one they chose. Port of <c>gateway/ssh_visit.py</c>.
/// </summary>
internal sealed class SshVisit(ITerminal terminal, ServerClient server, Visitor visitor, Patience patience)
{
    internal const string CannotAsk = "The server cannot be asked at the moment. Please try again later.";
    internal const string NoSshLogin = "This server has no SSH login.";
    internal const string NotLetIn = "The server does not let you in with this key.";
    internal const string NoSessions = "There is no session that you may open.";
    internal const string Lost = "The connection to the server is lost. Trying again; Ctrl-C leaves.";
    internal const string NotOpened = "The session cannot be opened.";
    internal const int MaxReconnects = 12;

    /// <summary>How much is typed into a session in one message; the server takes 10,000.</summary>
    internal const int MaxTypedChars = 4096;
    private const int MaxFrameBytes = 16 * 1024 * 1024;
    private const int PieceBytes = 64 * 1024;

    private static readonly TimeSpan Farewell = TimeSpan.FromSeconds(1);

    // A half character that a session shows becomes a question mark, as everywhere else.
    private static readonly Encoding Utf8 = Encoding.GetEncoding("utf-8", new EncoderReplacementFallback("?"), DecoderFallback.ReplacementFallback);

    private readonly Keyboard _keyboard = new(terminal);
    private readonly Screen _screen = new(terminal);

    /// <summary>Take somebody to the session <paramref name="wanted"/>, or to one they choose; the exit status.</summary>
    internal async Task<int> RunAsync(string wanted, CancellationToken cancellationToken)
    {
        string why;
        try
        {
            var person = await server.PersonAsync(visitor, cancellationToken).ConfigureAwait(false);
            await SayAsync($"Signed in as {PlainText.WithoutControls(person.Subject)} ({PlainText.WithoutControls(person.Role)})", cancellationToken).ConfigureAwait(false);
            if (await ChooseAsync(person, wanted, cancellationToken).ConfigureAwait(false) is { } sessionId)
            {
                return await StayAsync(sessionId, cancellationToken).ConfigureAwait(false);
            }

            why = NoSessions;
        }
        catch (LeftException)
        {
            return 0;
        }
        catch (NotLetInException)
        {
            why = NotLetIn;
        }
        catch (NotOpenedException)
        {
            why = NotOpened;
        }
        catch (NoSshLoginException)
        {
            why = NoSshLogin;
        }
        catch (NoAnswerException)
        {
            why = CannotAsk;
        }

        await SayAsync(why, cancellationToken).ConfigureAwait(false);
        return 1;
    }

    private Task SayAsync(string text, CancellationToken cancellationToken) => terminal.WriteAsync(Utf8.GetBytes(text + "\r\n"), cancellationToken);

    /// <summary>The session to open, or null if there is none.</summary>
    private async Task<string?> ChooseAsync(Person person, string wanted, CancellationToken cancellationToken)
    {
        var sessions = person.Sessions;
        if (sessions.Any(session => session.SessionId == wanted)) return wanted;
        if (sessions.Count == 0) return null;
        // The same for a name that is no session and for one they may not open.
        await SayAsync("The sessions you may open:", cancellationToken).ConfigureAwait(false);
        for (var at = 0; at < sessions.Count; at++)
        {
            var (name, id) = (PlainText.WithoutControls(sessions[at].DisplayName), PlainText.WithoutControls(sessions[at].SessionId));
            await SayAsync($"{at + 1,4}  {name}{(id == name ? "" : $"  ({id})")}", cancellationToken).ConfigureAwait(false);
        }

        using var late = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        late.CancelAfter(patience.Choice);
        try
        {
            while (true)
            {
                await terminal.WriteAsync("Number, or q to leave: "u8.ToArray(), late.Token).ConfigureAwait(false);
                var answer = await _keyboard.LineAsync(late.Token).ConfigureAwait(false);
                if (answer == "q") throw new LeftException();
                if (int.TryParse(answer, out var number) && number >= 1 && number <= sessions.Count) return sessions[number - 1].SessionId;
            }
        }
        catch (OperationCanceledException) when (!cancellationToken.IsCancellationRequested)
        {
            await SayAsync("", cancellationToken).ConfigureAwait(false);
            throw new LeftException();
        }
    }

    /// <summary>Keep the visitor in the session, across lost connections, until it or they end.</summary>
    private async Task<int> StayAsync(string sessionId, CancellationToken cancellationToken)
    {
        for (var lost = 0; ;)
        {
            var began = Environment.TickCount64;
            var (code, reason) = await ConnectAsync(sessionId, cancellationToken).ConfigureAwait(false);
            switch (code)
            {
                case (int)WebSocketCloseStatus.NormalClosure:
                    return 0;
                case GatewayLogins.KeyEndedCloseCode:
                    await SayAsync($"\r\nThe server has ended this connection: {PlainText.WithoutControls(reason)}", cancellationToken).ConfigureAwait(false);
                    return 1;
                case (int)WebSocketCloseStatus.PolicyViolation:
                    throw new NotOpenedException();
            }

            lost = Environment.TickCount64 - began >= patience.Steady.TotalMilliseconds ? 1 : lost + 1;
            if (lost > MaxReconnects) throw new NoAnswerException();
            ServerClient.Warn("gateway_reconnect", "code", code);
            await SayAsync($"\r\n{Lost}", cancellationToken).ConfigureAwait(false);
            await _keyboard.IdleAsync(patience.Reconnect, cancellationToken).ConfigureAwait(false);
        }
    }

    /// <summary>
    /// Open the session once and pass everything both ways; the code and the reason with which
    /// the server closed it, and no code if there was no answer or the connection is lost.
    /// </summary>
    private async Task<(int? Code, string Reason)> ConnectAsync(string sessionId, CancellationToken cancellationToken)
    {
        ClientWebSocket socket;
        try
        {
            socket = await server.TerminalAsync(visitor, sessionId, cancellationToken).ConfigureAwait(false);
        }
        catch (NoAnswerException)
        {
            return (null, "");
        }

        using (socket)
        {
            using var done = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
            var shown = ShowAsync(socket, done.Token);
            var sent = SendAsync(socket, shown, done.Token);
            try
            {
                await (await Task.WhenAny(shown, sent).ConfigureAwait(false)).ConfigureAwait(false);
            }
            finally
            {
                await SayGoodbyeAsync(socket).ConfigureAwait(false);
                await done.CancelAsync().ConfigureAwait(false);
                await Task.WhenAll(shown, sent).ContinueWith(_ => { }, TaskScheduler.Default).ConfigureAwait(false);
            }

            return ((int?)socket.CloseStatus, socket.CloseStatusDescription ?? "");
        }
    }

    private async Task ShowAsync(ClientWebSocket socket, CancellationToken cancellationToken)
    {
        var decoder = new ControlFrameDecoder();
        var piece = new byte[PieceBytes];
        using var message = new MemoryStream();
        try
        {
            while (true)
            {
                var read = await socket.ReceiveAsync(piece.AsMemory(), cancellationToken).ConfigureAwait(false);
                if (read.MessageType == WebSocketMessageType.Close || message.Length + read.Count > MaxFrameBytes) return;
                message.Write(piece, 0, read.Count);
                if (!read.EndOfMessage) continue;
                foreach (var chunk in decoder.Feed(Encoding.UTF8.GetString(message.GetBuffer(), 0, (int)message.Length)))
                {
                    if (_screen.Paint(chunk) is { Length: > 0 } painted) await terminal.WriteAsync(Utf8.GetBytes(painted), cancellationToken).ConfigureAwait(false);
                }

                message.SetLength(0);
            }
        }
        catch (Exception end) when (end is WebSocketException or ProtocolException)
        {
            // Lost, or it says what cannot be read: another connection is tried.
        }
    }

    private async Task SendAsync(ClientWebSocket socket, Task shown, CancellationToken cancellationToken)
    {
        while (true)
        {
            var text = await _keyboard.ReadAsync(cancellationToken).ConfigureAwait(false);
            try
            {
                foreach (var piece in Pieces(text))
                {
                    var typed = Encoding.UTF8.GetBytes(ControlChannelCodec.EncodeTerminalData(piece));
                    await socket.SendAsync(typed, WebSocketMessageType.Text, true, cancellationToken).ConfigureAwait(false);
                }
            }
            catch (Exception end) when (end is WebSocketException or InvalidOperationException)
            {
                // What the server said before it closed is still to be shown.
                await shown.ConfigureAwait(false);
                return;
            }
        }
    }

    /// <summary><paramref name="text"/> in pieces that a server takes; none begins in the middle of a character.</summary>
    internal static IEnumerable<string> Pieces(string text)
    {
        for (int at = 0, length; at < text.Length; at += length)
        {
            length = Math.Min(MaxTypedChars, text.Length - at);
            if (at + length < text.Length && char.IsHighSurrogate(text[at + length - 1])) length--;
            yield return text.Substring(at, length);
        }
    }

    private static async Task SayGoodbyeAsync(ClientWebSocket socket)
    {
        using var late = new CancellationTokenSource(Farewell);
        try
        {
            await socket.CloseOutputAsync(WebSocketCloseStatus.NormalClosure, null, late.Token).ConfigureAwait(false);
        }
        catch (Exception gone) when (gone is WebSocketException or InvalidOperationException or OperationCanceledException)
        {
            // The server went first.
        }
    }
}

/// <summary>The visitor has gone, and nothing went wrong.</summary>
internal sealed class LeftException : Exception;

/// <summary>What a visitor types.</summary>
internal sealed class Keyboard(ITerminal terminal)
{
    private const byte CtrlC = 0x03;
    private const byte CtrlD = 0x04;
    private const byte Backspace = 0x08;
    private const byte Delete = 0x7f;
    private const byte Escape = 0x1b;
    private const int MaxDigits = 6;

    private readonly System.Text.Decoder _decoder = Encoding.UTF8.GetDecoder();

    // What was typed after a choice, for the session.
    private ReadOnlyMemory<byte> _typed;

    /// <summary>A number or <c>q</c>, as far as Enter.</summary>
    internal async Task<string> LineAsync(CancellationToken cancellationToken)
    {
        var line = "";
        while (true)
        {
            while (_typed.IsEmpty)
            {
                var typed = await terminal.ReadAsync(cancellationToken).ConfigureAwait(false);
                if (typed.Length == 0) throw new LeftException();
                // An arrow or a function key says nothing here, and has digits in it.
                if (!typed.Contains(Escape)) _typed = typed;
            }

            var key = _typed.Span[0];
            _typed = _typed[1..];
            switch (key)
            {
                case (byte)'\r' or (byte)'\n':
                    await terminal.WriteAsync("\r\n"u8.ToArray(), cancellationToken).ConfigureAwait(false);
                    if (key == '\r' && _typed.Span.StartsWith("\n"u8)) _typed = _typed[1..];
                    return line;
                case CtrlC or CtrlD:
                    await terminal.WriteAsync("\r\n"u8.ToArray(), cancellationToken).ConfigureAwait(false);
                    throw new LeftException();
                case Backspace or Delete:
                    if (line.Length == 0) break;
                    line = line[..^1];
                    await terminal.WriteAsync("\b \b"u8.ToArray(), cancellationToken).ConfigureAwait(false);
                    break;
                default:
                    if (key == 'q' ? line.Length > 0 : !char.IsAsciiDigit((char)key) || line == "q" || line.Length >= MaxDigits) break;
                    line += (char)key;
                    await terminal.WriteAsync([key], cancellationToken).ConfigureAwait(false);
                    break;
            }
        }
    }

    /// <summary>The next of it as text; a character that arrives in pieces is waited for.</summary>
    internal async Task<string> ReadAsync(CancellationToken cancellationToken)
    {
        while (true)
        {
            var typed = _typed.IsEmpty ? await terminal.ReadAsync(cancellationToken).ConfigureAwait(false) : _typed.ToArray();
            _typed = default;
            if (typed.Length == 0) throw new LeftException();
            var text = new char[_decoder.GetCharCount(typed, flush: false)];
            _decoder.GetChars(typed, text, flush: false);
            if (text.Length > 0) return new(text);
        }
    }

    /// <summary>Wait, with no session to type into: what is typed goes nowhere, but Ctrl-C leaves.</summary>
    internal async Task IdleAsync(TimeSpan time, CancellationToken cancellationToken)
    {
        _typed = default;
        _decoder.Reset();
        using var over = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        over.CancelAfter(time);
        try
        {
            while (true)
            {
                var typed = await terminal.ReadAsync(over.Token).ConfigureAwait(false);
                if (typed.Length == 0 || typed.Contains(CtrlC)) throw new LeftException();
            }
        }
        catch (OperationCanceledException) when (!cancellationToken.IsCancellationRequested)
        {
            // It is time to try again.
        }
    }
}

/// <summary>Makes terminal output of what the server sends, as the web page does.</summary>
internal sealed class Screen(ITerminal terminal)
{
    /// <summary>Reset, clear and home: the state a snapshot is painted from.</summary>
    private const string Preamble = "\x1b[!p\x1b[2J\x1b[H";

    private bool _painted;

    internal string Paint(Chunk chunk) =>
        ColorModes.ApplyColorMode(
            chunk is ControlChunk { Control: var frame }
                ? frame.GetValueOrDefault("type") switch
                {
                    "term" => Text(frame, "data"),
                    "snapshot" => Snapshot(frame),
                    "approval_pending" => Notice("What you typed waits for an approval."),
                    "worker_disconnected" => Notice("The session is offline."),
                    "error" => Notice($"Error: {PlainText.WithoutControls(Text(frame, "message"))}"),
                    _ => "",
                }
                : ((DataChunk)chunk).Data,
            terminal.ColorMode);

    private static string Text(Dictionary<string, object?> frame, string name) => frame.GetValueOrDefault(name) as string ?? "";

    private static string Notice(string text) => $"\r\n[uterm] {text}\r\n";

    private string Snapshot(Dictionary<string, object?> frame)
    {
        var screen = Text(frame, "screen");
        var text = Preamble + screen.Replace("\n", "\r\n", StringComparison.Ordinal) + Cursor(screen, frame.GetValueOrDefault("cursor"));
        if (_painted) return text;
        // What was written so far moves up out of sight instead of being erased.
        _painted = true;
        return string.Concat(Enumerable.Repeat("\r\n", terminal.Rows)) + text;
    }

    /// <summary>
    /// Puts the cursor where a snapshot of plain text says it is. A screen with escape
    /// sequences does that itself.
    /// </summary>
    private static string Cursor(string screen, object? cursor) =>
        !screen.Contains('\x1b', StringComparison.Ordinal)
        && cursor is Dictionary<string, object?> at
        && at.GetValueOrDefault("x") is long and >= 0 and < int.MaxValue and var x
        && at.GetValueOrDefault("y") is long and >= 0 and < int.MaxValue and var y
            ? $"\x1b[{(long)y + 1};{(long)x + 1}H"
            : "";
}
