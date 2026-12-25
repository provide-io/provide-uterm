//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Text;
using System.Text.Json;
using Provide.Uterm.Client;
using Provide.Uterm.CtrlMsg;
using Provide.Uterm.Screen;
using Provide.Uterm.Server;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// The MCP tools this port serves, and the guards in front of them, against the
/// mcp*_golden.json copies of the TypeScript corpora recorded from Python. This
/// port has the six hijack tools and no session_*, gui_* or server tool.
/// </summary>
public sealed class McpToolGoldenTests
{
    private static readonly string[] Tools =
        ["hijack_begin", "hijack_heartbeat", "hijack_read", "hijack_send", "hijack_step", "hijack_release"];

    private static JsonElement Golden(string file) =>
        JsonDocument.Parse(File.ReadAllText(TestData.PathTo(file))).RootElement;

    private static List<JsonElement> Rows(string file, string section, int count)
    {
        var rows = Golden(file).GetProperty(section).EnumerateArray().ToList();
        Assert.Equal(count, rows.Count);
        return rows;
    }

    private static string Name(JsonElement row) => row.GetProperty("name").GetString()!;

    /// <summary>
    /// Compares a refusal with the recorded one. What a regex engine says about a
    /// pattern it cannot parse is its own prose, so only the lead-in is held.
    /// </summary>
    private static void AssertRefusal(string name, JsonElement expected, Dictionary<string, object?>? actual)
    {
        const string engine = "invalid pattern: ";
        if (expected.ValueKind == JsonValueKind.Null || actual is null)
        {
            Assert.Equal((name, expected.ValueKind == JsonValueKind.Null), (name, actual is null));
            return;
        }

        var detail = expected.GetProperty("detail").GetString()!;
        Assert.Equal((name, false), (name, actual["success"]));
        Assert.Equal((name, expected.GetProperty("error").GetString()), (name, actual["error"]));
        if (detail.StartsWith(engine, StringComparison.Ordinal))
        {
            Assert.StartsWith(engine, (string)actual["detail"]!, StringComparison.Ordinal);
        }
        else
        {
            Assert.Equal((name, detail), (name, actual["detail"]));
        }
    }

    [Fact]
    public void Patterns_are_refused_as_the_reference_refuses_them()
    {
        Assert.Equal(McpGuards.MaxPatternLength, Golden("mcpguards_golden.json").GetProperty("max_pattern_length").GetInt32());
        Assert.Equal(McpGuards.MaxPatternLength, Golden("mcppolicy_golden.json").GetProperty("max_user_pattern_len").GetInt32());
        foreach (var row in Rows("mcpguards_golden.json", "catastrophic", 50))
        {
            Assert.Equal(
                (Name(row), row.GetProperty("refused").GetBoolean()),
                (Name(row), McpGuards.HasCatastrophicConstruct(row.GetProperty("pattern").GetString()!)));
        }

        foreach (var row in Rows("mcpguards_golden.json", "pattern_rejections", 12)
                     .Concat(Rows("mcppolicy_golden.json", "patterns", 9)))
        {
            AssertRefusal(
                Name(row), row.GetProperty("rejection"), McpGuards.RejectBadPattern(row.GetProperty("pattern").GetString()));
        }
    }

    [Fact]
    public void Ids_are_refused_as_the_reference_refuses_them()
    {
        foreach (var row in Rows("mcpguards_golden.json", "ids", 17))
        {
            AssertRefusal(Name(row), row.GetProperty("rejection"), McpGuards.RejectBadIds(
                (row.GetProperty("value").GetString()!, row.GetProperty("kind").GetString()!)));
        }

        foreach (var row in Rows("mcppolicy_golden.json", "ids", 8))
        {
            AssertRefusal(Name(row), row.GetProperty("rejection"), McpGuards.RejectBadIds(
                (row.GetProperty("id").GetString()!, "session_id")));
        }

        foreach (var row in Rows("mcpguards_golden.json", "id_pairs", 5))
        {
            var pairs = row.GetProperty("pairs").EnumerateArray().Select(p => (p[0].GetString()!, p[1].GetString()!));
            AssertRefusal(Name(row), row.GetProperty("rejection"), McpGuards.RejectBadIds([.. pairs]));
        }
    }

