//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Text;
using System.Text.Json;
using Provide.Uterm.Client;
using Provide.Uterm.CtrlMsg;

namespace Provide.Uterm.Tests.Client;

/// <summary>
/// What the client asks a server for each call, and what it makes of the answer, against
/// testdata/hijackrequests_golden.json, a copy of the TypeScript corpus that
/// gen_hijackrequests_golden.py records from Python.
/// </summary>
public sealed class HijackRequestsGoldenTests
{
    /// <summary>The recorded calls, made as the recorder makes them.</summary>
    private static readonly Dictionary<string, Func<HijackClient, Task<object?>>> Calls = new()
    {
        ["acquiring a hijack"] = async c => await c.Acquire("w1"),
        ["acquiring with an owner and a lease"] = async c => await c.Acquire("w1", "ada", 30),
        ["a heartbeat"] = async c => await c.Heartbeat("w1", "h1"),
        ["a heartbeat with a lease"] = async c => await c.Heartbeat("w1", "h1", 15),
        ["sending keys"] = async c => await c.Send("w1", "h1", "ls\n"),
        ["sending keys with an expected prompt"] = async c => await c.Send("w1", "h1", "ls\n", "p1"),
        ["sending keys with an expected pattern"] = async c => await c.Send("w1", "h1", "ls\n", expectRegex: "^\\$ "),
        ["sending keys with both expectations and timings"] = async c => await c.Send("w1", "h1", "ls\n", "p1", "x", 50, 5),
        ["stepping"] = async c => await c.Step("w1", "h1"),
        ["releasing"] = async c => await c.Release("w1", "h1"),
        ["a snapshot"] = async c => await c.Snapshot("w1", "h1"),
        ["a snapshot with a wait"] = async c => await c.Snapshot("w1", "h1", 10),
        ["events"] = async c => await c.Events("w1", "h1"),
        ["events after a sequence"] = async c => await c.Events("w1", "h1", 7, 5),
        ["a screenshot"] = async c => await c.GuiScreenshotAsync("w1", "h1"),
        ["a click"] = async c => await c.GuiClickAsync("w1", "h1", 10, 20),
        ["a right click"] = async c => await c.GuiClickAsync("w1", "h1", 10, 20, "right"),
        ["typing"] = async c => await c.GuiTypeAsync("w1", "h1", "hello"),
        ["a key"] = async c => await c.GuiKeyAsync("w1", "h1", "Return"),
        ["a drag"] = async c => await c.GuiDragAsync("w1", "h1", 1, 2, 3, 4),
        ["setting the input mode"] = async c => await c.SetInputMode("w1", "hijack"),
        ["disconnecting a worker"] = async c => await c.DisconnectWorker("w1"),
        ["health"] = async c => await c.Health(),
        ["listing sessions"] = c => c.ListSessions(),
        ["one session"] = async c => await c.GetSession("sess-1"),
        ["a session snapshot"] = c => c.SessionSnapshot("sess-1"),
        ["a session's events"] = c => c.SessionEvents("sess-1"),
        ["a session's events with a limit"] = c => c.SessionEvents("sess-1", 5),
        ["setting a session's mode"] = async c => await c.SetSessionMode("sess-1", "hijack"),
        ["keys that are held for approval"] = async c => await c.Send("w1", "h1", "sudo id\n"),
        ["keys that are kept until the line is complete"] = async c => await c.Send("w1", "h1", "su"),
        ["a refusal"] = async c => await c.Step("w1", "h1"),
        ["a redirect"] = async c => await c.Step("w1", "h1"),
        ["a server fault"] = async c => await c.Step("w1", "h1"),
        ["an answer that is not json"] = async c => await c.Step("w1", "h1"),
        ["a created answer"] = async c => await c.Acquire("w1"),
        ["an answer with no content"] = async c => await c.Release("w1", "h1"),
    };

    private sealed class Server(HttpStatusCode status, string answer) : HttpMessageHandler
    {
        public string? Asked { get; private set; }

        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct)
        {
            Assert.Null(Asked);
            var body = request.Content is null ? "null" : await request.Content.ReadAsStringAsync(ct);
            Asked = $"{request.Method} {request.RequestUri!.PathAndQuery} {Canonical(body)}";
            return new HttpResponseMessage(status) { Content = new StringContent(answer, Encoding.UTF8, "application/json") };
        }
    }

    private static string Canonical(string json) => CanonicalJson.Serialize(JsonDocument.Parse(json).RootElement);

    private static string Wire(JsonElement call)
    {
        var query = call.GetProperty("params") is { ValueKind: JsonValueKind.Object } given
            ? "?" + string.Join('&', given.EnumerateObject().Select(p => $"{p.Name}={p.Value.GetRawText()}"))
            : "";
        return $"{Text(call, "method")} {Text(call, "path")}{query} {Canonical(call.GetProperty("json").GetRawText())}";
    }

    private static string Text(JsonElement row, string key) => row.GetProperty(key).GetString()!;

    [Fact]
    public async Task The_client_asks_and_reads_the_answer_as_the_reference_does()
    {
        var rows = JsonDocument.Parse(File.ReadAllText(TestData.PathTo("hijackrequests_golden.json")))
            .RootElement.GetProperty("calls").EnumerateArray().ToList();
        // This port has no previous sessions.
        var missing = rows.Select(row => Text(row, "name")).Where(name => !Calls.ContainsKey(name)).ToList();
        Assert.All(missing, name => Assert.Contains("previous session", name, StringComparison.Ordinal));
        Assert.Equal((42, 5), (rows.Count, missing.Count));

        foreach (var row in rows.Where(row => Calls.ContainsKey(Text(row, "name"))))
        {
            var name = Text(row, "name");
            var status = row.GetProperty("status").GetInt32();
            using var server = new Server(
                (HttpStatusCode)status,
                row.GetProperty("no_json").GetBoolean() ? "" : (row.TryGetProperty("served", out var served) ? served : row.GetProperty("answer")).GetRawText());
            using var client = new HijackClient("http://unused.test", httpClient: new HttpClient(server));
            object? answer = null;
            var refused = await Record.ExceptionAsync(async () => answer = await Calls[name](client)) as ApiException;

            Assert.Equal((name, Wire(Assert.Single(row.GetProperty("calls").EnumerateArray()))), (name, server.Asked));
            Assert.Equal((name, row.GetProperty("ok").GetBoolean()), (name, refused is null));
            Assert.Equal(
                (name, CanonicalJson.Serialize(row.GetProperty("answer"))),
                (name, CanonicalJson.Serialize(refused is null ? answer : refused.Body)));
            if (refused is null) continue;
            Assert.Equal((name, status), (name, refused.StatusCode));
            if (status != (int)HttpStatusCode.Accepted) continue;
            var held = Assert.IsType<InputNotTypedException>(refused);
            Assert.Equal((name, Text(row.GetProperty("answer"), "status")), (name, held.Status));
        }
    }
}
