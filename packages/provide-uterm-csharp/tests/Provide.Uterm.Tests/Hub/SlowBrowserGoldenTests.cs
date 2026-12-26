//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using System.Text.Json;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Hub;

/// <summary>What a browser gets that a session is ahead of, against the reference's answers.</summary>
public sealed class SlowBrowserGoldenTests
{
    private const string Corpus = "slowbrowser_golden.json";
    private static readonly TimeSpan Idle = TimeSpan.FromSeconds(600);

    /// <summary>Time that passes when it is told to.</summary>
    private sealed class ToldTime : TimeProvider
    {
        private readonly Lock _gate = new();
        private readonly List<Timer> _timers = [];
        private TimeSpan _now;

        private sealed class Timer(ToldTime time, TimerCallback callback, object? state) : ITimer
        {
            public TimeSpan? Due { get; set; }

            public void Ring() => callback(state);

            public bool Change(TimeSpan dueTime, TimeSpan period)
            {
                lock (time._gate) Due = dueTime < TimeSpan.Zero ? null : time._now + dueTime;
                return true;
            }

            public void Dispose()
            {
                lock (time._gate) time._timers.Remove(this);
            }

            public ValueTask DisposeAsync()
            {
                Dispose();
                return ValueTask.CompletedTask;
            }
        }

        public override ITimer CreateTimer(TimerCallback callback, object? state, TimeSpan dueTime, TimeSpan period)
        {
            var timer = new Timer(this, callback, state);
            lock (_gate) _timers.Add(timer);
            timer.Change(dueTime, period);
            return timer;
        }

        /// <summary>Let time pass in a few steps, with a while at each for whatever it sets going.</summary>
        public async Task PassAsync(TimeSpan time)
        {
            const int steps = 25;
            for (var i = 0; i < steps; i++)
            {
                List<Timer> due;
                lock (_gate)
                {
                    _now += time / steps;
                    due = _timers.Where(timer => timer.Due <= _now).ToList();
                    due.ForEach(timer => timer.Due = null);
                }

                due.ForEach(timer => timer.Ring());
                await Task.Delay(1);
            }
        }

        /// <summary>Until nothing moves any more, well before anybody gives up.</summary>
        public Task SettledAsync() => PassAsync(BrowserOutbox.HoldUp / 4);
    }

    /// <summary>The connection to a browser: a send is done once the browser read it.</summary>
    private sealed class Reader
    {
        private readonly Queue<(string Text, TaskCompletionSource Read)> _unread = new();
        private int _mayRead;

        public List<string> Got { get; } = [];
        public List<string> Logged { get; } = [];
        public (WebSocketCloseStatus, string)? Closed { get; private set; }
        public int Asked { get; set; }

        public void Reads(int? frames)
        {
            lock (_unread) _mayRead += frames ?? 1_000_000;
            Take();
        }

        /// <summary>Its end of the connection is gone.</summary>
        public void Leave()
        {
            lock (_unread)
            {
                while (_unread.TryDequeue(out var gone)) gone.Read.SetException(new WebSocketException("connection closed"));
            }
        }

        public Task DeliverAsync(string text)
        {
            var read = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            lock (_unread) _unread.Enqueue((text, read));
            Take();
            return read.Task;
        }

        public Task CloseAsync(WebSocketCloseStatus status, string reason)
        {
            Closed ??= (status, reason);
            return Task.CompletedTask;
        }

        private void Take()
        {
            lock (_unread)
            {
                for (; _mayRead > 0 && _unread.TryDequeue(out var next); _mayRead--)
                {
                    Got.Add(NumberOf(next.Text));
                    next.Read.SetResult();
                }
            }
        }
    }

    /// <summary>A frame of so many characters that begins with its number.</summary>
    private static string Frame(object number, string kind, int characters)
    {
        if (kind == "term") return $"{number}|".PadRight(characters, '.');
        string Of(string x) => ControlChannelCodec.EncodeControlFrame(new Dictionary<string, object?> { ["type"] = kind, ["x"] = x });
        return Of($"{number}|".PadRight(Math.Max(0, characters - Of("").Length), '.'));
    }

    private static string NumberOf(string text)
    {
        var head = text.Split('|')[0];
        return head.EndsWith("last", StringComparison.Ordinal) ? "last screen" : head.Split('"')[^1];
    }

