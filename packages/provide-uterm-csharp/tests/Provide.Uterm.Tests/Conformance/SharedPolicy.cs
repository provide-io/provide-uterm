//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.Json;
using Provide.Uterm.Gateway;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tunnel;
using Provide.Uterm.TunnelClient;

namespace Provide.Uterm.Tests.Conformance;

public sealed class SharedPolicy
{
    [Fact]
    public void Session_authorization_matrix()
    {
        var data = CorpusRows.Load("serverauthz_golden.json");
        var auth = new LocalAuthorizationProvider();
        foreach (var row in data.Rows("principals"))
        {
            var principal = new Principal
            {
                SubjectId = row.S("subject_id"),
                AdminSessionScope = row.TryGetProperty("admin_session_scope", out var scope) ? scope.GetString() : null,
                Roles = new StringSet(row.GetProperty("roles").Deserialize<string[]>()!),
                Scopes = new StringSet(row.GetProperty("scopes").Deserialize<string[]>()!),
            };
            row.Same("capabilities", auth.CapabilitiesFor(principal).Sorted());
            Assert.Equal(row.B("is_admin"), auth.IsAdmin(principal));
            foreach (var item in data.Rows("sessions"))
            {
                var session = new SessionDefinition
                {
                    Owner = item.S("owner"), Visibility = item.S("visibility"), SessionId = item.S("session_id"),
                };
                Assert.Equal(row.GetProperty("can_read_session").B(item.S("name")), auth.CanReadSession(principal, session));
                Assert.Equal(row.GetProperty("is_owner").B(item.S("name")), auth.IsOwner(principal, session));
            }
        }
    }

    [Fact]
    public void Tenant_ids_and_signed_webhooks()
    {
        var data = CorpusRows.Load("serverauth_golden.json");
        foreach (var row in data.Rows("tenants"))
            Assert.Equal(row.S("canonical"), TenantIds.Canonical(row.S("input")));
        foreach (var row in data.Rows("signatures"))
        {
            var body = row.Bytes("body");
            var secret = row.S("secret");
            var timestamp = data.S("timestamp");
            var signature = WebhookSigning.BuildWebhookSignature(secret, body, timestamp);
            Assert.Equal(row.S("signature"), signature);
            Assert.Equal(row.B("verifies"), WebhookSigning.VerifyWebhookSignature(
                data.S("secret"), body, signature, timestamp, now: data.GetProperty("now").GetDouble()));
        }
    }

    [Fact]
    public void Invite_tokens()
    {
        var data = CorpusRows.Load("tunnelinvites_golden.json");
        foreach (var row in data.Rows("hashed"))
            Assert.Equal(row.S("hash"), TunnelTokens.HashToken(row.S("plain")));
        foreach (var row in data.Rows("verified"))
            Assert.Equal(row.B("matches"), TunnelTokens.VerifyToken(row.S("plain"), row.S("stored_hash")));
        foreach (var row in data.Rows("matches_token_hash"))
            Assert.Equal(row.B("matches"), TunnelTokens.InviteMatchesTokenHash(
                new Invite { TunnelToken = row.S("tunnel_token") }, row.S("token_hash")));
    }

    [Fact]
    public void Tunnel_wire_frames()
    {
        var data = CorpusRows.Load("tunnelclient_golden.json");
        foreach (var item in data.GetProperty("frames").EnumerateObject())
        {
            var wire = Encoding.UTF8.GetBytes(item.Value.GetString()!);
            var frame = TunnelCodec.DecodeFrame(wire);
            Assert.Equal(wire[0], frame.Channel);
            Assert.Equal(wire[1], frame.Flags);
            Assert.Equal(wire[2..], frame.Payload);
            Assert.Equal(wire, TunnelCodec.EncodeFrame(frame.Channel, frame.Payload, frame.Flags));
        }
    }

    [Fact]
    public void Redaction_patterns()
    {
        foreach (var row in CorpusRows.Load("redaction_golden.json").Rows("cases"))
        {
            var redact = Redaction.Redaction.MakeRedactor(row.GetProperty("patterns").Deserialize<string[]>()!);
            Assert.Equal(row.S("out"), Redaction.Redaction.RedactText(row.S("text"), redact));
            Assert.Equal(row.S("identity"), Redaction.Redaction.RedactText(row.S("text"), null));
        }
    }

    [Theory]
    [InlineData("sshserver_golden.json")]
    [InlineData("sshpolicy_golden.json")]
    public void Loopback_bind_policy(string file)
    {
        foreach (var row in CorpusRows.Load(file).Rows("loopback"))
            Assert.True(row.B("loopback") == GatewayBindPolicy.IsLoopbackBindHost(row.S("host")), row.S("host"));
    }

    [Fact]
    public void Unbracketed_ip_address_literals()
    {
        foreach (var row in CorpusRows.Load("ipaddress_golden.json").Rows("addresses"))
        {
            var ip = GatewayBindPolicy.ParseLiteral(row.S("input"));
            Assert.True(row.B("valid") == (ip is not null), row.S("input"));
            if (ip is not null) Assert.Equal(row.Bytes("packed"), ip.GetAddressBytes());
        }
    }
}
