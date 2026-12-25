//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.Hub;

namespace Provide.Uterm.Tests.Hub;

/// <summary>
/// Which event patterns are refused as unsafe, against testdata/pattern_safety_golden.json,
/// a copy of the TypeScript corpus that gen_pattern_safety_golden.py records from Python.
/// </summary>
public sealed class WatchPatternTests
{
    [Fact]
    public void A_pattern_that_could_backtrack_forever_is_refused()
    {
        using var golden = JsonDocument.Parse(File.ReadAllText(TestData.PathTo("pattern_safety_golden.json")));
        var rows = golden.RootElement.GetProperty("patterns").EnumerateArray().ToList();
        Assert.True(rows.Count > 40);
        foreach (var row in rows)
        {
            var pattern = row.GetProperty("pattern").GetString();
            // One this port's regex engine cannot read is refused too, for that reason.
            var error = Record.Exception(() => WatchPattern.Compile(pattern, WatchPattern.DefaultMaxLength));
            var refused = error?.Message is { } message && message.StartsWith("unsafe watch pattern", StringComparison.Ordinal)
                ? message
                : null;
            Assert.Equal((pattern, row.GetProperty("error").GetString()), (pattern, refused));
        }
    }
}
