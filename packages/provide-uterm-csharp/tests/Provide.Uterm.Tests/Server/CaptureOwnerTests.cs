//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Provide.Uterm.Tests.Coverage100;
using System.Text.Json;
using System.Text.Json.Nodes;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

public class CaptureOwnerTests
{
    private const string FileName = "webhookanswers_golden.json";

    [Fact]
    public void AnswerRequiresMatchingNonceAndRestrictedIdentity()
    {
        foreach (var row in Rows(FileName, "owner_hook", 21))
        {
            var data = JsonNode.Parse(row.GetProperty("answer").GetRawText())!;
            Assert.Null(CaptureOwner.Parse(JsonSerializer.SerializeToUtf8Bytes(data), "n"));
            data["nonce"] = "n";
            var body = JsonSerializer.SerializeToUtf8Bytes(data);
            Assert.Null(CaptureOwner.Parse(body, "other"));
            var reply = CaptureOwner.Parse(body, "n");
            Assert.Equal(row.GetProperty("refused").GetBoolean(), reply is null);
            if (reply is null) continue;
            Assert.Equal(Text(row, "owner"), reply.Owner);
            Assert.Equal(Text(row, "visibility"), reply.Visibility);
        }
    }

    [Fact]
    public void OnlyMatchingSshKeysCanIdentifyTheLogin()
    {
        foreach (var row in Rows(FileName, "ssh_keys", 6))
            Assert.Equal(Text(row, "fingerprint"), CaptureOwner.Keys([Text(row, "line")!]).SingleOrDefault()?.Fingerprint);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task OnlySignedRepliesGrantOwnership(bool sign)
    {
        using var handler = new Answer(sign);
        using var client = new HttpClient(handler);
        var pam = new PamConfig { CaptureOwnerHookUrl = "https://192.0.2.1/owner", CaptureOwnerHookSecret = Golden(FileName, "secret").GetString() };
        var login = new PamEvent("open", "alice", "tty", 123, "capture", null, 42, [Text(Rows(FileName, "ssh_keys", 6)[0], "line")!]);
        var result = await CaptureOwner.AskAsync(pam, null, login, "id", true, client);
        Assert.True(handler.Verified);
        Assert.Equal(sign ? "owner" : null, result?.Owner);
    }

    private sealed class Answer(bool sign) : HttpMessageHandler
    {
        internal bool Verified { get; private set; }
        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
        {
            var bytes = await request.Content!.ReadAsByteArrayAsync(cancellationToken);
            var when = request.Headers.GetValues("X-Uterm-Timestamp").Single();
            Assert.Equal(WebhookSigning.BuildWebhookSignature(Golden(FileName, "secret").GetString()!, bytes, when), request.Headers.GetValues("X-Uterm-Signature").Single());
            var nonce = request.Headers.GetValues("X-Uterm-Nonce").Single();
            using var doc = JsonDocument.Parse(bytes);
            var obj = doc.RootElement;
            Assert.Equal(nonce, Text(obj, "nonce"));
            Assert.True(obj.GetProperty("adopted").GetBoolean());
            Assert.Equal("alice", Text(obj.GetProperty("login"), "username"));
            Assert.Equal("ssh-ed25519", Text(obj.GetProperty("ssh_keys")[0], "key_type"));
            Assert.DoesNotContain("publickey", obj.GetRawText(), StringComparison.Ordinal);
            var body = JsonSerializer.SerializeToUtf8Bytes(new { nonce, owner = "owner" });
            var reply = new HttpResponseMessage { Content = new ByteArrayContent(body) };
            reply.Headers.Add("X-Uterm-Timestamp", when);
            if (sign) reply.Headers.Add("X-Uterm-Signature", WebhookSigning.BuildWebhookSignature(Golden(FileName, "secret").GetString()!, body, when));
            Verified = true;
            return reply;
        }
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task Adopted_login_remains_operator_only_until_a_valid_signature_arrives(bool signed)
    {
        if (OperatingSystem.IsWindows()) return;
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(15));
        var ct = limit.Token;
        var folder = Directory.CreateTempSubdirectory("pam-");
        try
        {
            var key = Golden(FileName, "secret").GetString()!;
            var builder = WebApplication.CreateSlimBuilder();
            builder.WebHost.ConfigureKestrel(k => k.Listen(IPAddress.Loopback, 0));
            await using var peer = builder.Build();
            var waiting = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            var release = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            peer.MapPost("/owner", async ctx =>
            {
                var req = ctx.Request;
                using var doc = await JsonDocument.ParseAsync(req.Body, cancellationToken: ct);
                var nonce = Text(doc.RootElement, "nonce");
                var body = JsonSerializer.SerializeToUtf8Bytes(new { nonce, owner = "resolved", visibility = "private" });
                var ts = req.Headers["X-Uterm-Timestamp"].ToString();
                ctx.Response.Headers["X-Uterm-Timestamp"] = ts;
                if (signed) ctx.Response.Headers["X-Uterm-Signature"] = WebhookSigning.BuildWebhookSignature(key, body, ts);
                waiting.TrySetResult();
                await release.Task.WaitAsync(ct);
                await ctx.Response.Body.WriteAsync(body, ct);
            });
            await peer.StartAsync(ct);
            await using var world = await C100Server.StartAsync(new() { Configure = cfg =>
            {
                cfg.Sessions.Clear();
                cfg.Pam.Mode = "capture";
                cfg.Pam.CaptureSocketDir = folder.FullName;
                cfg.Pam.CaptureOwner = "hook";
                cfg.Pam.CaptureOwnerHookUrl = peer.Urls.Single() + "/owner";
                cfg.Pam.CaptureOwnerHookSecret = key;
                cfg.Pam.CaptureOwnerHookTimeoutS = 5;
            } });
            var path = Path.Combine(folder.FullName, "uterm-cap-4242.sock");
            var login = new PamEvent("open", "ada", "pts/3", 4242, "capture", path, 123);
            Assert.Equal((1, 0), await world.Server.AdoptAsync([(4242, login)], _ => 123));
            await waiting.Task.WaitAsync(ct);
            var def = Assert.Single(world.Deps.Registry.ListWithDefinitions()).Definition!;
            Assert.Null(def.Owner);
            Assert.Equal("operator", def.Visibility);
            release.TrySetResult();
            var metric = signed ? "pam_capture_owner_hook_success_total" : "pam_capture_owner_hook_failed_total";
            while (world.Deps.Metrics.GetSnapshot().GetValueOrDefault(metric) != 1) await Task.Delay(10, ct);
            Assert.Equal(signed ? "resolved" : null, def.Owner);
            Assert.Equal(signed ? "private" : "operator", def.Visibility);
        }
        finally { folder.Delete(true); }
    }

    [Fact]
    public async Task Cancellation_and_malformed_key_lines_grant_nothing()
    {
        Assert.Empty(CaptureOwner.Keys(["publickey ssh-rsa A"]));
        using var client = new HttpClient(new Hung());
        var pam = new PamConfig { CaptureOwnerHookUrl = "https://192.0.2.1/owner",
            CaptureOwnerHookSecret = Golden(FileName, "secret").GetString(), CaptureOwnerHookTimeoutS = 0.1 };
        var login = new PamEvent("open", "ada", "", 123, "capture", null, null);
        Assert.Null(await CaptureOwner.AskAsync(pam, null, login, "id", false, client));
    }

    private sealed class Hung : HttpMessageHandler
    {
        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
        {
            await Task.Delay(300, CancellationToken.None);
            return new HttpResponseMessage();
        }
    }
}
