//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Server;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.Server;

/// <summary>Connection profiles outlive the server that keeps them.</summary>
public sealed class ProfileStoreTests : IDisposable
{
    /// <summary>What Python's <c>FileProfileStore</c> writes, byte for byte.</summary>
    private const string PythonsFile = """
        [
          {
            "profile_id": "p1",
            "owner": "ops",
            "tenant_id": null,
            "name": "R\u00e4ck \"1\"",
            "connector_type": "ssh",
            "host": "h.example",
            "port": 22,
            "username": "u",
            "tags": [
              "a"
            ],
            "input_mode": "hijack",
            "recording_enabled": true,
            "visibility": "shared",
            "created_at": 1700000000.5,
            "updated_at": 1700000001.0
          }
        ]
        """;

    private readonly string _dir = Path.Combine(Path.GetTempPath(), "uterm-profiles-" + Guid.NewGuid().ToString("N"));

    private string File => Path.Combine(_dir, "profiles.json");

    public void Dispose()
    {
        if (Directory.Exists(_dir)) Directory.Delete(_dir, recursive: true);
    }

    [Fact]
    public async Task A_configured_server_keeps_its_profiles()
    {
        Directory.CreateDirectory(_dir);
        var toml = Path.Combine(_dir, "server.toml");
        await System.IO.File.WriteAllTextAsync(toml, $"[profiles]\ndirectory = '{Path.Combine(_dir, "kept")}'\n");

        async Task<string> WithServerAsync(Func<HttpClient, Task<HttpResponseMessage>> ask)
        {
            var config = ConfigLoader.Load(toml);
            config.Server.Port = 0;
            var (server, token) = ServerFactory.CreateFromConfig(config);
            await using (server)
            {
                await server.StartAsync();
                using var http = new HttpClient { BaseAddress = new Uri(server.BaseAddress!) };
                http.DefaultRequestHeaders.Authorization = new("Bearer", token);
                var answer = await ask(http);
                answer.EnsureSuccessStatusCode();
                return await answer.Content.ReadAsStringAsync();
            }
        }

        await WithServerAsync(http => http.PostAsync("/api/profiles", C100Server.Json(new { name = "rack", connector_type = "shell" })));
        Assert.Contains("\"rack\"", await WithServerAsync(http => http.GetAsync("/api/profiles")));
    }

    [Fact]
    public void It_reads_what_python_wrote_and_writes_it_so()
    {
        Directory.CreateDirectory(_dir);
        System.IO.File.WriteAllText(File, PythonsFile);
        var store = new FileProfileStore(_dir);
        var kept = Assert.Single(store.ListProfiles(null));
        Assert.Equal(
            ("p1", "ops", "R\u00e4ck \"1\"", "ssh", "h.example", 22, "u", "a", "hijack", true, "shared", 1700000000.5, 1700000001.0),
            (kept.ProfileId, kept.Owner, kept.Name, kept.ConnectorType, kept.Host, kept.Port, kept.Username,
                string.Join(',', kept.Tags), kept.InputMode, kept.RecordingEnabled, kept.Visibility, kept.CreatedAt, kept.UpdatedAt));

        Assert.False(store.DeleteProfile("p2"));
        Assert.Null(store.UpdateProfile("p2", _ => Assert.Fail("there is none")));
        store.UpdateProfile("p1", p => p.Name = "R\u00e4ck \"1\"");
        static string Plain(string json) => System.Text.RegularExpressions.Regex.Replace(json, "\"updated_at.*", "")
            .Replace(".0", "", StringComparison.Ordinal).Replace("\\u0022", "\\\"", StringComparison.Ordinal)
            .Replace("\\u00E4", "\\u00e4", StringComparison.Ordinal).ReplaceLineEndings("\n");
        Assert.Equal(Plain(PythonsFile), Plain(System.IO.File.ReadAllText(File)));
        Assert.Equal([File], Directory.GetFiles(_dir));
    }

