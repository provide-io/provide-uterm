//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using Provide.Uterm.Annotation;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;
using Provide.Uterm.Recording;
using Provide.Uterm.Redaction;
using Provide.Uterm.Server;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// What the recording of a hosted session holds, against the corpus that
/// gen_session_recording_golden.py records from Python's runtime, and what the
/// server writes of a session it hosts.
/// </summary>
public sealed partial class SessionRecorderTests
{
    [GeneratedRegex(@"\\u[0-9A-F]{4}")]
    private static partial Regex Escapes();

    private static C100Server.Options Recording(IRecordingStore? store = null, Action<UtermServerConfig>? configure = null) => new()
    {
        Configure = configure,
        Deps = (cfg, hub) => C100Server.Default(cfg, hub, recording: store ?? new InMemoryStore()),
    };

    private static readonly JsonElement Golden =
        JsonDocument.Parse(File.ReadAllText(TestData.PathTo("session_recording_golden.json"))).RootElement;

    public static TheoryData<string> Recordings() => [.. Golden.GetProperty("recorded").EnumerateObject().Select(r => r.Name)];

    [Theory]
    [MemberData(nameof(Recordings))]
    public void A_recording_holds_what_pythons_does(string name)
    {
        var script = name switch
        {
            "annotated" => Golden.GetProperty("annotated_script"),
            _ when name.StartsWith("dedupe_", StringComparison.Ordinal) => Golden.GetProperty("dedupe_scripts").GetProperty(name["dedupe_".Length..]),
            _ => Golden.GetProperty("script"),
        };
        var rules = script.Equals(Golden.GetProperty("script")) || Golden.GetProperty("configs").TryGetProperty(name, out _)
            ? new PatternDetector([])
            : new PatternDetector();
        var recorder = new SessionRecorder(
            Golden.GetProperty("session_id").GetString()!,
            new ManualClock(),
            () => true,
            name == "wire",
            name == "unredacted" ? null : new StreamRedactor(RedactionDefaults.DefaultRules()).Redact,
            new SessionAnnotator(rules, () => true),
            _ => Task.CompletedTask);

        var entries = new List<Event>();
        foreach (var step in script.EnumerateArray())
        {
            var value = step[step.GetArrayLength() - 1];
            switch (step[0].GetString())
            {
                case "event":
                    recorder.Started(entries);
                    break;
                case "wire_recv":
                    recorder.Received(value.GetString()!, entries);
                    break;
                case "send":
                    recorder.Typed(value.GetString()!, entries);
                    break;
                case "control_recv":
                    recorder.Commanded(Frame(value), entries);
                    break;
                default:
                    recorder.Sent(value.GetProperty("type").GetString()!, Frame(value), entries);
                    break;
            }
        }

        var expected = Golden.GetProperty("recorded").GetProperty(name).EnumerateArray()
            .Where(entry => entry.GetProperty("event").GetString() is not ("log_start" or "log_stop")).ToList();
        Assert.NotEmpty(expected);
        Assert.Equal(expected.Count, entries.Count);
        foreach (var (wanted, entry) in expected.Zip(entries))
        {
            Assert.True(entry.Remove("ts"));
            if (entry["data"] is Dictionary<string, object?> data && data.GetValueOrDefault("text") is string text)
            {
                // The same JSON: this port writes the hexadecimal digits of an escape in capitals.
                text = Escapes().Replace(text, escape => escape.Value.ToLowerInvariant());
                data["text"] = text;
                data["bytes_b64"] = Convert.ToBase64String(Encoding.UTF8.GetBytes(text));
            }

            var actual = JsonSerializer.SerializeToElement(entry);
            Assert.True(JsonElement.DeepEquals(wanted, actual), $"{wanted}\n{actual}");
        }
    }

    private static Dictionary<string, object?> Frame(JsonElement frame) =>
        new ControlFrameDecoder().Feed($"\x10\x02{Encoding.UTF8.GetByteCount(frame.GetRawText()):x8}:{frame.GetRawText()}")
            .OfType<ControlChunk>().Single().Control;

    private static async Task<List<JsonElement>> RecordedAsync(HttpClient http, string id) =>
        [.. (await C100Server.ReadJsonAsync(await http.GetAsync($"/api/sessions/{id}/recording/entries?limit=500"))).EnumerateArray()];

    private static async Task<string> ConnectAsync(HttpClient http, bool recorded = true) =>
        (await C100Server.ReadJsonAsync(await http.PostAsync(
            "/api/connect", C100Server.Json(new { connector_type = "shell", recording_enabled = recorded }))))
        .GetProperty("session_id").GetString()!;

    private static Task TypeAsync(C100Server server, string id, string keys) =>
        server.Hub.Registry.Get(id)!.WorkerWs!.SendTextAsync(keys);

