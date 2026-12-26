//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Colors;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.SshLogin;

namespace Provide.Uterm.Tests.SshLogin;

/// <summary>What a visitor of a gateway sees and can do, at a terminal without SSH.</summary>
public sealed class SshVisitTests : IAsyncLifetime
{
    private const string Two =
        """{"subject":"al\u001bice","role":"operator","sessions":[{"session_id":"demo","display_name":"Demo\u202e"},{"session_id":"ops","display_name":"ops"}]}""";

    private const string List = "Signed in as alice (operator)\r\nThe sessions you may open:\r\n   1  Demo  (demo)\r\n   2  ops\r\nNumber, or q to leave: ";

    private static readonly Patience Quick = new(TimeSpan.FromSeconds(20), TimeSpan.FromMilliseconds(10), TimeSpan.FromSeconds(60));

    private readonly TestTerminal _terminal = new();
    private Desk _desk = null!;
    private ServerClient _server = null!;

    public async Task InitializeAsync()
    {
        _desk = await Desk.OpenAsync();
        _server = _desk.Client();
    }

    public async Task DisposeAsync()
    {
        _server.Dispose();
        await _desk.DisposeAsync();
    }

    private Task<int> VisitAsync(string wanted = "demo", Patience? patience = null, TestTerminal? terminal = null, CancellationToken cancellationToken = default) =>
        new SshVisit(terminal ?? _terminal, _server, new("SHA256:" + new string('A', 43), "192.0.2.7"), patience ?? Quick)
            .RunAsync(wanted, cancellationToken).WaitAsync(TimeSpan.FromSeconds(60), CancellationToken.None);

    [Fact]
    public async Task Who_names_a_session_of_theirs_is_in_it()
    {
        var heard = new List<string?>();
        _desk.Terminal = async socket =>
        {
            await Desk.Say(socket, new Dictionary<string, object?> { ["type"] = "hello" });
            await Desk.Say(socket, new Dictionary<string, object?> { ["type"] = "snapshot", ["screen"] = "a\nb", ["cursor"] = new Dictionary<string, object?> { ["x"] = 1, ["y"] = 0 } });
            await Desk.Say(socket, "plain ");
            await Desk.Say(socket, new Dictionary<string, object?> { ["type"] = "term", ["data"] = "\u001b[31mred" });
            heard.Add(await Desk.HearAsync(socket));
            await Desk.Say(socket, "bye");
            await Desk.Close(socket, 1000);
        };
        var visit = VisitAsync();
        await _terminal.UntilAsync("red");
        _terminal.Type([0xc3]);
        _terminal.Type([0xa9, 0x10]);
        Assert.Equal(0, await visit);
        Assert.Equal("Signed in as alice (operator)\r\n\r\n\r\n\u001b[!p\u001b[2J\u001b[Ha\r\nb\u001b[1;2Hplain \u001b[31mredbye", _terminal.Shown);
        Assert.Equal(["\u00e9\u0010\u0010"], heard);
        Assert.Equal([(GatewayPass.ActSessions, null), (GatewayPass.ActOpen, "demo")], _desk.Passes.Select(pass => (pass.Act, pass.SessionId)));
        Assert.All(_desk.Passes, pass => Assert.Equal(("office", _desk.Url, "192.0.2.7"), (pass.Gateway, pass.Audience, pass.Address)));
    }

    [Theory]
    [InlineData("2\r", "2\r\n", "ops")]
    [InlineData("\n9\r\n01\n", "\r\nNumber, or q to leave: 9\r\nNumber, or q to leave: 01\r\n", "demo")]
    [InlineData("\u007fx1234567\b\b\b\b\b\u007f2q\r", "123456\b \b\b \b\b \b\b \b\b \b\b \b2\r\n", "ops")]
    [InlineData("q1\b2\r", "q\b \b2\r\n", "ops")]
    public async Task Who_names_none_chooses_one(string typed, string shown, string opened)
    {
        _desk.Person = _ => (200, Two);
        _terminal.Type("\u001b[1~");
        _terminal.Type(typed);
        Assert.Equal(0, await VisitAsync("somewhere"));
        Assert.Equal(List + shown, _terminal.Shown);
        Assert.Equal(opened, _desk.Passes.Last().SessionId);
    }

