//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Reflection;
using System.Text.Json;
using System.Text.RegularExpressions;
using Provide.Uterm.CtrlMsg;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Tests;

/// <summary>
/// The default configuration against testdata/serverdefaults_golden.json, a copy
/// of the TypeScript corpus recorded from Python's default_server_config().
/// </summary>
public sealed partial class ServerConfigDefaultsGoldenTests
{
    [GeneratedRegex("(?<=[a-z0-9])(?=[A-Z])")]
    private static partial Regex WordStart();

    private static string Key(PropertyInfo property) => property.Name switch
    {
        nameof(UiConfig.FitAddonCdn) => "fitaddon_cdn",
        nameof(UiConfig.FitAddonCdnIntegrity) => "fitaddon_cdn_integrity",
        nameof(AuthConfig.JWTTenantClaim) => "jwt_tenant_claim",
        nameof(SecurityConfig.XFrameOptions) => "x_frame_options",
        nameof(SecurityConfig.XContentTypeOptions) => "x_content_type_options",
        _ => WordStart().Replace(property.Name, "_").ToLowerInvariant(),
    };

    private static void Compare(string path, object? actual, JsonElement want, List<string> failures)
    {
        if (actual?.GetType() is { Namespace: "Provide.Uterm.ServerConfig" } type)
        {
            foreach (var property in type.GetProperties(BindingFlags.Public | BindingFlags.Instance))
            {
                var key = Key(property);
                if (want.TryGetProperty(key, out var member))
                {
                    Compare($"{path}.{key}", property.GetValue(actual), member, failures);
                }
                else
                {
                    failures.Add($"{path}.{key} is not a key of the reference");
                }
            }
        }
        else if (actual is List<SessionDefinition> sessions)
        {
            Assert.Equal(want.GetArrayLength(), sessions.Count);
            for (var i = 0; i < sessions.Count; i++)
            {
                Compare($"{path}[{i}]", sessions[i], want[i], failures);
            }
        }
        else
        {
            var got = CanonicalJson.Serialize(actual);
            var expected = CanonicalJson.Serialize(want);
            if (got != expected)
            {
                failures.Add($"{path}: got {got}, want {expected}");
            }
        }
    }

    [Fact]
    public void Defaults_match_the_reference()
    {
        using var golden = JsonDocument.Parse(File.ReadAllText(TestData.PathTo("serverdefaults_golden.json")));
        // This port's fallback shell loads xterm from a CDN only when one is
        // configured, so these have no default here.
        string[] unset =
        [
            "config.ui.xterm_cdn", "config.ui.xterm_cdn_integrity",
            "config.ui.fitaddon_cdn", "config.ui.fitaddon_cdn_integrity",
        ];
        var failures = new List<string>();
        Compare("config", UtermServerConfig.Default(), golden.RootElement.GetProperty("config"), failures);
        Assert.DoesNotContain(failures, failure => !unset.Any(key => failure.StartsWith(key + ":", StringComparison.Ordinal)));
    }
}
