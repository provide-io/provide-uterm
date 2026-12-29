//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Shell;

namespace Provide.Uterm.Tests.Shell;

/// <summary>The shell as a session's connector, beside what the corpora of its screen and its animations hold.</summary>
public class UshellConnectorTests
{
    [Fact]
    public async Task It_greets_once_and_only_while_somebody_can_follow()
    {
        var c = new UshellConnector("s1");
        Assert.False(c.IsConnected());
        Assert.Empty(c.Poll());
        await c.OpenAsync(default);
        Assert.True(c.IsConnected());
        c.HandleControl("flow_pause");
        Assert.Empty(c.Poll());
        Assert.False(c.WaitForOutputAsync(default).IsCompleted);
        Assert.Empty(c.HandleControl("flow_resume"));
        Assert.True(c.WaitForOutputAsync(default).IsCompleted);

        var welcome = c.Poll();
        Assert.Equal(["worker_hello", "term"], welcome.Select(one => one["type"]));
        Assert.Equal("open", welcome[0]["input_mode"]);
        Assert.Equal(ShellOutput.Banner + ShellOutput.Prompt, welcome[1]["data"]);
        Assert.False(c.WaitForOutputAsync(default).IsCompleted);
        Assert.Empty(c.Poll());

        await c.EndAsync();
        Assert.False(c.IsConnected());
        Assert.True(c.WaitForOutputAsync(default).IsCompleted);
    }

    [Fact]
    public async Task It_has_a_picture_for_whoever_asks_and_obeys_no_hijack()
    {
        var c = new UshellConnector("s1", new UshellConnectorConfig { DisplayName = "Pretty" });
        Assert.Equal(("s1", "Pretty"), (c.SessionId, c.DisplayName));
        await c.OpenAsync(default);
        c.Poll();
        await c.AnswerInputAsync("it's", default);
        Assert.Equal(ShellOutput.Banner + ShellOutput.Prompt + "it's", Assert.Single(c.HandleControl("snapshot_request"))["screen"]);
        foreach (var action in new[] { "pause", "resume", "step" }) Assert.Empty(c.HandleControl(action));
        Assert.Equal("hijack", Assert.Single(c.SetMode("hijack"))["input_mode"]);
        Assert.Equal("[ushell analysis — session: s1]\nconnected: True\ncurrent_line: \"it's\"", c.GetAnalysis());
    }
}
