//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using System.Text.Json.Nodes;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.DeckMux;
using Provide.Uterm.ServerAuth;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.DeckMuxServices;

/// <summary>
/// Who is present and what the others are told of it, testdata/deckmux_service_golden.json.
/// Not replayed: <c>queue</c> and the grant that brings queued keys along, for this port keeps
/// no queue of keystrokes, and <c>containers</c>, which describes objects of the reference.
/// </summary>
public sealed class DeckMuxServiceGoldenTests : IDeckMuxBroadcaster
{
    private const string Worker = "w1";
    private readonly DeckMuxPresence _service;
    private readonly JsonArray _sent = [];
    private int _minted;

    public DeckMuxServiceGoldenTests() => _service = new DeckMuxPresence(this, () => $"{++_minted:x32}");

    Task IDeckMuxBroadcaster.BroadcastAsync(string workerId, Dictionary<string, object?> msg, CancellationToken ct)
    {
        _sent.Add(new JsonObject { ["worker_id"] = workerId, ["msg"] = Wire(msg) });
        return Task.CompletedTask;
    }

    /// <summary>A message as it is written. The mark of who has control is this port's own.</summary>
    private static JsonNode Wire(Dictionary<string, object?> message)
    {
        var frame = ControlChannelCodec.EncodeControlFrame(message);
        var wire = JsonNode.Parse(frame[frame.IndexOf('{')..])!.AsObject();
        if ((string?)wire["type"] == "presence_sync")
        {
            var owner = wire["users"]!.AsArray().FirstOrDefault(user => (bool)user!["is_owner"]!);
            Assert.Equal((string?)owner?["user_id"], (string?)wire["owner_id"]);
            Assert.True(wire.Remove("owner_id"));
        }

        return wire;
    }

    private async Task<JsonNode> JoinAsync(object ws, string role, string? subject = null, string? name = null, string worker = Worker) =>
        Wire(await _service.OnBrowserConnectAsync(
            worker, ws, role, subject is null ? null : new Principal { SubjectId = subject, DisplayName = name, TenantId = "acme" }));

    private Task SayAsync(object ws, string message) => _service.HandleMessageAsync(
        Worker, ws, ControlChannelCodec.JsonElementToDictionary(JsonDocument.Parse(message).RootElement));

    /// <summary>What was sent since this was last asked.</summary>
    private JsonNode Sent()
    {
        var sent = _sent.DeepClone();
        _sent.Clear();
        return sent;
    }

    private string? Owner() => _service.GetStore(Worker)!.GetOwner()?.UserId;

    private static void Same(JsonElement scenario, string key, JsonNode? actual)
    {
        var expected = JsonNode.Parse(scenario.GetProperty(key).GetRawText());
        Assert.True(JsonNode.DeepEquals(expected, actual), $"{key}: expected {expected?.ToJsonString()}, got {actual?.ToJsonString()}");
    }

    private static JsonElement Scenario(string name) => Golden("deckmux_service_golden.json", name);

    [Fact]
    public async Task Joining()
    {
        var row = Scenario("joining");
        var (first, second) = (new object(), new object());
        Same(row, "first_sync", await JoinAsync(first, "operator"));
        Same(row, "broadcast_after_first", Sent());
        Same(row, "second_sync", await JoinAsync(second, "viewer"));
        Same(row, "broadcast_after_second", Sent());
        await _service.OnBrowserDisconnectAsync(Worker, second);
        Same(row, "broadcast_after_leave", Sent());
        await _service.OnBrowserDisconnectAsync(Worker, second);
        Same(row, "broadcast_after_leaving_twice", Sent());
    }

    [Fact]
    public async Task Identity()
    {
        var row = Scenario("identity");
        Same(row, "anonymous", await JoinAsync(new object(), "viewer"));
        Same(row, "named", await JoinAsync(new object(), "viewer", "sre:alice", "Alice", "w2"));
        Same(row, "unnamed_principal", await JoinAsync(new object(), "viewer", "sre:bob", worker: "w3"));
        Same(row, "blank_display_name", await JoinAsync(new object(), "viewer", "sre:carol", "", "w4"));
    }

    [Fact]
    public async Task Stable_identity()
    {
        var row = Scenario("stable_identity");
        var stable = new object();
        Same(row, "first", await JoinAsync(stable, "viewer"));
        await _service.OnBrowserDisconnectAsync(Worker, stable);
        Same(row, "again", await JoinAsync(stable, "viewer"));
    }

