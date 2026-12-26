//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Text;
using System.Text.Json;
using Microsoft.IdentityModel.Tokens;
using Provide.Uterm.Audit;
using Provide.Uterm.Client;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Frames;
using Provide.Uterm.Recording;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Shell;
using static Provide.Uterm.Tests.Server.JsonNestingTests;

namespace Provide.Uterm.Tests;

/// <summary>Answers of services and lines of files are held to 64 levels, as what clients send is.</summary>
public sealed class JsonNestingDocumentTests
{
    private const string Service = "http://192.0.2.1/check";

    public static TheoryData<int, bool> Levels => new() { { 64, true }, { 65, false }, { 5000, false }, { 200000, false } };

    [Theory]
    [InlineData("[[1]]", 2, false)]
    [InlineData("[[1]]", 1, true)]
    [InlineData("[],[],[]", 1, false)]
    [InlineData("""{"a":"[[{{","b":[1]}""", 2, false)]
    [InlineData("""{"a":"\"[[{{\\","b":[[1]]}""", 2, true)]
    [InlineData("""{"a":"\\","b":[1]}""", 2, false)]
    [InlineData("""{"a":[""", 1, true)]
    [InlineData("""{"a":["\""", 2, false)]
    [InlineData("", 1, false)]
    public void Brackets_outside_of_strings_are_counted(string text, int limit, bool deeper) =>
        Assert.Equal(deeper, JsonNesting.IsDeeperThan(Encoding.UTF8.GetBytes(text), limit));

    private sealed class Answering(string body) : HttpMessageHandler
    {
        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken) =>
            Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent(body, Encoding.UTF8, "application/json") });
    }

    [Theory]
    [MemberData(nameof(Levels))]
    public async Task The_answer_of_an_authorization_service(int levels, bool read)
    {
        var body = Object(levels, fields: """ "allow":true,"role":"admin","capabilities":["session.read"], """);
        using var http = new HttpClient(new Answering(body));
        using var service = new WebhookAuthorizationProvider(Service, "", 2, http);
        var alice = new Principal { SubjectId = "alice" };
        Assert.Equal(read, service.HasCapability(alice, "session.read"));
        Assert.Equal(read ? "admin" : "viewer", service.ResolveBrowserRole(alice, new SessionDefinition { SessionId = "s1" }));
        Assert.Equal(read ? ["session.read"] : [], service.CapabilitiesFor(alice));
    }

    [Theory]
    [MemberData(nameof(Levels))]
    public async Task The_answer_of_a_policy_service(int levels, bool read)
    {
        using var http = new HttpClient(new Answering(Object(levels, fields: """ "action":"allow","reason":"r", """)));
        using var service = new OperatorWebhook(Service, "", 2, http);
        var answer = await GovernanceAnswers.AskAsync(service, [], GovernanceAnswers.Decision, default);
        Assert.Equal(read, answer is not null);
    }

    [Theory]
    [MemberData(nameof(Levels))]
    public async Task The_signing_keys_of_an_issuer(int levels, bool read)
    {
        using var http = new HttpClient(new Answering(Object(levels, fields: """ "keys":[], """)));
        var client = new JwksClient(Service, httpClient: http);
        var refusal = (await Assert.ThrowsAsync<SecurityTokenException>(() => client.KeyAsync("k1"))).Message;
        Assert.Equal(read, refusal.EndsWith("it holds no usable signing key", StringComparison.Ordinal));
    }

    [Theory]
    [MemberData(nameof(Levels))]
    public async Task What_a_server_answers_its_client(int levels, bool read)
    {
        using var http = new HttpClient(new Answering(Object(levels)));
        using var client = new HijackClient("http://uterm.test", httpClient: http);
        var answer = Assert.IsType<Dictionary<string, object?>>(await client.HealthAsync());
        Assert.Equal(read, answer.ContainsKey("x"));
        Assert.Equal(!read, answer.ContainsKey("raw"));
    }

    [Theory]
    [MemberData(nameof(Levels))]
    public async Task The_lines_of_a_recording(int levels, bool read)
    {
        var directory = Directory.CreateTempSubdirectory("nesting-");
        try
        {
            using var store = new LocalFileStore(directory.FullName);
            await File.WriteAllTextAsync(
                Path.Combine(directory.FullName, "s1.jsonl"),
                $$"""{"event":"first"}{{"\n"}}{{Object(levels, "data", """ "event":"middle", """)}}{{"\n"}}{"event":"last"}{{"\n"}}""");
            var entries = await store.GetEntriesAsync("s1", new Query { Limit = 10 });
            string[] expected = read ? ["first", "middle", "last"] : ["first", "last"];
            Assert.Equal(expected, entries.Select(entry => entry["event"]!.ToString()));
        }
        finally
        {
            directory.Delete(recursive: true);
        }
    }

    [Theory]
    [MemberData(nameof(Levels))]
    public void The_lines_of_a_cast(int levels, bool read)
    {
        const string header = """{"version":2}""";
        var frames = WebCommands.Cut(Encoding.UTF8.GetBytes($"{header}\n[0,\"o\",\"a\",{Arrays(levels - 1)}]\n[0,\"o\",\"b\"]"), 10);
        Assert.Equal(read ? "ab" : "b", frames[1]);
        var cast = Encoding.UTF8.GetBytes(Object(levels, fields: """ "version":2, """) + "\n[0,\"o\",\"b\"]");
        if (read)
        {
            Assert.Equal("b", WebCommands.Cut(cast, 10)[1]);
        }
        else
        {
            Assert.StartsWith("invalid cast header: ", Assert.Throws<ShellCommandException>(() => WebCommands.Cut(cast, 10)).Message, StringComparison.Ordinal);
        }
    }

    [Theory]
    [MemberData(nameof(Levels))]
    public async Task The_lines_of_a_log_and_of_an_audit_log(int levels, bool read)
    {
        var path = Path.GetTempFileName();
        try
        {
            await File.WriteAllTextAsync(path, Object(levels, fields: """ "event":"other", """) + "\n");
            Assert.Equal(read ? "malformed record" : "unparseable line 1", AuditChain.VerifyAuditLog(path).Reason);
            var rebuilt = await Record.ExceptionAsync(() => Uterm.Replay.Replay.RebuildRawStreamAsync(path, path + ".raw"));
            Assert.Equal(read, rebuilt is null);
            Assert.True(rebuilt is null or JsonException);
            await Uterm.Replay.Replay.ReplayLogAsync(path, new() { Output = TextWriter.Null, Input = TextReader.Null, Sleep = _ => { } });
        }
        finally
        {
            File.Delete(path);
            File.Delete(path + ".raw");
        }
    }

    [Theory]
    [MemberData(nameof(Levels))]
    public void A_frame(int levels, bool read)
    {
        var refusal = Record.Exception(() => FrameCodec.DecodeFrame(Object(levels, fields: """ "type":"nobody", """)));
        Assert.Equal(read, refusal is ArgumentException);
        Assert.Equal(!read, refusal is JsonException);
    }
}
