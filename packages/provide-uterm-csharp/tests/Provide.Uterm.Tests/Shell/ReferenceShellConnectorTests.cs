//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using System.Text.Json.Nodes;
using Provide.Uterm.Connectors;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Shell;

/// <summary>The connector <c>shell</c>, which starts no program and reaches nothing, testdata/connectors_golden.json.</summary>
public sealed class ReferenceShellConnectorTests
{
    private const string Corpus = "connectors_golden.json";

    private static ReferenceShellConnector Connector(Dictionary<string, object?>? config = null) =>
        new(Golden(Corpus, "session_id").GetString()!, Golden(Corpus, "display_name").GetString()!, config ?? []);

    /// <summary>Frames as the corpus has them, without the time.</summary>
    private static JsonNode Stable(object frames)
    {
        var node = JsonSerializer.SerializeToNode(frames)!;
        foreach (var frame in node is JsonArray many ? many.Select(one => one!.AsObject()) : [node.AsObject()]) frame["ts"] = "<ts>";
        return node;
    }

    private static void Same(string name, JsonElement expected, JsonNode? actual) => Assert.True(
        JsonNode.DeepEquals(JsonNode.Parse(expected.GetRawText()), actual), $"{name}: expected {expected.GetRawText()}, got {actual?.ToJsonString()}");

    [Fact]
    public async Task It_answers_a_conversation_as_the_reference_does()
    {
        var connector = Connector();
        await connector.OpenAsync(default);
        foreach (var step in Rows(Corpus, "script", 22))
        {
            var (name, payload) = (Text(step, "name")!, Text(step, "payload")!);
            var frames = Text(step, "kind") == "input"
                ? await connector.AnswerInputAsync(payload, CancellationToken.None)
                : connector.HandleControl(payload);
            Same(name, step.GetProperty("messages"), Stable(frames));
            Assert.Equal((name, Text(step, "analysis"), step.GetProperty("connected").GetBoolean()), (name, connector.GetAnalysis(), connector.IsConnected()));
        }
    }

    [Fact]
    public async Task It_begins_and_ends_as_the_reference_does()
    {
        var row = Golden(Corpus, "lifecycle");
        var connector = Connector();
        Assert.Equal(row.GetProperty("connected_before_start").GetBoolean(), connector.IsConnected());
        await connector.OpenAsync(default);
        Assert.Equal(row.GetProperty("connected_after_start").GetBoolean(), connector.IsConnected());
        await connector.EndAsync();
        Assert.Equal(row.GetProperty("connected_after_stop").GetBoolean(), connector.IsConnected());
        Same("initial_snapshot", row.GetProperty("initial_snapshot"), Stable(connector.GetSnapshot()));
        Assert.Equal(Text(row, "initial_analysis"), connector.GetAnalysis());
        Same("cleared", row.GetProperty("cleared"), Stable(connector.ClearScreen()));
        Same("set_mode_hijack", row.GetProperty("set_mode_hijack"), Stable(connector.SetMode("hijack")));
        Assert.Equal(Text(row, "set_mode_invalid"), Assert.Throws<ArgumentException>(() => connector.SetMode("sideways")).Message);
    }

    [Fact]
    public void It_refuses_a_setting_it_does_not_know()
    {
        var row = Golden(Corpus, "config");
        Assert.Equal(Text(row, "unknown_key"), Assert.Throws<ArgumentException>(() => Connector(new() { ["host"] = "x" })).Message);
        Assert.Equal(Text(row, "several_unknown_keys"), Assert.Throws<ArgumentException>(() => Connector(new() { ["zeta"] = 1, ["alpha"] = 2 })).Message);
        Assert.Equal(Text(row, "input_mode_default"), Connector().InputMode);
        Assert.Equal(Text(row, "input_mode_hijack"), Connector(new() { ["input_mode"] = "hijack" }).InputMode);
    }

    /// <summary>What an operator types into a session of this kind is said back to them, and is no command of ushell.</summary>
    [Fact]
    public async Task A_hosted_shell_knows_no_command_of_ushell()
    {
        await using var server = await C100Server.StartAsync(new() { Configure = config => (config.Sessions[^1].InputMode, config.Sessions[^1].AutoStart) = ("hijack", true) });
        using var http = server.Http(server.AdminToken);
        var (_, lease) = await SendAsync(http, "POST", $"/worker/{C100Server.Session}/hijack/acquire", "{}");
        var (sent, _) = await SendAsync(http, "POST", $"/worker/{C100Server.Session}/hijack/{Text(lease, "hijack_id")}/send", """{"keys": "help\r"}""");
        Assert.Equal(200, sent);
        var (_, shown) = await SendAsync(http, "GET", $"/api/sessions/{C100Server.Session}/snapshot", null);
        Assert.Contains("session: received \"help\"", Text(shown, "screen"), StringComparison.Ordinal);
        var (_, analysis) = await SendAsync(http, "POST", $"/api/sessions/{C100Server.Session}/analyze", "{}");
        Assert.StartsWith("[interactive shell analysis", Text(analysis, "analysis"), StringComparison.Ordinal);
    }

    [Fact]
    public async Task A_shell_whose_configuration_is_none_stays_stopped_and_says_why()
    {
        await using var server = await C100Server.StartAsync(new() { Configure = config => config.Sessions[^1].ConnectorConfig = new() { ["host"] = "x" } });
        using var http = server.Http(server.AdminToken);
        var (status, session) = await SendAsync(http, "POST", $"/api/sessions/{C100Server.Session}/restart", "{}");
        Assert.Equal((200, "stopped", false), (status, Text(session, "lifecycle_state"), session.GetProperty("connected").GetBoolean()));
        Assert.Equal("unknown shell connector_config keys: ['host']", Text(session, "last_error"));
    }
}
