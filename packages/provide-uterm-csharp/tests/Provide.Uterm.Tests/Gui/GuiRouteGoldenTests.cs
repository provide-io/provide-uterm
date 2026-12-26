//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.Http.Headers;
using System.Text;
using System.Text.Json;
using Provide.Uterm.Gui;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.Tests.Hub;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Gui;

/// <summary>
/// The routes of a console against testdata/guiroutes_golden.json, a copy of the TypeScript
/// corpus that gen_guiroutes_golden.py records from Python.
/// </summary>
public sealed class GuiRouteGoldenTests
{
    private const string Corpus = "guiroutes_golden.json";
    private const string Worker = "gui-worker";
    private const string Lease = "00000000-0000-0000-0000-000000000000";

    /// <summary>A console that draws as the stub does and keeps what it was told.</summary>
    private sealed class Told(MemoryGraphicalSession console) : IGraphicalSession
    {
        internal List<object[]> Calls { get; } = [];

        public RgbaImage Screenshot() => console.Screenshot();

        public void InjectPointer(int x, int y, byte buttonMask)
        {
            Calls.Add(["pointer", x, y, buttonMask]);
            console.InjectPointer(x, y, buttonMask);
        }

        public void InjectKey(uint keySym, bool down)
        {
            Calls.Add(["key", keySym, down]);
            console.InjectKey(keySym, down);
        }
    }

    public static TheoryData<string> Cases()
    {
        var cases = new TheoryData<string>();
        foreach (var row in Rows(Corpus, "cases", 56)) cases.Add(Text(row, "name")!);
        return cases;
    }

    private static JsonElement? Given(JsonElement row, string key) => row.TryGetProperty(key, out var value) ? value : null;

    private static bool Says(JsonElement row, string key, bool otherwise) => Given(row, key)?.GetBoolean() ?? otherwise;

    [Theory]
    [MemberData(nameof(Cases))]
    public async Task A_console_is_reached_as_in_the_reference(string name)
    {
        var row = Rows(Corpus, "cases", 56).Single(one => Text(one, "name") == name);
        var size = Golden(Corpus, "console").EnumerateArray().Select(one => one.GetInt32()).ToArray();
        await using var s = await C100Server.StartAsync(new()
        {
            Configure = config => config.Sessions = [new SessionDefinition { SessionId = Worker, InputMode = "hijack", Visibility = "public", TenantId = "acme" }],
        });
        foreach (var target in new Provide.Uterm.Server.GraphicalTargetDefinition[]
        {
            new() { TargetId = "gt-mem", TenantId = "acme", Protocol = "memory", Width = size[0], Height = size[1] },
            new() { TargetId = "gt-litevirt", TenantId = "acme", Protocol = "litevirt", Endpoint = "192.0.2.4:5900" },
            new() { TargetId = "gt-other", TenantId = "other", Protocol = "memory", Width = 2, Height = 2 },
        })
        {
            await s.Deps.GraphicalTargets.AddStaticAsync(target);
        }

        Told? console = null;
        if (Says(row, "attached", false) || Says(row, "known_worker", false) || Says(row, "has_lease", true))
        {
            Assert.True(s.Hub.Conn.RegisterWorker(Worker, new RecordingWorker()));
        }

        if (Says(row, "attached", false))
        {
            console = new Told(new MemoryGraphicalSession(size[0], size[1]));
            foreach (var at in Given(row, "drawn")?.EnumerateArray().ToList() ?? []) console.InjectPointer(at[0].GetInt32(), at[1].GetInt32(), 1);
            console.Calls.Clear();
            s.Hub.Registry.Get(Worker)!.GraphicalSession = console;
        }

        if (Says(row, "has_lease", true))
        {
            var by = Given(row, "acquired_by")?.GetString();
            var (taken, why) = await s.Hub.TryAcquireRestHijackAsync(Worker, "o", 60, Lease, new Provide.Uterm.Hub.RealClock().Monotonic(), by);
            Assert.True(taken, why);
        }

        var tenant = row.TryGetProperty("tenant", out var of) ? of.GetString() : "acme";
        using var http = s.Http(s.TokenWith(
            "u1", tenant, ["admin"], Says(row, "allow", true) ? null : "session.control.hijack session.read"));
        var path = Text(row, "path")!.Replace("{worker_id}", Worker).Replace("{hijack_id}", Lease);
        using var request = new HttpRequestMessage(new HttpMethod(path.EndsWith("screenshot", StringComparison.Ordinal) ? "GET" : "POST"), path);
        if (request.Method == HttpMethod.Post)
        {
            var body = Says(row, "bad_json", false) ? "{" : row.GetProperty("body").GetRawText();
            request.Content = new StringContent(body, Encoding.UTF8, new MediaTypeHeaderValue("application/json"));
        }

        using var response = await http.SendAsync(request);
        var answer = JsonSerializer.Deserialize<Dictionary<string, JsonElement>>(await response.Content.ReadAsStringAsync())!;
        var expected = row.GetProperty("response").EnumerateObject().ToDictionary(field => field.Name, field => field.Value);
        Assert.Equal(row.GetProperty("status").GetInt32(), (int)response.StatusCode);
        Assert.Equal(expected.Keys.Order(), answer.Keys.Order());
        foreach (var (key, value) in expected.Where(field => field.Key is not ("lease_expires_at" or "screenshot")))
        {
            Assert.Equal(value.GetRawText(), answer[key].GetRawText());
        }

        Assert.True(JsonElement.DeepEquals(row.GetProperty("calls"), JsonSerializer.SerializeToElement(console?.Calls ?? [])));
        var pixels = s.Hub.Registry.Get(Worker)?.GraphicalSession?.Screenshot().Pixels;
        Assert.Equal(Text(row, "console"), pixels is null ? null : Convert.ToBase64String(pixels));
    }
}
