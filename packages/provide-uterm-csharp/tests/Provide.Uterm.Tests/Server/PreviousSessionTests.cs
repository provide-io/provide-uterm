//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections.Concurrent;
using System.Text.Json;
using Provide.Uterm.Audit;
using Provide.Uterm.CaptureState;
using Provide.Uterm.Hub;
using Provide.Uterm.Redaction;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

/// <summary>Who reads the captured sessions that have ended, and who says whose they are.</summary>
public sealed class PreviousSessionTests : IDisposable
{
    private const string Private = "pam-alice-capture-1-10";
    private const string Operator = "pam-alice-capture-2-10";
    private const string Bobs = "pam-bob-capture-3-10";
    private const string Public = "pam-bob-capture-4-10";
    private const string Unknown = "pam-alice-capture-9-9";
    private const string Path = "/api/previous-sessions";

    private readonly DirectoryInfo _folder = Directory.CreateTempSubdirectory("uterm-previous-");
    private readonly ConcurrentQueue<IReadOnlyDictionary<string, object?>> _audited = new();

    public void Dispose() => _folder.Delete(recursive: true);

    private string Kept => System.IO.Path.Combine(_folder.FullName, "kept");

    private string FileOf(string id) => System.IO.Path.Combine(Kept, "previous", id + ".json");

    private CaptureStateStore Store(double ago = 0) =>
        new(Kept, 7, 100) { Now = () => DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() / 1000.0 - ago };

    private async Task EndAsync(string id, string? owner, string visibility, double ago, string screen = "a secret here", string? tenant = null)
    {
        var store = Store(ago);
        store.Track(
            new() { SessionId = id, DisplayName = $"{owner} (pts/1) [live]", ConnectorType = "pty_capture", Owner = owner, Visibility = visibility, TenantId = tenant }, "i");
        store.KeepScreen(id, screen, 90, 30, ["secret one", "two"]);
        await store.EndAsync(id);
    }

    private async Task<C100Server> StartAsync(int days = 7, IOutputPolicyGate? policy = null)
    {
        await EndAsync(Private, "alice", "private", 30);
        await EndAsync(Operator, "alice", "operator", 20);
        await EndAsync(Bobs, "bob", "private", 10);
        await EndAsync(Public, "bob", "public", 5);
        return await C100Server.StartAsync(new()
        {
            Configure = config => config.SessionPersistence = new() { PreviousKeepDays = days, StateDir = Kept },
            Hub = hub => hub.OutputPolicyGate = policy,
            Deps = (config, hub) => C100Server.Default(config, hub, audit: new AuditTrail { OnAction = _audited.Enqueue }),
        });
    }

    private static async Task<string[]> ListedAsync(C100Server server, string token)
    {
        using var http = server.Http(token);
        var (status, answer) = await SendAsync(http, "GET", Path);
        Assert.Equal(200, status);
        return [.. answer.GetProperty("sessions").EnumerateArray().Select(one => one.GetProperty("id").GetString()!)];
    }

    private static async Task<(int Status, JsonElement Body)> AskAsync(C100Server server, string? token, string method, string id, string? body = null)
    {
        using var http = server.Http(token);
        return await SendAsync(http, method, $"{Path}/{id}", body);
    }

    private JsonElement OnDisk(string id) => JsonDocument.Parse(File.ReadAllBytes(FileOf(id))).RootElement;

    [Fact]
    public async Task Each_reads_what_was_theirs_and_an_operator_what_was_not_private()
    {
        if (OperatingSystem.IsWindows()) return;
        await using var server = await StartAsync();
        var elsewhere = server.TokenFor("root", "acme", "admin");
        var scoped = server.TokenWith("scoped", null, ["admin"], scopes: null, adminSessionScope: Private);
        foreach (var (token, all) in new (string, string[])[]
        {
            (server.Token("alice", "viewer"), [Operator, Private]),
            (server.Token("carol", "operator"), [Public, Operator]),
            (server.Token("dave", "viewer"), []),
            (server.AdminToken, [Public, Bobs, Operator, Private]),
            (scoped, [Private]),
            (server.TokenWith("viewer", null, ["viewer"], scopes: null, adminSessionScope: Private), []),
            // What the token is not good for, its bearer cannot read either.
            (server.TokenWith("eve", null, ["admin"], scopes: "session.read"), []),
            (server.TokenWith("eve", null, ["admin"], scopes: "session.read", adminSessionScope: Private), []),
            (server.Token($"share:{Private}:blackbetty:7", "admin"), []),
            (elsewhere, []),
        })
        {
            Assert.Equal(all, await ListedAsync(server, token));
            foreach (var id in new[] { Private, Operator, Bobs, Public })
            {
                var (status, answer) = await AskAsync(server, token, "GET", id);
                var ofAnotherTenant = token == elsewhere;
                Assert.Equal((id, all.Contains(id) ? 200 : ofAnotherTenant ? 404 : 403), (id, status));
                if (status == 403) Assert.Equal("insufficient privileges", Detail(answer));
            }
        }
    }