    [Fact]
    public async Task What_is_typed_after_the_choice_goes_into_the_session()
    {
        var heard = "";
        _desk.Terminal = async socket =>
        {
            heard = await Desk.HearAsync(socket);
            await Desk.Close(socket, 1000);
        };
        _desk.Person = _ => (200, Two);
        _terminal.Type("1\r\nls\r");
        Assert.Equal(0, await VisitAsync(""));
        Assert.Equal("ls\r", heard);
    }

    [Theory]
    [InlineData("q\r", "q\r\n")]
    [InlineData("\u0003", "\r\n")]
    [InlineData("\u0004", "\r\n")]
    [InlineData(null, "")]
    public async Task Who_leaves_the_list_has_gone(string? typed, string shown)
    {
        _desk.Person = _ => (200, Two);
        if (typed is null) _terminal.HangUp();
        else _terminal.Type(typed);
        Assert.Equal(0, await VisitAsync("somewhere"));
        Assert.Equal(List + shown, _terminal.Shown);
        Assert.Equal(0, _desk.Terminals);
    }

    [Fact]
    public async Task The_list_does_not_wait_for_ever()
    {
        _desk.Person = _ => (200, Two);
        Assert.Equal(0, await VisitAsync("somewhere", Quick with { Choice = TimeSpan.FromMilliseconds(50) }));
        Assert.Equal(List + "\r\n", _terminal.Shown);
    }

    [Theory]
    [InlineData(401, "{}", SshVisit.NotLetIn)]
    [InlineData(404, "{}", SshVisit.NoSshLogin)]
    [InlineData(503, "{}", SshVisit.CannotAsk)]
    [InlineData(200, "{}", SshVisit.CannotAsk)]
    [InlineData(200, "[]", SshVisit.CannotAsk)]
    [InlineData(200, "no JSON", SshVisit.CannotAsk)]
    [InlineData(200, """{"subject":"a","role":1,"sessions":[]}""", SshVisit.CannotAsk)]
    [InlineData(200, """{"subject":"a","role":"b","sessions":{}}""", SshVisit.CannotAsk)]
    [InlineData(200, """{"subject":"a","role":"b","sessions":["c"]}""", SshVisit.CannotAsk)]
    [InlineData(200, """{"subject":"a","role":"b","sessions":[{"session_id":"c"}]}""", SshVisit.CannotAsk)]
    [InlineData(200, """{"subject":"a","role":"b","sessions":[]}""", "Signed in as a (b)\r\n" + SshVisit.NoSessions)]
    public async Task What_the_server_does_not_tell_is_told(int status, string body, string shown)
    {
        _desk.Person = _ => (status, body);
        Assert.Equal(1, await VisitAsync());
        Assert.Equal(shown + "\r\n", _terminal.Shown);
    }

    [Theory]
    [InlineData(401, SshVisit.NotLetIn)]
    [InlineData(403, SshVisit.NotOpened)]
    public async Task A_terminal_that_is_refused_ends_the_visit(int status, string shown)
    {
        _desk.Refusal = () => status;
        Assert.Equal(1, await VisitAsync());
        Assert.Equal($"Signed in as alice (operator)\r\n{shown}\r\n", _terminal.Shown);
    }

    [Theory]
    [InlineData(1008, "", SshVisit.NotOpened)]
    [InlineData(4403, "the key was\u202e removed", "\r\nThe server has ended this connection: the key was removed")]
    public async Task A_server_that_ends_it_is_not_asked_again(int code, string reason, string shown)
    {
        _desk.Terminal = socket => Desk.Close(socket, code, reason);
        Assert.Equal(1, await VisitAsync());
        Assert.Equal($"Signed in as alice (operator)\r\n{shown}\r\n", _terminal.Shown);
        Assert.Equal(1, _desk.Terminals);
    }