    private static BrowserOutbox OutboxFor(Reader reader, SessionPace pace, TimeProvider time, Func<Task<string?>>? lastScreen = null) =>
        new(pace, new OutboxOptions
        {
            Deliver = reader.DeliverAsync,
            Close = reader.CloseAsync,
            LastScreen = lastScreen ?? (() => Task.FromResult<string?>(Frame("last", "snapshot", 0))),
            AskForScreen = () =>
            {
                reader.Asked++;
                return Task.CompletedTask;
            },
            IdleLimit = Idle,
            Log = reader.Logged.Add,
            Time = time,
        });

    private static List<string> Texts(JsonElement list) => list.EnumerateArray().Select(item => item.ToString()).ToList();

    public static TheoryData<string> Named(string section, int count)
    {
        var names = new TheoryData<string>();
        foreach (var row in Rows(Corpus, section, count)) names.Add(Text(row, "name")!);
        return names;
    }

    [Fact]
    public void A_browser_may_be_behind_by_as_much_as_in_the_reference()
    {
        var limits = Golden(Corpus, "limits");
        Assert.Equal(
            (limits.GetProperty("waiting").GetInt32(), limits.GetProperty("far_behind").GetInt32()),
            (WaitingFrames<string>.MaxChars, BrowserOutbox.FarBehindChars));
    }

    [Theory]
    [MemberData(nameof(Named), "rows", 22)]
    public async Task A_browser_is_sent_what_it_is_in_the_reference(string name)
    {
        var row = Rows(Corpus, "rows", 22).Single(one => Text(one, "name") == name);
        var time = new ToldTime();
        var pace = new SessionPace();
        var browsers = row.GetProperty("browsers").EnumerateObject().ToDictionary(one => one.Name, _ => new Reader());
        var outboxes = browsers.Values.Select(reader => OutboxFor(reader, pace, time)).ToList();
        async Task ToAllAsync(List<string> frames)
        {
            foreach (var frame in frames)
            {
                var there = outboxes.ToList();
                await Task.WhenAll(there.Select(async outbox =>
                {
                    try
                    {
                        await outbox.SendAsync(frame);
                    }
                    catch (WebSocketException)
                    {
                        lock (outboxes) outboxes.Remove(outbox);
                    }
                }));
            }
        }

        var count = 0;
        var sending = Task.CompletedTask;
        foreach (var step in row.GetProperty("steps").EnumerateArray())
        {
            if (step.TryGetProperty("at_once", out var atOnce))
            {
                // Each from a sender of its own, before any of them has waited.
                var frames = atOnce.EnumerateArray().Select((one, at) => Frame(count + at, one[0].GetString()!, one[1].GetInt32())).ToList();
                count += frames.Count;
                var senders = frames.Select(frame => ToAllAsync([frame])).ToList();
                browsers[Text(step, "then_reads")!].Reads(null);
                await Task.WhenAll(senders).WaitAsync(TimeSpan.FromSeconds(30));
                await time.SettledAsync();
            }
            else if (step.TryGetProperty("send", out var send))
            {
                await sending.WaitAsync(TimeSpan.FromSeconds(30));
                var frames = send.EnumerateArray().Select((one, at) => Frame(count + at, one[0].GetString()!, one[1].GetInt32())).ToList();
                count += frames.Count;
                sending = ToAllAsync(frames);
                await time.SettledAsync();
                if (step.GetProperty("held_up").GetBoolean()) Assert.False(sending.IsCompleted);
                else await sending.WaitAsync(TimeSpan.FromSeconds(30));
            }
            else if (step.TryGetProperty("reads", out var reads))
            {
                var frames = step.GetProperty("frames");
                browsers[reads.GetString()!].Reads(frames.ValueKind == JsonValueKind.Null ? null : frames.GetInt32());
                await time.SettledAsync();
            }
            else
            {
                await time.PassAsync(2 * (step.TryGetProperty("silent", out _) ? BrowserOutbox.HoldUp : Idle));
            }
        }

        await sending.WaitAsync(TimeSpan.FromSeconds(30));
        await time.SettledAsync();
        foreach (var expected in row.GetProperty("browsers").EnumerateObject())
        {
            var reader = browsers[expected.Name];
            Assert.Equal(Texts(expected.Value.GetProperty("got")), reader.Got);
            Assert.Equal(expected.Value.GetProperty("asked").GetInt32(), reader.Asked);
            var closed = expected.Value.GetProperty("closed");
            Assert.Equal(closed.ValueKind == JsonValueKind.Null ? "" : $"({closed[0]}, {closed[1]})", reader.Closed?.ToString() ?? "");
        }
    }