    [Fact]
    public async Task A_recorded_session_keeps_its_screens_and_what_was_typed()
    {
        await using var server = await C100Server.StartAsync(Recording());
        using var http = server.Http(server.AdminToken);
        var id = await ConnectAsync(http);
        await TypeAsync(server, id, "hello");

        var entries = await RecordedAsync(http, id);
        Assert.Equal("log_start", entries[0].GetProperty("event").GetString());
        Assert.Equal("runtime_started", entries[1].GetProperty("event").GetString());
        Assert.Contains(entries, entry => entry.GetProperty("event").GetString() == "read" && entry.GetProperty("data").GetProperty("screen").GetString()!.Length > 0);
        Assert.Contains(entries, entry => entry.GetProperty("event").GetString() == "send" && entry.GetProperty("data").GetProperty("keys").GetString() == "hello");
        Assert.DoesNotContain(entries, entry => entry.GetProperty("event").GetString()!.StartsWith("wire_", StringComparison.Ordinal));

        var unrecorded = await ConnectAsync(http, recorded: false);
        await TypeAsync(server, unrecorded, "hello");
        Assert.Empty(await RecordedAsync(http, unrecorded));
    }

    [Fact]
    public async Task In_wire_mode_it_keeps_the_traffic_too()
    {
        await using var server = await C100Server.StartAsync(Recording(configure: c => c.Recording.ControlChannelMode = "wire"));
        using var http = server.Http(server.AdminToken);
        var id = await ConnectAsync(http);
        await TypeAsync(server, id, "hello");
        await TypeAsync(server, id, ControlChannelCodec.EncodeControlFrame(
            new Dictionary<string, object?> { ["type"] = "snapshot_req" }));

        var events = (await RecordedAsync(http, id)).Select(entry => entry.GetProperty("event").GetString()).ToHashSet();
        Assert.Superset(new HashSet<string?> { "wire_recv", "wire_send", "control_recv" }, events);
    }

    /// <summary>The entry that reaches the limit is the last, whoever asks for the next.</summary>
    [Fact]
    public async Task A_recording_stops_at_its_size()
    {
        await using var server = await C100Server.StartAsync(Recording(configure: c => c.Recording.MaxBytes = 6000));
        using var http = server.Http(server.AdminToken);
        var id = await ConnectAsync(http);
        var before = -1;
        for (var kept = 0; kept != before;)
        {
            before = kept;
            await TypeAsync(server, id, "hello");
            kept = (await RecordedAsync(http, id)).Count;
        }

        (await http.PostAsync($"/api/sessions/{id}/annotate", C100Server.Json(new { label = "late" }))).EnsureSuccessStatusCode();
        Assert.Equal(before, (await RecordedAsync(http, id)).Count);
        Assert.InRange((await server.Deps.Recording!.RecordingMetaAsync(id)).SizeBytes, 6000, 60000);
    }

    [Fact]
    public async Task A_note_is_recorded_without_its_secrets_and_only_while_recording()
    {
        await using var server = await C100Server.StartAsync(Recording());
        using var http = server.Http(server.AdminToken);
        const string key = "AKIAIOSFODNN7EXAMPLE"; // pragma: allowlist secret
        foreach (var recorded in new[] { true, false })
        {
            var id = await ConnectAsync(http, recorded);
            (await http.PostAsync($"/api/sessions/{id}/annotate", C100Server.Json(new { label = "note", description = key }))).EnsureSuccessStatusCode();
            var notes = (await RecordedAsync(http, id)).Where(entry => entry.GetProperty("event").GetString() == "annotation").ToList();
            Assert.Equal(recorded ? 1 : 0, notes.Count);
            Assert.DoesNotContain(key, string.Concat(notes), StringComparison.Ordinal);
        }
    }

    /// <summary>A store that fails costs the recording its entries, and the session nothing.</summary>
    [Fact]
    public async Task A_store_that_fails_does_not_stop_the_session()
    {
        await using var server = await C100Server.StartAsync(Recording(new BrokenStore()));
        using var http = server.Http(server.AdminToken);
        var id = await ConnectAsync(http);
        await TypeAsync(server, id, "hello");
        Assert.True((await C100Server.ReadJsonAsync(await http.GetAsync("/api/sessions/" + id))).GetProperty("connected").GetBoolean());
    }

    private sealed class BrokenStore : IRecordingStore
    {
        public Task StartSessionAsync(string sessionId, IReadOnlyDictionary<string, object?> metadata) => throw new IOException("disk full");

        public Task AppendEventsAsync(string sessionId, IReadOnlyList<Event> events) => Task.CompletedTask;

        public Task EndSessionAsync(string sessionId) => Task.CompletedTask;

        public Task<Meta> RecordingMetaAsync(string sessionId) => Task.FromResult(new Meta());

        public Task<IReadOnlyList<Event>> GetEntriesAsync(string sessionId, Query query) => Task.FromResult<IReadOnlyList<Event>>([]);

        public Task<string> GetPathAsync(string sessionId) => Task.FromResult("");
    }
}