    [Theory]
    [InlineData("it's", "\"it's\"")]
    [InlineData("'\"", "'\\'\"'")]
    [InlineData("\t\r\\", "'\\t\\r\\\\'")]
    [InlineData("\u007f\u202e \u2003", "'\\x7f\\u202e \\u2003'")]
    [InlineData("\U000e0001\U0001f600", "'\\U000e0001\U0001f600'")]
    public void A_refused_id_is_shown_as_repr_shows_it(string text, string expected) =>
        Assert.Equal(expected, PyText.PyRepr(text));

    [Fact]
    public void Snapshots_are_shaped_as_the_reference_shapes_them()
    {
        foreach (var row in Rows("mcptools_golden.json", "snapshots", 17))
        {
            var snapshot = JsonElementTo(row.GetProperty("snapshot"));
            var tail = row.GetProperty("tail_lines");
            var cleaned = McpGuards.CleanSnapshot(
                snapshot,
                row.GetProperty("output").GetString()!,
                tail.ValueKind == JsonValueKind.Null ? null : tail.GetInt32());
            Assert.Equal(
                (Name(row), CanonicalJson.Serialize(row.GetProperty("cleaned"))),
                (Name(row), CanonicalJson.Serialize(cleaned)));
        }
    }

    private static Dictionary<string, object?> JsonElementTo(JsonElement map) =>
        Provide.Uterm.ControlChannel.ControlChannelCodec.JsonElementToDictionary(map);

