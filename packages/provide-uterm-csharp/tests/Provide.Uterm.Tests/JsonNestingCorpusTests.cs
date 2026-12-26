//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Microsoft.IdentityModel.Tokens;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;
using Provide.Uterm.Recording;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Shell;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.TunnelClient;
using Provide.Uterm.Tunnel;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests;

/// <summary>The nesting is checked before JSON is parsed, wherever some is taken, testdata/jsonnesting_golden.json.</summary>
public sealed class JsonNestingCorpusTests
{
    private const string Corpus = "jsonnesting_golden.json";
    private const string Service = "http://192.0.2.1/ask";

    /// <summary>Spawn policy webhooks are not served.</summary>
    private static readonly string[] NotHere = ["spawn_policy_webhook"];

    [Fact]
    public void Brackets_are_counted_in_the_text()
    {
        Assert.Equal(JsonNesting.MaxDepth, Golden(Corpus, "limits").GetProperty("other").GetInt32());
        foreach (var row in Rows(Corpus, "texts", 35))
        {
            var text = Encoding.UTF8.GetBytes(Text(row, "text")!);
            var limit = row.GetProperty("limit").GetInt32();
            Assert.Equal((Text(row, "name"), row.GetProperty("ok").GetBoolean()), (Text(row, "name"), !JsonNesting.IsDeeperThan(text, limit)));
            if (limit != JsonNesting.MaxDepth) continue;

            // The parser stops at the same level, so nothing has to count for it.
            var parsed = Record.Exception(() => JsonDocument.Parse(text).Dispose());
            Assert.Equal((Text(row, "name"), row.GetProperty("ok").GetBoolean() && row.GetProperty("valid").GetBoolean()), (Text(row, "name"), parsed is null));
        }
    }

    [Fact]
    public async Task One_level_too_many_is_answered_as_what_cannot_be_read()
    {
        await using var server = await C100Server.StartAsync(new()
        {
            Configure = config => config.Sessions[^1] = new SessionDefinition { SessionId = "s1", ConnectorType = "shell", AutoStart = false, Owner = "admin" },
        });
        foreach (var row in Rows(Corpus, "doors", 54).Where(row => !NotHere.Contains(Text(row, "door"))))
        {
            var (door, before, after, lists) = (Text(row, "door")!, Text(row, "before")!, Text(row, "after")!, row.GetProperty("lists").GetInt32());
            foreach (var (what, text) in new[] { ("result", before + new string('[', lists) + new string(']', lists) + after), ("malformed", before + "[" + after) })
            {
                var name = $"{door}, {row.GetProperty("depth").GetInt32()} levels, {what}";
                var answer = JsonSerializer.Serialize(await AskAsync(server, door, text, row));
                Assert.Equal((name, JsonSerializer.Serialize(row.GetProperty(what))), (name, answer));
            }
        }
    }

    private static async Task<object?> AskAsync(C100Server server, string door, string text, JsonElement row)
    {
        switch (door)
        {
            case "control_frame":
                return Refusal(() => new { frames = new ControlFrameDecoder().Feed($"\u0010\u0002{Encoding.UTF8.GetByteCount(text):x8}:{text}").Count }, words => words);
            case "tunnel_control":
                return Refusal(() => new { type = TunnelCodec.DecodeControl(Encoding.UTF8.GetBytes(text))["type"]!.ToString() }, _ => "invalid control payload");
            case "tunnel_http":
                var worker = new Silent();
                server.Hub.Conn.RegisterWorker("tw", worker);
                var seen = server.Hub.Registry.Get("tw")!.Events.Count;
                Assert.True(await server.Server.ProcessTunnelFrameAsync(
                    "tw", worker, new TunnelFrame { Channel = TunnelProtocol.ChannelHttp, Payload = Encoding.UTF8.GetBytes(text) }, new TunnelText()));
                return server.Hub.Registry.Get("tw")!.Events.Skip(seen).Select(kept => new { type = kept["type"]!.ToString() }).SingleOrDefault();
            case "token_header":
                return await SubjectAsync(row, text, Text(row, "claims")!);
            case "token_claims":
                return await SubjectAsync(row, Text(row, "header")!, text);
            case "capture_record":
                try { return Provide.Uterm.CaptureState.CaptureRecord.Parse(Encoding.UTF8.GetBytes(text), "x", "live"); }
                catch (Provide.Uterm.CaptureState.RecordException error) { return new { error = error.Message }; }
            case "owner_hook":
                return Provide.Uterm.Server.CaptureOwner.Parse(Encoding.UTF8.GetBytes(text), "n") is { } verified
                    ? new { owner = verified.Owner } : new { error = "body_unparseable" };
            case "pam_notify_line":
                return Provide.Uterm.Server.PamEvent.Parse(Encoding.UTF8.GetBytes(text))?.Username;
            case "body_session" or "body_input_mode" or "body_pam_event":
                using (var http = server.Http(server.AdminToken))
                {
                    return (await SendAsync(http, Text(row, "method")!, Text(row, "path")!, text)).Status;
                }

            case "identity_webhook":
                return await IdentityAsync(text, Text(row, "secret")!);
            case "policy_webhook":
                using (var http = new HttpClient(new Answering(text)))
                using (var policy = new WebhookAuthorizationProvider(Service, "", 2, http))
                {
                    return policy.IsAdmin(new Principal { SubjectId = "alice" });
                }

            case "jwks":
                using (var http = new HttpClient(new Answering(text)))
                {
                    var refused = await Record.ExceptionAsync(() => new JwksClient(Service, httpClient: http).KeyAsync("k"));
                    Assert.True(refused is null or SecurityTokenException, refused?.ToString());
                    return refused is null ? 1 : null;
                }

            case "recording":
                return await RecordedAsync(text);
            default:
                Assert.StartsWith("cast_", door, StringComparison.Ordinal);
                return Refusal(() => new { frames = WebCommands.Cut(Encoding.UTF8.GetBytes(text), 10) }, words => words.Split(':')[0]);
        }
    }

