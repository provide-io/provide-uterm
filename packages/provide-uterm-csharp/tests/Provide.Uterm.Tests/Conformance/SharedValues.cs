//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.Json;
using Provide.Uterm.Bridge;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.DeckMux;
using Provide.Uterm.Hub;
using Provide.Uterm.Screen;
using Provide.Uterm.Server;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Session;

namespace Provide.Uterm.Tests.Conformance;

public sealed class SharedValues
{
    private sealed class Worker : IWorkerWs
    {
        public string? Last;
        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default)
        {
            Last = payload;
            return Task.CompletedTask;
        }
    }

    [Fact]
    public async Task Control_socket_frames()
    {
        var hub = new TermHub();
        var worker = new Worker();
        Assert.True(hub.Conn.RegisterWorker("s", worker));
        foreach (var row in CorpusRows.Load("controlws_golden.json").Rows("encoded"))
        {
            var message = ControlChannelCodec.JsonElementToDictionary(row.GetProperty("payload"));
            if (message.GetValueOrDefault("type") is "term")
                Assert.Equal(row.S("encoded"), StartupBacklog.Encode(message));
            else
            {
                Assert.True((await hub.Conn.SendWorkerAsync("s", message)).Ok);
                Assert.Equal(row.S("encoded"), worker.Last);
            }
        }
    }

    [Fact]
    public void Stored_profile_visibility()
    {
        var data = CorpusRows.Load("profiles_golden.json");
        var store = new InMemoryProfileStore();
        var options = new JsonSerializerOptions { PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower };
        foreach (var row in data.Rows("profiles")) store.CreateProfile(row.Deserialize<ConnectionProfile>(options)!);
        foreach (var row in data.Rows("listings"))
            row.Same("visible", store.ListProfiles(row.S("owner")).Select(p => p.ProfileId).Order(StringComparer.Ordinal));
    }

    [Fact]
    public void Default_presence()
    {
        var data = CorpusRows.Load("deckmux_golden.json");
        var user = data.GetProperty("default_user");
        var store = new PresenceStore();
        data.Same("default_user", store.Add(user.S("user_id"), user.S("name"), user.S("color"), user.S("role"), "").ToDict());
    }

    [Fact]
    public void Session_bytes()
    {
        var data = CorpusRows.Load("session_adapters_golden.json");
        foreach (var row in data.Rows("encodes"))
            Assert.Equal(row.Bytes("bytes"), Cp437.Encode(row.S("text")));
        foreach (var row in data.Rows("decodes"))
            Assert.Equal(row.S("text"), Cp437.Decode(row.Bytes("bytes")));
    }

    [Fact]
    public async Task Raw_recording()
    {
        var data = CorpusRows.Load("replay_golden.json");
        var dir = Directory.CreateTempSubdirectory();
        try
        {
            var log = Path.Combine(dir.FullName, "events.jsonl");
            var raw = Path.Combine(dir.FullName, "out.bin");
            await File.WriteAllLinesAsync(log, data.GetProperty("log_lines").Deserialize<string[]>()!);
            await Provide.Uterm.Replay.Replay.RebuildRawStreamAsync(log, raw);
            Assert.Equal(data.GetProperty("raw_stream").Bytes("bytes"), await File.ReadAllBytesAsync(raw));
        }
        finally { dir.Delete(true); }
    }

    [Fact]
    public void Match_decimal_code_points_in_numbered_lists()
    {
        // Extract's numbered-item expression uses regex \d (Nd), not the broader str.isdigit().
        var data = CorpusRows.Load("pystr_golden.json");
        foreach (var key in new[] { "decimal_ranges", "digit_not_decimal_ranges" })
        foreach (var pair in data.Rows(key))
        for (int code = pair[0].GetInt32(); code <= pair[1].GetInt32(); code++)
            Assert.Equal(key == "decimal_ranges", PyText.IsPyDigit(code));
    }

    [Fact]
    public void Quoted_strings()
    {
        foreach (var row in CorpusRows.Load("pystrvalue_golden.json").Rows("reprs"))
            Assert.Equal(row.S("repr"), PyText.PyRepr(row.S("text")));
    }

    [Fact]
    public void Query_integer_bounds()
    {
        var data = CorpusRows.Load("query_params_golden.json");
        foreach (var row in data.Rows("int_1_500"))
        {
            var ok = LaxValue.Whole(row.S("input"), out var value) is null && value is >= 1 and <= 500;
            Assert.Equal(row.TryGetProperty("value", out var expected), ok);
            if (ok) Assert.Equal(expected.GetInt64(), value);
        }
    }

    private sealed class ScreenSession(string screen) : IExpectSession
    {
        public Task SendAsync(string data, CancellationToken cancellationToken = default) => Task.CompletedTask;
        public Snapshot Snapshot() => new() { Screen = screen };
        public int ScreenChangeSeq() => 1;
        private bool _seen;
        public Task<bool> WaitForScreenChangeAsync(TimeSpan timeout, int since, CancellationToken cancellationToken = default)
        {
            if (_seen) throw new EndOfStreamException();
            _seen = true;
            return Task.FromResult(true);
        }
    }

    [Fact]
    public async Task Expect_one_snapshot()
    {
        foreach (var row in CorpusRows.Load("expect_golden.json").Rows("matches"))
        {
            var options = new ExpectOptions { ExpectText = row.S("expect_text"), ExpectRegex = row.S("expect_regex") };
            var found = row.S("matched") != null || (options.ExpectText == null && options.ExpectRegex == null);
            try
            {
                var result = await Expect.SendAndExpectAsync(new ScreenSession(row.S("screen")), "", options);
                Assert.Equal(found, result.Matched);
            }
            catch (EndOfStreamException) { Assert.False(found); }
        }
    }
}