    /// <summary>A server that gives every request one answer and keeps what it was asked.</summary>
    private sealed class Answer(HttpStatusCode status, string body) : HttpMessageHandler
    {
        public List<string> Asked { get; } = [];

        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct)
        {
            var sent = request.Content is null ? "" : await request.Content.ReadAsStringAsync(ct);
            Asked.Add($"{request.Method} {request.RequestUri!.PathAndQuery} {(sent.Length == 0 ? "" : Canonical(sent))}".TrimEnd());
            return new HttpResponseMessage(status)
            {
                Content = new StringContent(body, Encoding.UTF8, "application/json"),
            };
        }
    }

    private static string Canonical(string json) => CanonicalJson.Serialize(JsonDocument.Parse(json).RootElement);

    /// <summary>The request a recorded client call is on the wire.</summary>
    private static string Wire(JsonElement call)
    {
        string Raw(string key) => call.GetProperty(key).GetRawText();
        string Body(params string[] keys) => Canonical("{" + string.Join(
            ',', keys.Where(k => call.GetProperty(k).ValueKind != JsonValueKind.Null).Select(k => $"\"{k}\":{Raw(k)}")) + "}");
        var worker = "/worker/" + call.GetProperty("worker_id").GetString() + "/hijack/";
        var lease = call.TryGetProperty("hijack_id", out var id) ? worker + id.GetString() : worker;
        return call.GetProperty("method").GetString() switch
        {
            "acquire" => $"POST {worker}acquire {Body("owner", "lease_s")}",
            "heartbeat" => $"POST {lease}/heartbeat {Body("lease_s")}",
            "snapshot" => $"GET {lease}/snapshot?wait_ms={Raw("wait_ms")}",
            "events" => $"GET {lease}/events?after_seq={Raw("after_seq")}&limit={Raw("limit")}",
            "send" => $"POST {lease}/send "
                + Body("keys", "expect_prompt_id", "expect_regex", "timeout_ms", "poll_interval_ms"),
            "step" => $"POST {lease}/step " + """{"steps":1}""",
            _ => $"POST {lease}/release",
        };
    }

    private static async Task<(JsonElement Result, bool IsError)> CallAsync(HttpClient http, string tool, JsonElement args)
    {
        var target = new McpToolsTarget(new HijackClient("http://unused.test", httpClient: http));
        var answer = JsonSerializer.SerializeToElement(await target.CallTool(tool, args, CancellationToken.None));
        var text = answer.GetProperty("content")[0].GetProperty("text").GetString()!;
        return (JsonDocument.Parse(text).RootElement, answer.TryGetProperty("isError", out _));
    }

    /// <summary>What the client's answer was on the wire: keys that are taken and not typed are a 202.</summary>
    private static HttpStatusCode Status(JsonElement row) =>
        row.GetProperty("ok").GetBoolean() ? HttpStatusCode.OK
        : row.GetProperty("data").TryGetProperty("ok", out _) ? HttpStatusCode.Accepted : HttpStatusCode.Conflict;

    /// <summary>What the client asks for each call it has, and which answers it takes for a success.</summary>
    [Fact]
    public async Task The_client_asks_as_the_reference_does_and_takes_no_held_keys_for_typed()
    {
        var calls = new Dictionary<string, Func<HijackClient, JsonElement, Task>>
        {
            ["acquire"] = (c, b) => c.Acquire("w1", b.GetProperty("owner").GetString()!, b.GetProperty("lease_s").GetInt32()),
            ["heartbeat"] = (c, b) => c.Heartbeat("w1", "h1", b.GetProperty("lease_s").GetInt32()),
            ["send"] = (c, b) => c.Send(
                "w1", "h1", b.GetProperty("keys").GetString()!,
                b.TryGetProperty("expect_prompt_id", out var id) ? id.GetString() : null,
                b.TryGetProperty("expect_regex", out var regex) ? regex.GetString() : null,
                b.GetProperty("timeout_ms").GetInt32(), b.GetProperty("poll_interval_ms").GetInt32()),
        };
        var replayed = 0;
        foreach (var row in Rows("hijackrequests_golden.json", "calls", 41))
        {
            var call = row.GetProperty("calls")[0];
            var path = call.GetProperty("path").GetString()!;
            if (!calls.TryGetValue(path[(path.LastIndexOf('/') + 1)..], out var ask)) continue;
            var server = new Answer((HttpStatusCode)row.GetProperty("status").GetInt32(), row.GetProperty("answer").GetRawText());
            using var client = new HijackClient("http://unused.test", httpClient: new HttpClient(server));
            var refused = await Record.ExceptionAsync(() => ask(client, call.GetProperty("json")));
            Assert.Equal((Name(row), $"POST {path} {Canonical(call.GetProperty("json").GetRawText())}"), (Name(row), Assert.Single(server.Asked)));
            Assert.Equal((Name(row), row.GetProperty("ok").GetBoolean()), (Name(row), refused is null));
            if (refused is not null)
            {
                var held = Assert.IsType<InputNotTypedException>(refused);
                Assert.Equal((202, row.GetProperty("answer").GetProperty("status").GetString()), (held.StatusCode, held.Status));
            }

            replayed++;
        }

        Assert.Equal(11, replayed);
    }

    /// <summary>A status nobody has heard of is no success either.</summary>
    [Fact]
    public async Task Keys_that_were_not_typed_for_an_unknown_reason_are_a_failure()
    {
        using var http = new HttpClient(new Answer(HttpStatusCode.Accepted, """{"ok":false}"""));
        var args = JsonDocument.Parse("""{"worker_id":"w","hijack_id":"h","keys":"x"}""").RootElement;
        var (result, isError) = await CallAsync(http, "hijack_send", args);
        Assert.Equal((true, """{"ok":false,"success":false}"""), (isError, CanonicalJson.Serialize(result)));
    }

    [Fact]
    public async Task Hijack_tools_ask_and_answer_as_the_reference_does()
    {
        var rows = Rows("mcphijacktools_golden.json", "cases", 57)
            .Where(row => Tools.Contains(row.GetProperty("tool").GetString())).ToList();
        Assert.Equal(44, rows.Count);
        foreach (var row in rows)
        {
            var name = Name(row);
            var server = new Answer(Status(row), row.GetProperty("data").GetRawText());
            using var http = new HttpClient(server);
            var (result, isError) = await CallAsync(http, row.GetProperty("tool").GetString()!, row.GetProperty("args"));
            var expected = row.GetProperty("result");
            Assert.True(JsonElement.DeepEquals(expected, result), $"{name}: {expected} but {result}");
            Assert.Equal((name, !expected.GetProperty("success").GetBoolean()), (name, isError));
            Assert.Equal(
                (name, string.Join('\n', row.GetProperty("calls").EnumerateArray().Select(Wire))),
                (name, string.Join('\n', server.Asked)));
        }
    }

    [Fact]
    public async Task An_answer_that_is_not_json_is_passed_on_as_it_is()
    {
        using var http = new HttpClient(new Answer(HttpStatusCode.Conflict, "busy"));
        var args = JsonDocument.Parse("""{"worker_id":"w-1","owner":null}""").RootElement;
        var (result, isError) = await CallAsync(http, "hijack_begin", args);
        Assert.True(isError);
        Assert.Equal("""{"raw":"busy","success":false}""", CanonicalJson.Serialize(result));

        using var silent = new HttpClient(new Answer(HttpStatusCode.Conflict, ""));
        Assert.Equal(
            """{"raw":"","success":false}""",
            CanonicalJson.Serialize((await CallAsync(silent, "hijack_begin", args)).Result));
    }
}
