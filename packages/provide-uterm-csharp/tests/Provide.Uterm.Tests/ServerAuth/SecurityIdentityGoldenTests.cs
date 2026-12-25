//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Tests.ServerAuth;

/// <summary>
/// Who a caller is taken to be, against testdata/security_identity_golden.json, a
/// copy of the TypeScript corpus that gen_security_identity_golden.py records
/// from Python. Its ssh_gateway section is replayed by SshGatewayIdentityTests.
/// </summary>
public sealed class SecurityIdentityGoldenTests
{
    private static readonly JsonElement Golden =
        JsonDocument.Parse(File.ReadAllText(TestData.PathTo("security_identity_golden.json"))).RootElement;

    private static List<JsonElement> Rows(string section, int count)
    {
        var rows = Golden.GetProperty(section).EnumerateArray().ToList();
        Assert.Equal(count, rows.Count);
        return rows;
    }

    private static string Name(JsonElement row) => row.GetProperty("name").GetString()!;

    private static Dictionary<string, string> Strings(JsonElement map) =>
        map.EnumerateObject().ToDictionary(p => p.Name, p => p.Value.GetString()!);

    [Fact]
    public async Task Header_mode_believes_cookies_only_when_the_proxy_said_nothing()
    {
        var provider = new LocalIdentityProvider(new AuthConfig { Mode = "header" });
        foreach (var row in Rows("header_mode", 9))
        {
            var name = Name(row);
            var principal = await provider.AuthenticateAsync(new AuthRequest
            {
                Headers = new(Strings(row.GetProperty("headers")), StringComparer.OrdinalIgnoreCase),
                Cookies = Strings(row.GetProperty("cookies")),
            });
            Assert.Equal((name, row.GetProperty("subject").GetString()), (name, principal.SubjectId));
            Assert.Equal((name, row.GetProperty("tenant").GetString()), (name, principal.TenantId));
            Assert.Equal(
                (name, string.Join(',', row.GetProperty("roles").EnumerateArray().Select(r => r.GetString()))),
                (name, string.Join(',', principal.Roles.Sorted())));
        }
    }
}