    [Fact]
    public void What_is_kept_can_be_found_changed_and_deleted()
    {
        var store = new FileProfileStore(_dir);
        Assert.Empty(store.ListProfiles(null));
        Assert.Null(store.GetProfile("p1"));
        store.CreateProfile(new() { ProfileId = "p1", Owner = "ops" });
        store.CreateProfile(new() { ProfileId = "p2", Owner = "eve" });

        Assert.Equal(["p1", "p2"], store.ListProfiles(null).Select(p => p.ProfileId));
        Assert.Equal(["p2"], store.ListProfiles("eve").Select(p => p.ProfileId));
        store.UpdateProfile("p1", p => p.Visibility = "shared");
        Assert.Equal(["p1", "p2"], store.ListProfiles("eve").Select(p => p.ProfileId));
        var changed = store.UpdateProfile("p2", p => p.Name = "two")!;
        Assert.True(changed.UpdatedAt > 0);
        Assert.Equal(("two", changed.UpdatedAt), (new FileProfileStore(_dir).GetProfile("p2")!.Name, store.GetProfile("p2")!.UpdatedAt));
        Assert.True(store.DeleteProfile("p1"));
        Assert.Equal(["p2"], store.ListProfiles(null).Select(p => p.ProfileId));
    }

    /// <summary>A file that cannot be read is not taken for an empty one, which the next profile would replace it by.</summary>
    [Theory]
    [InlineData("[{")]
    [InlineData("{}")]
    [InlineData("""[{"profile_id": "p1"}]""")]
    [InlineData("""[{"profile_id": "p1", "owner": "o", "name": "n", "connector_type": "ssh", "created_at": 1, "updated_at": 1, "x": 1}]""")]
    public void A_corrupt_file_is_left_alone(string text)
    {
        Directory.CreateDirectory(_dir);
        System.IO.File.WriteAllText(File, text);
        var store = new FileProfileStore(_dir);
        Assert.StartsWith(
            $"Profiles store is corrupt at {File}",
            Assert.Throws<InvalidDataException>(() => store.CreateProfile(new())).Message,
            StringComparison.Ordinal);
        Assert.Equal(text, System.IO.File.ReadAllText(File));

        System.IO.File.WriteAllText(File, "null");
        Assert.Empty(store.ListProfiles(null));
    }

    /// <summary>What an owner may change of a profile: not what it connects by, for that was judged when it was made.</summary>
    [Theory]
    [InlineData("""{"connector_type":"telnet"}""", 200, "ssh", false)]
    [InlineData("""{"recording_enabled":true}""", 200, "ssh", true)]
    [InlineData("""{"recording_enabled":"yes"}""", 200, "ssh", true)]
    [InlineData("""{"recording_enabled":2}""", 422, "ssh", false)]
    [InlineData("""{"recording_enabled":null}""", 422, "ssh", false)]
    public async Task An_update_changes_what_the_reference_changes(string body, int status, string connector, bool recorded)
    {
        await using var s = await C100Server.StartAsync();
        using var http = s.Http(s.AdminToken);
        var (_, made) = await SecurityCorpus.SendAsync(http, "POST", "/api/profiles", """{"name":"p","connector_type":"ssh"}""");
        var path = "/api/profiles/" + made.GetProperty("profile_id").GetString();
        Assert.Equal(status, (await SecurityCorpus.SendAsync(http, "PUT", path, body)).Status);
        var (_, stored) = await SecurityCorpus.SendAsync(http, "GET", path);
        Assert.Equal((connector, recorded), (stored.GetProperty("connector_type").GetString(), stored.GetProperty("recording_enabled").GetBoolean()));
    }

    [Theory]
    [InlineData("""{"connector_type":"serial"}""", 422, false)]
    [InlineData("""{"connector_type":"pty"}""", 422, false)]
    [InlineData("""{"recording_enabled":1}""", 200, true)]
    [InlineData("""{"recording_enabled":""}""", 200, false)]
    public async Task A_new_profile_is_of_a_connector_there_is(string body, int status, bool recorded)
    {
        await using var s = await C100Server.StartAsync();
        using var http = s.Http(s.AdminToken);
        var (answered, made) = await SecurityCorpus.SendAsync(http, "POST", "/api/profiles", body);
        Assert.Equal((status, recorded), (answered, answered == 200 && made.GetProperty("recording_enabled").GetBoolean()));
    }
}
