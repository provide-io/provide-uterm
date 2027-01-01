//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.Overlay;

namespace Provide.Uterm.Tests.Overlay;

public sealed class LocalOverlayTests
{
    [Fact]
    public async Task One_key_only_and_one_local_repaint()
    {
        var directory = new DirectoryInfo(AppContext.BaseDirectory);
        while (!File.Exists(Path.Combine(directory.FullName, "spec", "local_overlay.json")))
            directory = directory.Parent ?? throw new FileNotFoundException("Missing local overlay corpus");
        using var corpus = JsonDocument.Parse(await File.ReadAllTextAsync(Path.Combine(directory.FullName, "spec", "local_overlay.json")));
        var spec = corpus.RootElement;
        foreach (var pair in spec.GetProperty("invalid").EnumerateArray())
            Assert.ThrowsAny<ArgumentException>(() => new LocalOverlay(pair[0].GetString()!, pair[1].GetInt32()));
        Assert.Throws<ArgumentException>(() => new LocalOverlay(null!, 80));
        Assert.Throws<ArgumentException>(() => new LocalOverlay(new string('a', 161), 80));
        Assert.Throws<ArgumentException>(() => new LocalOverlay("\ud800", 80));
        Assert.Contains("界", new LocalOverlay("界", 3).Draw(), StringComparison.Ordinal);
        foreach (var row in spec.GetProperty("cases").EnumerateArray())
        {
            var overlay = new LocalOverlay(spec.GetProperty("prompt").GetString()!, spec.GetProperty("cols").GetInt32());
            var chunks = row.GetProperty("hex");
            var key = row.GetProperty("key").GetString();
            for (var i = 0; i < chunks.GetArrayLength(); ++i)
            {
                Assert.Equal(spec.GetProperty("draw").GetString(), overlay.Draw());
                var result = chunks[i].GetString() is string hex ? overlay.Feed(Convert.FromHexString(hex)) : overlay.Cancel();
                Assert.Equal(i + 1 < chunks.GetArrayLength() || key is null ? null : key, result.Key);
                Assert.Equal(i + 1 < chunks.GetArrayLength() ? "pending" : key is null ? "cancelled" : "key", result.Kind);
            }
            Assert.Equal("", overlay.Draw());
            Assert.Equal(new OverlayEvent("cancelled"), overlay.Feed("y"u8));
            var screen = spec.GetProperty("repaint").GetString()!;
            Assert.Equal(screen, overlay.Restore(screen));
            Assert.Equal("", overlay.Restore("stale"));
        }
    }
}