    // --- while it is greeted -------------------------------------------------

    private static List<Dictionary<string, object?>> Decoded(RecordingBrowser browser)
    {
        var decoder = new ControlFrameDecoder();
        return browser.Payloads.SelectMany(text => decoder.Feed(text)).Select(chunk => chunk is ControlChunk control
            ? control.Control
            : new Dictionary<string, object?> { ["type"] = "term", ["data"] = ((DataChunk)chunk).Data }).ToList();
    }

    [Theory]
    [MemberData(nameof(Named), "connecting", 16)]
    public async Task A_browser_that_is_greeted_misses_nothing(string name)
    {
        var row = Rows(Corpus, "connecting", 16).Single(one => Text(one, "name") == name);
        var hub = new TermHub(new TermHubConfig());
        var worker = new RecordingWorker();
        var browser = new RecordingBrowser();
        hub.Conn.RegisterWorker("w", worker);
        var state = hub.Registry.Get("w")!;
        if (row.GetProperty("screen").GetBoolean()) state.LastSnapshot = new() { ["type"] = "snapshot", ["x"] = "last|" };
        hub.Conn.RegisterBrowser("w", browser, "viewer", deferBroadcast: true);
        var greeted = false;
        BrowserRegistrationException? closed = null;
        async Task GreetAsync()
        {
            greeted = true;
            try
            {
                await hub.Conn.ActivateBrowserBroadcastsAsync("w", browser);
            }
            catch (BrowserRegistrationException ended)
            {
                closed = ended;
            }
        }

        var number = -1;
        foreach (var sent in row.GetProperty("frames").EnumerateArray())
        {
            number++;
            var (kind, characters) = (sent[0].GetString()!, sent[1].GetInt32());
            if (kind == "live" && !greeted) await GreetAsync();
            if (kind == "hijack_state")
            {
                await hub.Conn.BroadcastHijackStateAsync("w");
            }
            else if (kind is "term" or "live")
            {
                await hub.Conn.BroadcastToBrowsersAsync("w", new() { ["type"] = "term", ["data"] = Frame(number, "term", characters) });
            }
            else
            {
                var frame = new Dictionary<string, object?> { ["type"] = kind };
                if (kind == "http_req") frame["_channel"] = "http";
                frame["x"] = "";
                frame["x"] = $"{number}|".PadRight(characters - ControlChannelCodec.EncodeControlFrame(frame).Length, '.');
                if (kind == "snapshot") state.LastSnapshot = frame;
                await hub.Conn.BroadcastToBrowsersAsync("w", frame);
            }
        }

        if (!greeted) await GreetAsync();
        var got = Decoded(browser).SelectMany(frame => frame["type"] switch
        {
            "term" => ((string)frame["data"]!).Split('|')[..^1].Select(text => text.TrimStart('.')),
            "hijack_state" => ["hijack_state"],
            _ => [NumberOf((string)frame["x"]!)],
        });
        Assert.Equal(Texts(row.GetProperty("got")), got.Select(text => text == "last" ? "last screen" : text));
        Assert.Equal(row.GetProperty("asked").GetInt32(), worker.Requests);
        var end = row.GetProperty("closed");
        Assert.Equal(end.ValueKind == JsonValueKind.Null ? "" : $"{end[0]} {end[1]}", closed is null ? "" : $"{closed.CloseCode} {closed.Message}");
    }

