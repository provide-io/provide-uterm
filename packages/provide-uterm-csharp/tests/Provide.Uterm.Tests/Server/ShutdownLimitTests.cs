//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Hosting;
using Microsoft.Extensions.Options;
using Provide.Uterm.Cli;
using Provide.Uterm.Defaults;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.Server;

/// <summary>Whoever is still there when a server shuts down is waited for, but not for long.</summary>
public sealed class ShutdownLimitTests
{
    [Fact]
    public async Task Open_connections_have_ten_seconds()
    {
        Assert.Equal(10, TerminalDefaults.ShutdownLimitS);
        await using var server = await C100Server.StartAsync(new() { Start = false });
        await using var proxy = ProxyCommand.Build(new ProxyCommand.Options());
        foreach (var app in new[] { server.Server.Build([server.BaseUrl]), proxy })
        {
            Assert.Equal(
                TimeSpan.FromSeconds(TerminalDefaults.ShutdownLimitS), app.Services.GetRequiredService<IOptions<HostOptions>>().Value.ShutdownTimeout);
        }
    }
}
