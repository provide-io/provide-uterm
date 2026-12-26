//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.Json;
using Microsoft.IdentityModel.Tokens;
using Org.BouncyCastle.Crypto.Parameters;
using Org.BouncyCastle.Security;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.ServerAuth;

/// <summary>What an SSH gateway's pass opens, against testdata/gatewaypass_golden.json, a copy of the TypeScript corpus recorded from Python.</summary>
public sealed class GatewayPassGoldenTests
{
    private const string Corpus = "gatewaypass_golden.json";

    private static PassVerifier Verifier(JsonElement row, Func<string, bool> allow, UsedPasses used)
    {
        var server = Golden(Corpus, "server");
        var changed = row.TryGetProperty("server", out var other) ? other : default;
        var keys = Golden(Corpus, "keys");
        return new PassVerifier(
            server.GetProperty("gateways").EnumerateArray().Select(id => id.GetString()!)
                .ToDictionary(id => id, id => GatewayRules.LoadKey(keys.GetProperty(id).GetProperty("public_pem").GetString()!)),
            Text(server, "audience")!,
            (int)Of("clock_skew_seconds"),
            Of("started_at"),
            allow,
            used);

        double Of(string name) =>
            (changed.ValueKind == JsonValueKind.Object && changed.TryGetProperty(name, out var value) ? value : server.GetProperty(name)).GetDouble();
    }

    private static string Outcome(PassVerifier verifier, JsonElement row)
    {
        try
        {
            var said = verifier.Verify(
                [.. row.GetProperty("authorization").EnumerateArray().Select(value => value.GetString()!)],
                row.GetProperty("other_credentials").GetBoolean(),
                Text(row, "act")!,
                Text(row, "session_id"),
                row.GetProperty("now").GetDouble());
            return Shown(said);
        }
        catch (PassRefusedException refused)
        {
            var status = refused.Message switch { "rate" => 429, "before_start" => 503, _ => 401 };
            Assert.Equal(status, refused.Status);
            return $"{refused.Message} {refused.Said is not null}";
        }
    }

    private static string Shown(GatewayPass said) =>
        string.Join('|', said.Gateway, said.Audience, said.IssuedAt, said.ExpiresAt, said.PassId, said.Act, said.Fingerprint, said.Address, said.SessionId);

    private static string Expected(JsonElement row) => row.TryGetProperty("pass", out var pass)
        ? string.Join('|', pass.EnumerateObject().Select(field => field.Value.ToString()))
        : $"{Text(row, "refused")} {row.GetProperty("proved").GetBoolean()}";

    [Fact]
    public void A_pass_opens_what_it_opens_in_the_reference()
    {
        foreach (var row in Rows(Corpus, "passes", 148))
        {
            Assert.Equal((Text(row, "name"), Expected(row)), (Text(row, "name"), Outcome(Verifier(row, _ => true, new UsedPasses()), row)));
        }
    }

    [Fact]
    public void A_pass_is_good_once()
    {
        foreach (var history in Rows(Corpus, "histories", 7))
        {
            var used = new UsedPasses(history.GetProperty("limit").GetInt32());
            var isAllowed = false;
            var verifier = Verifier(history, _ => isAllowed, used);
            foreach (var step in history.GetProperty("steps").EnumerateArray())
            {
                isAllowed = step.GetProperty("allowed").GetBoolean();
                var name = $"{Text(history, "name")}: {Text(step, "name")}";
                Assert.Equal((name, Expected(step)), (name, Outcome(verifier, step)));
                Assert.Equal((name, step.GetProperty("remembered").GetInt32()), (name, used.Count));
            }
        }
    }

    [Fact]
    public void A_header_is_told_to_be_a_pass()
    {
        foreach (var row in Rows(Corpus, "carries", 13))
        {
            Assert.Equal(row.GetProperty("carries").GetBoolean(), GatewayPass.IsCarriedBy(row.GetProperty("authorization").EnumerateArray().Select(value => value.GetString()!)));
        }
    }

    [Fact]
    public void A_server_is_named_by_its_origin()
    {
        foreach (var row in Rows(Corpus, "audiences", 38))
        {
            var url = Text(row, "url")!;
            var audience = Text(row, "audience");
            if (audience is null)
            {
                Assert.DoesNotContain("secret", Assert.Throws<FormatException>(() => GatewayPass.AudienceOf(url)).Message, StringComparison.Ordinal);
                continue;
            }

            Assert.Equal((url, audience), (url, GatewayPass.AudienceOf(url)));
            Assert.Equal((url, row.GetProperty("safe").GetBoolean()), (url, GatewayPass.IsSafeOrigin(audience)));
        }
    }

    [Theory]
    [InlineData("::ffff:192.0.2.7", "::ffff:c000:207")]
    [InlineData("::192.0.2.7", "::c000:207")]
    [InlineData("1:0:0:2:0:0:0:3", "1:0:0:2::3")]
    [InlineData("1:0:2:3:4:5:6:7", "1:0:2:3:4:5:6:7")]
    [InlineData("::", "::")]
    public void An_address_of_a_server_is_written_in_digits(string address, string shortest) =>
        Assert.Equal($"https://[{shortest}]", GatewayPass.AudienceOf($"https://[{address}]"));

    [Fact]
    public void The_limits_are_the_references()
    {
        var limits = Golden(Corpus, "limits");
        Assert.Equal(
            JsonSerializer.Serialize(limits),
            JsonSerializer.Serialize(new
            {
                scheme = GatewayPass.Scheme,
                lifetime_s = GatewayPass.LifetimeS,
                max_lifetime_s = GatewayPass.MaxLifetimeS,
                max_skew_s = GatewayPass.MaxSkewS,
                max_ahead_s = GatewayPass.MaxAheadS,
                max_used = UsedPasses.Max,
                max_chars = GatewayPass.MaxChars,
            }));
    }

    [Fact]
    public void A_gateway_makes_passes_that_the_server_takes()
    {
        using var pem = new StringReader(Golden(Corpus, "keys").GetProperty("office").GetProperty("private_pem").GetString()!);
        var key = (ECPrivateKeyParameters)new Org.BouncyCastle.OpenSsl.PemReader(pem).ReadObject();
        var ids = new HashSet<string>();
        foreach (var row in Rows(Corpus, "made", 3))
        {
            var claims = row.GetProperty("claims");
            var (act, sessionId, now) = (Text(row, "act")!, Text(row, "session_id"), row.GetProperty("now").GetDouble());
            var made = GatewayPass.Make(
                key, Text(claims, "iss")!, Text(claims, "aud")!, act, Text(claims, "fp")!, Text(claims, "ip")!, now, sessionId);

            var parts = made[(GatewayPass.Scheme.Length + 1)..].Split('.');
            Assert.Equal(JsonSerializer.Serialize(row.GetProperty("header")), Base64UrlEncoder.Decode(parts[0]));
            var written = JsonSerializer.Deserialize<Dictionary<string, JsonElement>>(Encoding.UTF8.GetString(Base64UrlEncoder.DecodeBytes(parts[1])))!;
            Assert.True(ids.Add(written["jti"].GetString()!));
            written.Remove("jti");
            Assert.True(JsonElement.DeepEquals(claims, JsonSerializer.SerializeToElement(written)), claims.GetRawText());
            var said = Verifier(row, _ => true, new UsedPasses()).Verify([made], false, act, sessionId, now);
            Assert.Equal((act, sessionId), (said.Act, said.SessionId));
        }
    }
}