    /// <summary>security_output_golden.json § startup_states: of the states of a hijack only that there was one.</summary>
    [Fact]
    public async Task What_changed_while_a_browser_was_greeted_is_told_as_it_is_then()
    {
        foreach (var row in Rows("security_output_golden.json", "startup_states", 10))
        {
            var hub = new TermHub(new TermHubConfig());
            var (driver, late) = (new RecordingBrowser(), new RecordingBrowser());
            hub.Conn.RegisterWorker("w1", new RecordingWorker());
            hub.Conn.RegisterBrowser("w1", driver, "admin");
            hub.Conn.RegisterBrowser("w1", late, "viewer", deferBroadcast: true);
            foreach (var step in Texts(row.GetProperty("steps")))
            {
                switch (step)
                {
                    case "hijack":
                        Assert.True((await hub.Lease.TryAcquireWsAsync("w1", driver)).Ok);
                        await hub.BroadcastHijackStateAsync("w1");
                        break;
                    case "release":
                        Assert.True((await hub.Lease.TryReleaseWsAsync("w1", driver)).Released);
                        await hub.BroadcastHijackStateAsync("w1");
                        break;
                    case "open" or "hijack mode":
                        Assert.True((await hub.Router.SetInputModeAsync("w1", step.Split(' ')[0])).Ok);
                        break;
                    default:
                        await hub.Conn.BroadcastToBrowsersAsync("w1", new() { ["type"] = step });
                        break;
                }
            }

            Assert.Empty(late.Payloads);
            await hub.Conn.ActivateBrowserBroadcastsAsync("w1", late);
            var told = late.Frames();
            foreach (var frame in told)
            {
                frame.Remove("ts");
                if (frame.GetValueOrDefault("lease_expires_at") is not null) frame["lease_expires_at"] = "a time";
            }

            var released = JsonSerializer.SerializeToElement(told);
            Assert.True(JsonElement.DeepEquals(row.GetProperty("released"), released), $"{Text(row, "name")}: {released}");
        }
    }

    private sealed class Policy(bool fails) : IOutputPolicyGate
    {
        public Task<IReadOnlyList<Redaction.RedactionRule>> GetRedactionRulesAsync(PolicyContext context, CancellationToken cancellationToken = default) =>
            fails ? throw new InvalidOperationException("no answer")
                : Task.FromResult<IReadOnlyList<Redaction.RedactionRule>>(context.Role == "viewer" ? [new("SECRET", "[X]")] : []);
    }

    [Fact]
    public async Task What_was_held_is_shown_as_the_policy_has_it()
    {
        foreach (var row in Rows(Corpus, "connecting_policy", 4))
        {
            var hub = new TermHub(new TermHubConfig { OutputPolicyGate = new Policy(row.GetProperty("fail").GetBoolean()) });
            hub.Conn.RegisterWorker("w", new RecordingWorker());
            var browser = new RecordingBrowser();
            hub.Conn.RegisterBrowser("w", browser, Text(row, "role")!, deferBroadcast: true);
            foreach (var frame in row.GetProperty("frames").EnumerateArray())
            {
                await hub.Conn.BroadcastToBrowsersAsync("w", ControlChannelCodec.JsonElementToDictionary(frame));
            }

            var ended = await Record.ExceptionAsync(() => hub.Conn.ActivateBrowserBroadcastsAsync("w", browser)) is not null;
            Assert.Equal(row.GetProperty("ended").GetBoolean(), ended);
            var got = JsonSerializer.SerializeToElement(Decoded(browser).Select(frame => frame["type"] is "term" ? frame["data"] : frame));
            Assert.True(JsonElement.DeepEquals(row.GetProperty("got"), got), got.GetRawText());
        }
    }

    // --- what the corpus does not say ----------------------------------------

    private static (Reader Reader, SessionPace Pace, BrowserOutbox Outbox, ToldTime Time) Alone(Func<Task<string?>>? lastScreen = null)
    {
        var (reader, pace, time) = (new Reader(), new SessionPace(), new ToldTime());
        return (reader, pace, OutboxFor(reader, pace, time, lastScreen), time);
    }

    [Fact]
    public async Task A_sender_is_told_when_its_frame_did_not_arrive()
    {
        var (reader, _, outbox, _) = Alone();
        var sending = outbox.SendAsync("1|");
        reader.Leave();
        await Assert.ThrowsAsync<WebSocketException>(() => sending);
    }

