//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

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
}