    private static object Refusal(Func<object> read, Func<string, string> words)
    {
        try
        {
            return read();
        }
        catch (Exception refused) when (refused is ProtocolException or JsonException or ShellCommandException)
        {
            return new { error = words(refused.Message) };
        }
    }

    private static async Task<string?> SubjectAsync(JsonElement row, string header, string claims)
    {
        var secret = Text(row, "secret")!;
        var signed = Base64UrlEncoder.Encode(header) + "." + Base64UrlEncoder.Encode(claims);
        var token = signed + "." + Base64UrlEncoder.Encode(HMACSHA256.HashData(Encoding.UTF8.GetBytes(secret), Encoding.ASCII.GetBytes(signed)));
        var provider = new LocalIdentityProvider(new AuthConfig { Mode = "jwt", JwtPublicKeyPem = secret, JwtAlgorithms = ["HS256"] }, new ApiKeyStore());
        var who = await provider.AuthenticateAsync(new AuthRequest { Headers = { ["Authorization"] = "Bearer " + token } });
        return who.SubjectId == "anonymous" ? null : who.SubjectId;
    }

    private static async Task<string?> IdentityAsync(string text, string secret)
    {
        using var http = new HttpClient(new Answering(text, secret));
        using var provider = new WebhookIdentityProvider(
            new AuthConfig { Mode = "webhook", WebhookIdpUrl = Service, WebhookIdpSecret = secret, WebhookIdpRequireSignedResponse = true }, httpClient: http);
        var who = await provider.AuthenticateAsync(new AuthRequest());
        return who.SubjectId == "anonymous" ? null : who.SubjectId;
    }

    private static async Task<IEnumerable<string>> RecordedAsync(string text)
    {
        var directory = Directory.CreateTempSubdirectory("nesting-");
        try
        {
            using var store = new LocalFileStore(directory.FullName);
            await File.WriteAllTextAsync(Path.Combine(directory.FullName, "s1.jsonl"), text);
            return (await store.GetEntriesAsync("s1", new Query { Limit = 10 })).Select(entry => entry["event"]!.ToString()!).ToList();
        }
        finally
        {
            directory.Delete(recursive: true);
        }
    }

    /// <summary>A service that answers one text, signed where it has a secret.</summary>
    private sealed class Answering(string body, string? secret = null) : HttpMessageHandler
    {
        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
        {
            var answer = new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent(body, Encoding.UTF8, "application/json") };
            if (secret is not null)
            {
                var now = WebhookSigning.FormatTimestamp(WebhookSigning.WallClock());
                answer.Headers.Add("X-Uterm-Timestamp", now);
                answer.Headers.Add("X-Uterm-Signature", WebhookSigning.BuildWebhookSignature(secret, Encoding.UTF8.GetBytes(body), now));
            }

            return Task.FromResult(answer);
        }
    }

    private sealed class Silent : IWorkerWs
    {
        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default) => Task.CompletedTask;
    }
}
