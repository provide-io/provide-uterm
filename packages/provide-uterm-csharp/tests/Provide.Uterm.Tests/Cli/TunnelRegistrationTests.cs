//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.TunnelClient;

namespace Provide.Uterm.Tests.Cli;

public sealed class TunnelRegistrationTests
{
    [Fact]
    public async Task Answers_have_byte_depth_and_field_type_limits()
    {
        var directory = new DirectoryInfo(AppContext.BaseDirectory);
        while (!File.Exists(Path.Combine(directory.FullName, "spec", "tunnel_registration.json")))
            directory = directory.Parent ?? throw new FileNotFoundException("Missing registration corpus");
        using var corpus = JsonDocument.Parse(await File.ReadAllTextAsync(Path.Combine(directory.FullName, "spec", "tunnel_registration.json")));
        Assert.Equal(9, corpus.RootElement.GetArrayLength());
        await using var desk = await TunnelDesk.OpenAsync();
        foreach (var row in corpus.RootElement.EnumerateArray())
        {
            var body = row.GetProperty("body").GetString() + new string(' ', row.GetProperty("padding").GetInt32());
            desk.Refusal = (200, body);
            var request = RegisterAsync(desk);
            if (row.GetProperty("accept").GetBoolean())
                Assert.EndsWith("/ws", (await request).Endpoint, StringComparison.Ordinal);
            else
                await Assert.ThrowsAsync<InvalidOperationException>(() => request);
        }
    }

    [Fact]
    public async Task Error_details_are_bounded_and_safe_to_print()
    {
        await using var desk = await TunnelDesk.OpenAsync();
        foreach (var (body, detail) in new[]
        {
            ("no\u001b[2J\nthanks", "no[2Jthanks"),
            (new string('x', 2049), new string('x', 2048)),
            (new string('x', 65537), ""),
        })
        {
            desk.Refusal = (403, body);
            var error = await Assert.ThrowsAsync<InvalidOperationException>(() => RegisterAsync(desk));
            Assert.Equal("tunnel creation failed (HTTP 403): " + detail, error.Message);
        }
    }

    private static Task<TunnelAnswer> RegisterAsync(TunnelDesk desk) =>
        TunnelRegistration.CreateAsync(desk.Url, "share", "terminal", "sample", null, null, CancellationToken.None);
}