    [Fact]
    public async Task A_lost_connection_is_opened_again_as_often_as_is_sensible()
    {
        _desk.Refusal = () => 503;
        Assert.Equal(1, await VisitAsync());
        var lost = string.Concat(Enumerable.Repeat($"\r\n{SshVisit.Lost}\r\n", SshVisit.MaxReconnects));
        Assert.Equal($"Signed in as alice (operator)\r\n{lost}{SshVisit.CannotAsk}\r\n", _terminal.Shown);
        Assert.Equal(SshVisit.MaxReconnects + 1, _desk.Terminals);
    }

    [Fact]
    public async Task A_connection_that_lasted_was_one_and_the_attempts_are_counted_anew()
    {
        _desk.Terminal = socket => Desk.Close(socket, _desk.Terminals > SshVisit.MaxReconnects + 3 ? 1000 : 1001);
        Assert.Equal(0, await VisitAsync(patience: Quick with { Steady = TimeSpan.Zero }));
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task Who_waits_for_a_lost_connection_can_leave(bool byKey)
    {
        _desk.Refusal = () => 503;
        var visit = VisitAsync(patience: Quick with { Reconnect = TimeSpan.FromSeconds(50) });
        await _terminal.UntilAsync(SshVisit.Lost);
        _terminal.Type("nothing");
        if (byKey) _terminal.Type("x\u0003");
        else _terminal.HangUp();
        Assert.Equal(0, await visit);
        Assert.Equal(1, _desk.Terminals);
    }

    [Fact]
    public async Task What_is_typed_while_it_is_lost_goes_nowhere()
    {
        var heard = new List<string?>();
        _desk.Terminal = async socket =>
        {
            if (_desk.Terminals == 1)
            {
                await Desk.Close(socket, 1012);
                return;
            }

            heard.Add(await Desk.HearAsync(socket));
            await Desk.Close(socket, 1000);
        };
        var visit = VisitAsync(patience: Quick with { Reconnect = TimeSpan.FromMilliseconds(500) });
        await _terminal.UntilAsync(SshVisit.Lost);
        _terminal.Type("rm -rf\r");
        while (_desk.Terminals < 2) await Task.Delay(10);
        _terminal.Type("ls\r");
        Assert.Equal(0, await visit);
        Assert.Equal(["ls\r"], heard);
    }

    [Fact]
    public async Task Who_hangs_up_closes_the_socket_of_the_session()
    {
        var closed = new TaskCompletionSource<int?>();
        _desk.Terminal = async socket =>
        {
            await Desk.Say(socket, "here");
            await Desk.HearAsync(socket);
            closed.SetResult((int?)socket.CloseStatus);
        };
        var visit = VisitAsync();
        await _terminal.UntilAsync("here");
        _terminal.HangUp();
        Assert.Equal(0, await visit);
        Assert.Equal(1000, await closed.Task);
    }

    [Fact]
    public async Task A_visit_that_is_cancelled_ends()
    {
        _desk.Terminal = async socket =>
        {
            await Desk.Say(socket, "here");
            await Desk.HearAsync(socket);
        };
        using var stop = new CancellationTokenSource();
        var visit = VisitAsync(cancellationToken: stop.Token);
        await _terminal.UntilAsync("here");
        await stop.CancelAsync();
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() => visit);
    }

