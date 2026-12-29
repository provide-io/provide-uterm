//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Defaults;

namespace Provide.Uterm.Tests;

public class DefaultsTests
{
    [Fact]
    public void Ports_MatchPythonGoDefaults()
    {
        Assert.Equal(2102, TerminalDefaults.TelnetPort);
        Assert.Equal(8780, TerminalDefaults.ServerPort);
        Assert.Equal(8765, TerminalDefaults.ProxyPort);
        Assert.Equal("127.0.0.1", TerminalDefaults.ServerHost);
        Assert.Equal("/ws/terminal", TerminalDefaults.ProxyWsPath);
    }

    // provide.uterm.defaults.TerminalDefaults, by reflection so a missing
    // constant fails here rather than failing the build.
    [Theory]
    [InlineData("WsOpenTimeout", 10.0)]
    [InlineData("SnapshotPushDebounceS", 0.1)]
    [InlineData("MaxEventDataChars", 8192)]
    public void Transport_defaults_match_the_reference(string name, object expected) =>
        Assert.Equal(expected, typeof(TerminalDefaults).GetField(name)?.GetRawConstantValue());

    [Fact]
    public void Hub_event_cap_defaults_to_the_shared_constant()
    {
        Assert.Equal(TerminalDefaults.MaxEventDataChars, new global::Provide.Uterm.Hub.TermHubConfig().MaxEventDataChars);
        Assert.Equal(TerminalDefaults.MaxEventDataChars, new global::Provide.Uterm.Hub.TermHub(new global::Provide.Uterm.Hub.TermHubConfig { MaxEventDataChars = 0 }).MaxEventDataChars);
    }

    [Fact]
    public void TokenFile_EndsWithSessionToken()
    {
        var path = TerminalDefaults.TokenFile();
        Assert.EndsWith(Path.Combine(".uterm", "session_token"), path);
    }
}
