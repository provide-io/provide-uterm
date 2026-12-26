//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.Json;
using Provide.Uterm.CtrlMsg;
using Xunit;

namespace Provide.Uterm.Tests.CtrlMsg;

public class BuildersTests
{
    private static string TestDataPath(params string[] parts)
    {
        var baseDir = AppContext.BaseDirectory;
        // Walk up to find testdata
        var dir = new DirectoryInfo(baseDir);
        while (dir is not null)
        {
            var candidate = Path.Combine(new[] { dir.FullName, "testdata" }.Concat(parts).ToArray());
            if (File.Exists(candidate))
            {
                return candidate;
            }

            candidate = Path.Combine(new[] { dir.FullName, "tests", "Provide.Uterm.Tests", "testdata" }.Concat(parts).ToArray());
            if (File.Exists(candidate))
            {
                return candidate;
            }

            dir = dir.Parent;
        }

        // Relative to this source file location via content copy
        return Path.Combine(baseDir, "testdata", Path.Combine(parts));
    }

    [Fact]
    public void CanonicalJson_SortsKeysAndCompacts()
    {
        var json = CanonicalJson.Serialize(new Dictionary<string, object?>
        {
            ["b"] = 2L,
            ["a"] = 1L,
        });
        Assert.Equal("{\"a\":1,\"b\":2}", json);
    }

    [Fact]
    public void CanonicalJson_EnsureAscii()
    {
        var json = CanonicalJson.Serialize(new Dictionary<string, object?> { ["msg"] = "café" });
        Assert.Contains("\\u00e9", json, StringComparison.Ordinal);
        Assert.DoesNotContain("é", json, StringComparison.Ordinal);
    }

    private static Dictionary<string, object?> JsonElementToDict(JsonElement el)
    {
        var d = new Dictionary<string, object?>();
        foreach (var p in el.EnumerateObject())
        {
            d[p.Name] = p.Value.ValueKind switch
            {
                JsonValueKind.String => p.Value.GetString(),
                JsonValueKind.Number => p.Value.GetRawText().IndexOfAny(['.', 'e', 'E']) >= 0
                    ? p.Value.GetDouble()
                    : p.Value.GetInt64(),
                JsonValueKind.True => true,
                JsonValueKind.False => false,
                JsonValueKind.Null => null,
                JsonValueKind.Object => JsonElementToDict(p.Value),
                JsonValueKind.Array => p.Value.EnumerateArray().Select(x => (object?)x.ToString()).ToList(),
                _ => p.Value.GetRawText(),
            };
        }

        return d;
    }

    private static string FindRepoTestdata(params string[] parts)
    {
        var dir = new DirectoryInfo(Directory.GetCurrentDirectory());
        while (dir is not null)
        {
            var candidate = Path.Combine(
                new[] { dir.FullName, "packages", "provide-uterm-csharp", "tests", "Provide.Uterm.Tests", "testdata" }
                    .Concat(parts).ToArray());
            if (File.Exists(candidate))
            {
                return candidate;
            }

            dir = dir.Parent;
        }

        return Path.Combine(parts);
    }
}