    [Fact]
    public async Task A_sender_that_is_cancelled_does_not_take_its_frame_along()
    {
        var (reader, _, outbox, time) = Alone();
        using var cancel = new CancellationTokenSource();
        var sending = outbox.SendAsync("1|", cancel.Token);
        await cancel.CancelAsync();
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() => sending);
        var second = outbox.SendAsync("2|");
        reader.Reads(null);
        await time.SettledAsync();
        await second;
        Assert.Equal(["1", "2"], reader.Got);
    }

    [Fact]
    public async Task The_outbox_ends_when_the_browser_goes_while_something_waits()
    {
        var (reader, _, outbox, time) = Alone();
        var sent = Task.WhenAll(outbox.SendAsync("1|"), outbox.SendAsync("2|"));
        await time.SettledAsync();
        await sent;
        reader.Leave();
        await time.SettledAsync();
        await Assert.ThrowsAsync<WebSocketException>(() => outbox.SendAsync("3|"));
        Assert.Empty(reader.Got);
        Assert.Equal(["browser_outbox_ended reason=WebSocketException"], reader.Logged);
    }

    [Fact]
    public async Task What_waits_goes_out_before_the_goodbye()
    {
        var (reader, pace, outbox, time) = Alone();
        var sent = Task.WhenAll(outbox.SendAsync("1|"), outbox.SendAsync("2|"));
        await time.SettledAsync();
        await sent;
        var closing = outbox.CloseAsync((WebSocketCloseStatus)4410, "taken back");
        Assert.Same(closing, outbox.CloseAsync(WebSocketCloseStatus.NormalClosure, ""));
        await Assert.ThrowsAsync<WebSocketException>(() => outbox.SendAsync("3|"));
        Assert.Null(reader.Closed);
        reader.Reads(null);
        await outbox.StopAsync();
        Assert.Equal(["1", "2"], reader.Got);
        Assert.Equal(((WebSocketCloseStatus)4410, "taken back"), reader.Closed);
        Assert.True(pace.IsEmpty);
    }

    [Fact]
    public async Task One_that_does_not_read_is_told_goodbye_all_the_same()
    {
        var (reader, _, outbox, time) = Alone();
        var sent = outbox.SendAsync("1|");
        await time.SettledAsync();
        await sent;
        var closing = outbox.CloseAsync((WebSocketCloseStatus)4410, "taken back");
        await time.PassAsync(2 * BrowserOutbox.LastWords);
        await closing.WaitAsync(TimeSpan.FromSeconds(30));
        Assert.Equal(((WebSocketCloseStatus)4410, "taken back"), reader.Closed);
    }

    [Theory]
    [InlineData(true, 0, "1")]
    [InlineData(false, 1, "1")]
    public async Task A_screen_that_may_not_be_shown_ends_it_and_one_that_is_not_there_does_not(bool fails, int asked, string got)
    {
        var other = new Reader();
        other.Reads(null);
        var (reader, pace, outbox, time) = Alone(() => fails ? throw new InvalidOperationException("no answer") : Task.FromResult<string?>(null));
        OutboxFor(other, pace, time);
        var sent = Task.WhenAll(outbox.SendAsync("1|"), outbox.SendAsync(Frame(2, "term", WaitingFrames<string>.MaxChars + 1)));
        await time.SettledAsync();
        await sent;
        reader.Reads(null);
        await time.SettledAsync();
        Assert.Equal((fails, asked, got), (reader.Closed is not null, reader.Asked, string.Join(' ', reader.Got)));
    }

    /// <summary>The frame on its way to a browser that has gone may end as if it had arrived: nothing is sent after it.</summary>
    [Fact]
    public async Task A_browser_that_leaves_holds_up_nobody()
    {
        var (reader, pace, outbox, time) = Alone();
        var sent = Task.WhenAll(outbox.SendAsync("1|"), outbox.SendAsync(Frame(2, "term", BrowserOutbox.FarBehindChars + 1)));
        await time.PassAsync(2 * BrowserOutbox.Patience);
        Assert.False(sent.IsCompleted);
        await outbox.StopAsync();
        await sent.WaitAsync(TimeSpan.FromSeconds(30));
        Assert.True(pace.IsEmpty);
        reader.Reads(null);
        await time.SettledAsync();
        Assert.Equal(["1"], reader.Got);
        Assert.Equal(["browser_outbox_ended reason=it was stopped"], reader.Logged);
    }
}