    [Fact]
    public async Task What_somebody_has_to_know_is_said_and_the_rest_is_not()
    {
        _desk.Terminal = async socket =>
        {
            foreach (var type in new[] { "approval_pending", "worker_disconnected", "error", "presence" })
            {
                await Desk.Say(socket, new Dictionary<string, object?> { ["type"] = type, ["message"] = "no\u0007pe" });
            }

            foreach (var cursor in new object?[] { null, "x", new Dictionary<string, object?> { ["x"] = 1 }, new Dictionary<string, object?> { ["x"] = -1, ["y"] = 1 }, new Dictionary<string, object?> { ["x"] = true, ["y"] = 1 } })
            {
                await Desk.Say(socket, new Dictionary<string, object?> { ["type"] = "snapshot", ["screen"] = "s", ["cursor"] = cursor });
            }

            await Desk.Say(socket, new Dictionary<string, object?> { ["type"] = "snapshot", ["screen"] = "\u001b[m", ["cursor"] = new Dictionary<string, object?> { ["x"] = 1, ["y"] = 1 } });
            await Desk.Say(socket, new Dictionary<string, object?> { ["type"] = "snapshot", ["screen"] = 5 });
            await Desk.Close(socket, 1000);
        };
        var terminal = new TestTerminal { Rows = 0 };
        Assert.Equal(0, await VisitAsync(terminal: terminal));
        const string clear = "\u001b[!p\u001b[2J\u001b[H";
        Assert.Equal(
            "Signed in as alice (operator)\r\n\r\n[uterm] What you typed waits for an approval.\r\n\r\n[uterm] The session is offline.\r\n\r\n[uterm] Error: nope\r\n"
            + string.Concat(Enumerable.Repeat(clear + "s", 5)) + clear + "\u001b[m" + clear,
            terminal.Shown);
    }

    [Fact]
    public async Task Colours_are_those_that_the_terminal_has()
    {
        _desk.Terminal = async socket =>
        {
            await Desk.Say(socket, "\u001b[38;2;255;0;0mred");
            await Desk.Close(socket, 1000);
        };
        var terminal = new TestTerminal { ColorMode = ColorMode.Mode256 };
        Assert.Equal(0, await VisitAsync(terminal: terminal));
        Assert.EndsWith("\u001b[38;5;196mred", terminal.Shown, StringComparison.Ordinal);
    }

    [Fact]
    public async Task A_server_that_says_what_cannot_be_read_is_asked_anew()
    {
        _desk.Terminal = async socket =>
        {
            if (_desk.Terminals > 1)
            {
                await Desk.Close(socket, 1000);
                return;
            }

            await Desk.Say(socket, "\u0010\u0002zzzzzzzz:{}");
            await Desk.HearAsync(socket);
        };
        Assert.Equal(0, await VisitAsync());
        Assert.Equal(2, _desk.Terminals);
    }

    [Fact]
    public async Task What_was_said_before_the_connection_was_lost_is_shown_although_nothing_can_be_typed()
    {
        var lost = new TaskCompletionSource();
        _desk.Terminal = async socket =>
        {
            if (_desk.Terminals > 1)
            {
                await Desk.Close(socket, 1000);
                return;
            }

            await Desk.HearAsync(socket);
            await Desk.Say(socket, "last words");
            await Task.Delay(200);
            socket.Abort();
            lost.SetResult();
        };
        var shows = new TaskCompletionSource();
        var visit = VisitAsync();
        await _terminal.UntilAsync("Signed in");
        _terminal.Shows = shows.Task;
        _terminal.Type("a");
        await lost.Task;
        for (var at = 0; at < 20; at++)
        {
            _terminal.Type("b");
            await Task.Delay(10);
        }

        shows.SetResult();
        Assert.Equal(0, await visit);
        Assert.StartsWith($"Signed in as alice (operator)\r\nlast words\r\n{SshVisit.Lost}", _terminal.Shown, StringComparison.Ordinal);
    }

    [Fact]
    public void Typing_goes_in_pieces_and_never_in_half_characters()
    {
        var most = SshVisit.MaxTypedChars;
        Assert.Empty(SshVisit.Pieces(""));
        Assert.Equal([most, 1], SshVisit.Pieces(new string('a', most + 1)).Select(piece => piece.Length));
        Assert.Equal([most - 1, 3], SshVisit.Pieces(new string('a', most - 1) + "\U0001F600b").Select(piece => piece.Length));
    }
}