    [Fact]
    public async Task The_list_says_whose_they_are_and_one_shows_its_screen()
    {
        if (OperatingSystem.IsWindows()) return;
        await using var server = await StartAsync();
        using var http = server.Http(server.Token("bob", "viewer"));
        var listed = (await SendAsync(http, "GET", Path)).Body.GetProperty("sessions")[1];
        Assert.Equal(["id", "display_name", "owner", "tenant_id", "ended_at", "cols", "rows"], listed.EnumerateObject().Select(one => one.Name));
        Assert.Equal(
            (Bobs, "bob (pts/1) [live]", "bob", null, 90, 30),
            (Text(listed, "id"), Text(listed, "display_name"), Text(listed, "owner"), Text(listed, "tenant_id"),
                listed.GetProperty("cols").GetInt32(), listed.GetProperty("rows").GetInt32()));
        var one = (await AskAsync(server, server.Token("bob", "viewer"), "GET", Bobs)).Body;
        Assert.Equal(listed.EnumerateObject().Select(field => field.Name).Append("screen").Append("scrollback"), one.EnumerateObject().Select(field => field.Name));
        Assert.Equal(("a secret here", """["secret one","two"]"""), (Text(one, "screen"), one.GetProperty("scrollback").GetRawText()));
        using var health = server.Http(null);
        Assert.Equal(
            """["viewers.revoke.subject","sessions.previous","sessions.previous.owner"]""",
            (await SendAsync(health, "GET", "/api/health")).Body.GetProperty("features").GetRawText());
    }

    [Fact]
    public async Task There_is_none_where_none_are_kept_or_the_file_is_gone()
    {
        if (OperatingSystem.IsWindows()) return;
        await using (var server = await StartAsync())
        {
            File.Delete(FileOf(Private));
            foreach (var id in new[] { Private, Unknown })
            {
                var (status, answer) = await AskAsync(server, server.AdminToken, "GET", id);
                Assert.Equal((404, $"unknown previous session: {id}"), (status, Detail(answer)));
            }

            var malformed = await AskAsync(server, server.AdminToken, "GET", "a.b");
            Assert.Equal((422, "invalid route path parameters"), (malformed.Status, Detail(malformed.Body)));
            Assert.Equal(401, (await AskAsync(server, null, "GET", Private)).Status);
        }

        await using var off = await StartAsync(days: 0);
        Assert.Empty(await ListedAsync(off, off.AdminToken));
        Assert.Equal(404, (await AskAsync(off, off.AdminToken, "GET", Public)).Status);
        Assert.Equal(404, (await AskAsync(off, off.AdminToken, "PATCH", Public, """{"owner":"x"}""")).Status);
    }

    private sealed class Policy(bool answers) : IOutputPolicyGate
    {
        public int Asked { get; private set; }

        public Task<IReadOnlyList<RedactionRule>> GetRedactionRulesAsync(PolicyContext context, CancellationToken cancellationToken = default)
        {
            Asked++;
            Assert.Equal((Private, "output"), (context.WorkerId, context.Action));
            if (!answers) throw new InvalidOperationException("the policy service is down");
            return Task.FromResult<IReadOnlyList<RedactionRule>>(context.Role == "viewer" ? [new RedactionRule("secret")] : []);
        }
    }

    [Fact]
    public async Task What_the_policy_hides_of_a_running_session_it_hides_of_one_that_has_ended()
    {
        if (OperatingSystem.IsWindows()) return;
        var policy = new Policy(answers: true);
        await using (var server = await StartAsync(policy: policy))
        {
            var viewer = (await AskAsync(server, server.Token("alice", "viewer"), "GET", Private)).Body;
            Assert.Equal(("a [REDACTED] here", """["[REDACTED] one","two"]"""), (Text(viewer, "screen"), viewer.GetProperty("scrollback").GetRawText()));
            Assert.Equal("a secret here", Text((await AskAsync(server, server.AdminToken, "GET", Private)).Body, "screen"));
            Assert.Equal(2, policy.Asked);
        }

        await using var silent = await StartAsync(policy: new Policy(answers: false));
        var (status, answer) = await AskAsync(silent, silent.Token("alice", "viewer"), "GET", Private);
        Assert.Equal((503, "output policy unavailable"), (status, Detail(answer)));
    }