    [Fact]
    public async Task Updates()
    {
        var row = Scenario("updates");
        var ws = new object();
        await JoinAsync(ws, "operator");
        await SayAsync(ws, """{"type":"presence_update","scroll_line":5,"typing":true}""");
        Same(row, "broadcast_on_update", Sent());
        await SayAsync(ws, """{"type":"presence_update","scroll_line":99,"pin":{"a":"LONG"}}""".Replace("LONG", new string('x', 4000)));
        Same(row, "broadcast_on_oversized_pin", Sent());
        await SayAsync(ws, """{"type":"presence_update","nonsense":1}""");
        Same(row, "broadcast_on_unknown_field", Sent());
        await SayAsync(new object(), """{"type":"presence_update","scroll_line":1}""");
        Same(row, "broadcast_from_a_stranger", Sent());
        await SayAsync(ws, """{"type":"nonsense"}""");
        Same(row, "broadcast_on_unknown_type", Sent());
        Assert.True(_service.GetStore(Worker)!.TryGet($"{1:x32}", out var user));
        Same(row, "state_after_oversized_pin", Wire(user!.ToDict()));
    }

    [Fact]
    public async Task Control()
    {
        var row = Scenario("control");
        const string request = """{"type":"control_request"}""";
        var (first, second) = (new object(), new object());
        await JoinAsync(first, "operator");
        await JoinAsync(second, "viewer");
        Sent();
        await SayAsync(first, request);
        Same(row, "broadcast_on_grant", Sent());
        Same(row, "owner_after_grant", Owner());
        await SayAsync(second, request);
        Same(row, "broadcast_on_refusal", Sent());
        Same(row, "owner_after_refusal", Owner());
        await SayAsync(first, request);
        Same(row, "broadcast_on_release", Sent());
        Same(row, "owner_after_release", Owner());
    }

    [Fact]
    public async Task Guards()
    {
        var row = Scenario("guards");
        var second = new object();
        await JoinAsync(new object(), "operator");
        await JoinAsync(second, "viewer");
        Sent();
        await SayAsync(second, """{"type":"presence_update","is_owner":true}""");
        Same(row, "broadcast_on_claimed_ownership", Sent());
        Same(row, "owner_after_claim", Owner());
        await SayAsync(second, """{"type":"presence_update","color":"#000000","name":"Administrator"}""");
        Same(row, "broadcast_on_claimed_identity", Sent());
        await SayAsync(second, """{"type":"presence_update","queued_keys":"rm -rf /"}""");
        Same(row, "broadcast_on_claimed_queue", Sent());
        await SayAsync(second, """{"type":"presence_update","selection":{"start":{"row":1,"col":2},"end":{"row":3,"col":4}}}""");
        Same(row, "broadcast_on_selection", Sent());
    }

    [Fact]
    public async Task Colors()
    {
        var colors = Scenario("colors").GetProperty("colors").EnumerateArray().Select(color => color.GetString()).ToList();
        JsonNode last = new JsonObject();
        foreach (var _ in colors) last = await JoinAsync(new object(), "viewer");
        Assert.Equal(12, colors.Count);
        Assert.Equal(colors, last["users"]!.AsArray().Select(user => (string?)user!["color"]));
    }

    /// <summary>However long somebody only watches, they are there.</summary>
    [Fact]
    public async Task Idle()
    {
        await JoinAsync(new object(), "viewer");
        Same(Scenario("idle"), "joiner_sync", await JoinAsync(new object(), "viewer"));
    }

    [Fact]
    public async Task Tabs()
    {
        var row = Scenario("tabs");
        const string alice = "sre:alice";
        var (first, second) = (new object(), new object());
        await JoinAsync(new object(), "viewer");
        await JoinAsync(first, "viewer", alice, "Alice");
        await SayAsync(first, """{"type":"control_request"}""");
        await SayAsync(first, """{"type":"presence_update","scroll_line":7}""");
        Sent();
        Same(row, "second_sync", await JoinAsync(second, "operator", alice, "Alice"));
        Same(row, "broadcast_after_second", Sent());
        foreach (var (name, tab) in new[] { ("never_joined", new object()), ("first", first), ("first_again", first), ("second", second) })
        {
            await _service.OnBrowserDisconnectAsync(Worker, tab);
            var closed = row.GetProperty("closed").GetProperty(name);
            Same(closed, "broadcast", Sent());
            var users = _service.GetStore(Worker)!.GetSyncPayload();
            Same(closed, "users", new JsonArray([.. Wire(users)["users"]!.AsArray().Select(user => (JsonNode?)(string?)user!["user_id"])]));
        }
    }

    [Fact]
    public async Task Last_one_out()
    {
        var row = Scenario("last_one_out");
        const string alice = "sre:alice";
        var (first, again) = (new object(), new object());
        await JoinAsync(first, "viewer", alice, "Alice");
        await SayAsync(first, """{"type":"queued_input","keys":"ls"}""");
        Sent();
        await _service.OnBrowserDisconnectAsync(Worker, first);
        Same(row, "broadcast_on_leave", Sent());
        Assert.Equal(0, row.GetProperty("kept").GetArrayLength());
        Assert.Null(_service.GetStore(Worker));
        Same(row, "sync_again", await JoinAsync(again, "viewer", alice, "Alice"));
        await SayAsync(again, """{"type":"control_request"}""");
        Same(row, "broadcast_on_grant", Sent());
    }
}
