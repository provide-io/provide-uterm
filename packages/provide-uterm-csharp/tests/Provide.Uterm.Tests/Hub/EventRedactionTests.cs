//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.Hub;

/// <summary>
/// What the hub keeps of a session's events: every screen is one of them, and the
/// content of all is redacted by the server's own rules before it is stored, so no
/// reader of the ring or the bus gets a secret that the terminal printed.
/// </summary>
public sealed class EventRedactionTests
{
    private const string Password = "password=hunter22"; // pragma: allowlist secret
    private const string Hidden = "[PASSWORD_REDACTED]";

    private static (TermHub Hub, RecordingWorker Worker) Attached(int maxEventData = 0)
    {
        var hub = new TermHub(new TermHubConfig { MaxEventDataChars = maxEventData });
        var worker = new RecordingWorker();
        hub.Conn.RegisterWorker("w1", worker);
        return (hub, worker);
    }

    private static Dictionary<string, object?> Map(params (string Key, object? Value)[] entries) =>
        entries.ToDictionary(e => e.Key, e => e.Value);

    private static Dictionary<string, object?> Data(Dictionary<string, object?> evt) =>
        Assert.IsType<Dictionary<string, object?>>(evt["data"]);

    [Fact]
    public void Terminal_output_is_redacted_before_it_is_cut_to_length()
    {
        // Cut first, the end of the password would be past the cut and the rest kept.
        var (hub, worker) = Attached(maxEventData: 256);
        var printed = new string('x', 240) + " " + Password;

        Assert.True(hub.Conn.TryAppendWorkerEvent("w1", worker, "term", Map(("data", printed))));

        var kept = (string)Data(Assert.Single(hub.Router.GetRecentEvents("w1", 10)))["data"]!;
        Assert.Equal((new string('x', 240) + " " + Hidden)[..256], kept);
    }

    [Theory]
    [InlineData("analysis", "formatted")]
    [InlineData("annotation", "description")]
    [InlineData("snapshot", "raw_tail")]
    public void Every_event_that_carries_content_is_redacted(string type, string field)
    {
        var (hub, _) = Attached();

        var data = Data(hub.Router.AppendEvent("w1", type, Map((field, Password), ("level", 2))));

        Assert.Equal((Hidden, 2), (data[field], data["level"]));
    }

    [Fact]
    public void What_is_nested_in_an_analysis_or_a_prompt_is_redacted_too()
    {
        var (hub, _) = Attached();

        var raw = Data(hub.Router.AppendEvent("w1", "analysis", Map(("raw", Map(("found", new List<object?> { Password }))))))["raw"];
        var prompt = Data(hub.Router.AppendEvent("w1", "snapshot", Map(("prompt_detected", Map(("matched", Password))))))["prompt_detected"];

        Assert.Equal(new List<object?> { Hidden }, ((Dictionary<string, object?>)raw!)["found"]);
        Assert.Equal(Hidden, ((Dictionary<string, object?>)prompt!)["matched"]);
    }

    /// <summary>Whatever a value under a credential's name looks like, it is masked, as in a recording.</summary>
    [Fact]
    public void An_annotation_hides_what_its_field_names_call_a_secret()
    {
        var (hub, _) = Attached();

        var data = Data(hub.Router.AppendEvent("w1", "annotation", Map(("api_key", "abc")))); // pragma: allowlist secret

        Assert.Equal("[SECRET_REDACTED]", data["api_key"]);
    }

    [Fact]
    public void Other_events_and_output_that_is_no_text_are_kept_as_they_are()
    {
        var (hub, _) = Attached();

        Assert.Equal(Password, Data(hub.Router.AppendEvent("w1", "input_send", Map(("keys", Password))))["keys"]);
        Assert.Equal(42, Data(hub.Router.AppendEvent("w1", "term", Map(("data", 42))))["data"]);
        Assert.Empty(Data(hub.Router.AppendEvent("w1", "term", null)));
    }

    /// <summary>A reader that filters by a pattern matches the screen, so the screens have to be among the events.</summary>
    [Fact]
    public void A_screen_is_kept_as_it_is_and_recorded_as_an_event_without_its_secrets()
    {
        var (hub, worker) = Attached();
        var (watch, _) = hub.EventBus.Watch("w1", pattern: "login");

        var committed = hub.Conn.CommitSnapshot("w1", worker, Map(
            ("type", "snapshot"),
            ("screen", "login " + Password),
            ("prompt_detected", Map(("prompt_id", "login")))));

        Assert.Equal(("login " + Password, 1), (committed!["screen"], committed["event_seq"]));
        Assert.Equal(committed, hub.Router.GetLastSnapshot("w1"));
        var evt = Assert.Single(hub.Router.GetRecentEvents("w1", 10));
        Assert.Equal((1, "snapshot"), (evt["seq"], evt["type"]));
        var data = Data(evt);
        Assert.Equal(
            ("snapshot", "login " + Hidden, "login", 1),
            (data["type"], data["screen"], data["prompt_id"], data["event_seq"]));
        Assert.True(watch.Channel.Reader.TryRead(out var seen));
        Assert.Equal(1, seen!["seq"]);
    }

    [Fact]
    public void A_screen_without_a_type_or_a_prompt_is_a_screen_all_the_same()
    {
        var (hub, worker) = Attached();

        hub.Conn.CommitSnapshot("w1", worker, Map(("screen", "$ "), ("prompt_detected", Map(("prompt_id", "")))));

        var data = Data(Assert.Single(hub.Router.GetRecentEvents("w1", 10)));
        Assert.Equal(("snapshot", (object?)null), (data["type"], data["prompt_id"]));
    }

    [Fact]
    public void A_screen_of_a_worker_that_was_replaced_is_refused()
    {
        var (hub, worker) = Attached();
        hub.Conn.RegisterWorker("w1", new RecordingWorker());

        Assert.Null(hub.Conn.CommitSnapshot("w1", worker, Map(("screen", "stale"))));
        Assert.Null(hub.Conn.CommitSnapshot("missing", worker, Map(("screen", "stale"))));

        Assert.Null(hub.Router.GetLastSnapshot("w1"));
        Assert.Empty(hub.Router.GetRecentEvents("w1", 10));
    }

    /// <summary>A fan-out compares what its members really printed; two passwords are not the same output.</summary>
    [Fact]
    public async Task A_fan_out_reads_the_output_as_it_was_printed()
    {
        var (hub, worker) = Attached(maxEventData: 256);
        await using var output = UtermServer.FanoutHubFor(hub).SubscribeOutput("w1");
        var printed = new string('x', 300) + " " + Password;

        hub.Conn.TryAppendWorkerEvent("w1", worker, "term", Map(("data", printed)));
        hub.Conn.CommitSnapshot("w1", worker, Map(("screen", Password)));

        Assert.Equal(("term", printed), await ReadAsync(output));
        Assert.Equal(("snapshot", Password), await ReadAsync(output));
    }

    private static async Task<(string, string)> ReadAsync(Provide.Uterm.Fanout.IFanoutOutputSubscription output)
    {
        var read = await output.ReadAsync(CancellationToken.None);
        return (read!.Type, read.Text);
    }
}