    [Fact]
    public async Task An_admin_says_whose_it_is_and_who_may_read_it()
    {
        if (OperatingSystem.IsWindows()) return;
        await using var server = await StartAsync();
        var before = OnDisk(Public);
        var (status, answer) = await AskAsync(server, server.AdminToken, "PATCH", Public, """{"owner":"carl","visibility":"private"}""");
        Assert.Equal((200, "carl", false), (status, Text(answer, "owner"), answer.TryGetProperty("screen", out _)));
        var after = OnDisk(Public);
        Assert.Equal(("carl", "private"), (Text(after.GetProperty("session"), "owner"), Text(after.GetProperty("session"), "visibility")));
        foreach (var kept in new[] { "screen", "scrollback", "ended_at", "saved_at", "login", "recording_instance" })
        {
            Assert.Equal(before.GetProperty(kept).GetRawText(), after.GetProperty(kept).GetRawText());
        }

        Assert.Equal([Public], await ListedAsync(server, server.Token("carl", "viewer")));
        Assert.Equal([Bobs], await ListedAsync(server, server.Token("bob", "viewer")));
        Assert.Equal([Operator], await ListedAsync(server, server.Token("carol", "operator")));
        var entry = Assert.Single(_audited);
        Assert.Equal(("previous_session.update", "admin", Public), (entry["action"], entry["principal"], entry["session_id"]));
        Assert.Equal("""{"owner":"carl","visibility":"private"}""", JsonSerializer.Serialize(entry["detail"]));

        Assert.Equal(200, (await AskAsync(server, server.AdminToken, "PATCH", Operator, """{"visibility":"public"}""")).Status);
        Assert.Equal("alice", Text(OnDisk(Operator).GetProperty("session"), "owner"));
    }

    [Fact]
    public async Task Nobody_else_does_and_the_body_is_judged_last()
    {
        if (OperatingSystem.IsWindows()) return;
        await using var server = await StartAsync();
        var before = OnDisk(Private).GetRawText();
        foreach (var token in new[]
        {
            server.Token("alice", "viewer"), server.Token("carol", "operator"), server.Token($"share:{Private}:x", "admin"),
            server.TokenWith("scoped", null, ["admin"], scopes: null, adminSessionScope: Private),
            server.TokenWith("eve", null, ["admin"], scopes: "session.read"),
            server.TokenWith("eve", null, ["admin"], scopes: "session.read session.control.hijack"),
            server.TokenWith("eve", null, ["admin"], scopes: "session.read session.control.update"),
        })
        {
            var (status, answer) = await AskAsync(server, token, "PATCH", Private, "{not json");
            Assert.Equal((403, "admin privileges required"), (status, Detail(answer)));
        }

        Assert.Equal(401, (await AskAsync(server, null, "PATCH", Private, "{not json")).Status);
        Assert.Equal(404, (await AskAsync(server, server.AdminToken, "PATCH", Unknown, "{not json")).Status);
        const string Only = "a previous session takes owner and/or visibility, nothing else";
        foreach (var (body, why) in new[]
        {
            ("{not json", "invalid request body"), ("[1]", "invalid request body"), ("{}", Only),
            ("""{"owner":"x","display_name":"y"}""", Only), ("""{"owner":null}""", "owner must be a string"), ("""{"owner":7}""", "owner must be a string"),
            ("""{"owner":"x","visibility":"secret"}""", $"Value error, invalid visibility for {Private}: 'secret'"),
        })
        {
            var (status, answer) = await AskAsync(server, server.AdminToken, "PATCH", Private, body);
            Assert.Equal((body, 422, why), (body, status, Detail(answer)));
        }

        Assert.Equal(before, OnDisk(Private).GetRawText());
        Assert.Empty(_audited);
    }

    [Fact]
    public async Task What_cannot_be_written_or_read_changes_nothing()
    {
        if (OperatingSystem.IsWindows()) return;
        await using var server = await StartAsync();
        var directory = System.IO.Path.GetDirectoryName(FileOf(Private))!;
        File.SetUnixFileMode(directory, UnixFileMode.UserRead | UnixFileMode.UserExecute);
        var (status, answer) = await AskAsync(server, server.AdminToken, "PATCH", Private, """{"owner":"carl"}""");
        File.SetUnixFileMode(directory, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);
        Assert.Equal((500, "previous session not saved"), (status, Detail(answer)));
        Assert.Equal([Operator, Private], await ListedAsync(server, server.Token("alice", "viewer")));

        File.WriteAllText(FileOf(Private), "{not json");
        Assert.Equal(404, (await AskAsync(server, server.AdminToken, "PATCH", Private, """{"owner":"carl"}""")).Status);
        Assert.Equal([Operator], await ListedAsync(server, server.Token("alice", "viewer")));
        Assert.Empty(_audited);
    }
}
