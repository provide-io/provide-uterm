//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;

namespace Provide.Uterm.Tests.Hub;

/// <summary>
/// What is held for a browser that is still being greeted, and what becomes of it when the
/// output policy or the browser fails. What is held at all is in the corpus that
/// <see cref="SlowBrowserGoldenTests"/> replays.
/// </summary>
public sealed class StartupBroadcastWindowTests
{
    private const string WorkerId = "w1";

    private static Dictionary<string, object?> HttpReq(string id, string url) => new()
    {
        ["type"] = "http_req",
        ["id"] = id,
        ["method"] = "GET",
        ["url"] = url,
        ["_channel"] = "http",
    };

    private static (TermHub Hub, CaptureSocket Browser) Pending(IOutputPolicyGate? policy = null, string role = "viewer")
    {
        var hub = new TermHub(new TermHubConfig { OutputPolicyGate = policy });
        hub.Conn.RegisterWorker(WorkerId, new CaptureSocket());
        var browser = new CaptureSocket();
        hub.Conn.RegisterBrowser(WorkerId, browser, role, deferBroadcast: true);
        return (hub, browser);
    }

    private static List<string> UrlsSeen(CaptureSocket browser, params string[] urls) =>
        browser.Messages
            .SelectMany(message => urls.Where(url => message.Contains(url, StringComparison.Ordinal)))
            .ToList();

    /// <summary>
    /// security_output_golden.json: a held screen goes through the output policy for
    /// the role of the browser it is released to, as a live one does.
    /// </summary>
    [Fact]
    public async Task TheWindowReleasesWhatTheReferenceReleases()
    {
        var rows = JsonDocument.Parse(File.ReadAllText(TestData.PathTo("security_output_golden.json")))
            .RootElement.GetProperty("startup_window").EnumerateArray().ToList();
        Assert.Equal(6, rows.Count);
        foreach (var row in rows)
        {
            var (hub, browser) = Pending(
                RoleOutputPolicy.Of(row.GetProperty("policy")), row.GetProperty("role").GetString()!);
            foreach (var frame in row.GetProperty("broadcast").EnumerateArray())
            {
                await hub.Conn.BroadcastToBrowsersAsync(WorkerId, ControlChannelCodec.JsonElementToDictionary(frame));
            }

            Assert.Empty(browser.Messages);
            await hub.Conn.ActivateBrowserBroadcastsAsync(WorkerId, browser);

            // By value: a whole number leaves this port as 1 where Python writes 1.0.
            var sent = JsonSerializer.SerializeToElement(Frames(browser));
            Assert.True(JsonElement.DeepEquals(row.GetProperty("released"), sent), sent.GetRawText());
        }
    }

    private static List<Dictionary<string, object?>> Frames(CaptureSocket browser)
    {
        var decoder = new ControlFrameDecoder();
        return browser.Messages.SelectMany(m => decoder.Feed(m)).Select(c => c is ControlChunk control
            ? control.Control
            : new Dictionary<string, object?> { ["type"] = "term", ["data"] = ((DataChunk)c).Data }).ToList();
    }

    /// <summary>A policy that fails must not let the screen out as it is; the connection ends with it.</summary>
    [Fact]
    public async Task AHeldScreenIsNotReleasedWhenThePolicyFails()
    {
        var policy = RoleOutputPolicy.Hiding("viewer");
        var (hub, browser) = Pending(policy);
        await hub.Conn.BroadcastToBrowsersAsync(WorkerId, Screen("SECRET-1"));
        policy.Fails = new InvalidOperationException("no answer");

        await Assert.ThrowsAsync<InvalidOperationException>(
            () => hub.Conn.ActivateBrowserBroadcastsAsync(WorkerId, browser));

        Assert.Empty(browser.Messages);
    }

    private static Dictionary<string, object?> Screen(string text) => new() { ["type"] = "snapshot", ["screen"] = text };

    /// <summary>Each role gets its own copy of what the terminal shows, and the policy is asked once for each.</summary>
    [Theory]
    [InlineData("term", "data")]
    [InlineData("snapshot", "screen")]
    [InlineData("analysis", "formatted")]
    public async Task ALiveFrameIsRedactedForEachRole(string type, string field)
    {
        var policy = RoleOutputPolicy.Hiding("viewer");
        var hub = new TermHub(new TermHubConfig { OutputPolicyGate = policy });
        hub.Conn.RegisterWorker(WorkerId, new CaptureSocket());
        var viewers = new[] { new CaptureSocket(), new CaptureSocket() };
        var admin = new CaptureSocket();
        foreach (var viewer in viewers) hub.Conn.RegisterBrowser(WorkerId, viewer, "viewer");
        hub.Conn.RegisterBrowser(WorkerId, admin, "admin");
        var frame = new Dictionary<string, object?> { ["type"] = type, [field] = "code SECRET-1" };

        await hub.Conn.BroadcastToBrowsersAsync(WorkerId, frame);

        Assert.All(viewers, viewer => Assert.Equal("code [hidden]", Assert.Single(Frames(viewer))[field]));
        Assert.Equal("code SECRET-1", Assert.Single(Frames(admin))[field]);
        Assert.Equal("code SECRET-1", frame[field]);
        Assert.Equal([("viewer", "output"), ("admin", "output")], policy.Asked.Select(a => (a.Role, a.Action)));
    }

    [Fact]
    public async Task ThePolicyIsNotAskedAboutFramesThatShowNoTerminal()
    {
        var policy = RoleOutputPolicy.Hiding("viewer");
        var (hub, browser) = Pending(policy);
        await hub.Conn.ActivateBrowserBroadcastsAsync(WorkerId, browser);

        await hub.Conn.BroadcastToBrowsersAsync(WorkerId, HttpReq("r1", "/SECRET-1"));

        Assert.Equal("/SECRET-1", Assert.Single(Frames(browser))["url"]);
        Assert.Empty(policy.Asked);
    }

    [Fact]
    public async Task ALiveFrameIsSentToNobodyWhenThePolicyFails()
    {
        var policy = RoleOutputPolicy.Hiding("viewer");
        policy.Fails = new InvalidOperationException("no answer");
        var (hub, browser) = Pending(policy);
        await hub.Conn.ActivateBrowserBroadcastsAsync(WorkerId, browser);

        await Assert.ThrowsAsync<InvalidOperationException>(
            () => hub.Conn.BroadcastToBrowsersAsync(WorkerId, Screen("SECRET-1")));

        Assert.Empty(browser.Messages);
    }

    [Fact]
    public async Task ActivatedBrowserReceivesInspectFramesDirectly()
    {
        var (hub, browser) = Pending();
        await hub.Conn.ActivateBrowserBroadcastsAsync(WorkerId, browser);

        await hub.Conn.BroadcastToBrowsersAsync(WorkerId, HttpReq("r1", "/api/users"));

        Assert.Single(UrlsSeen(browser, "/api/users"));
    }

    [Fact]
    public async Task DisconnectingBrowserDropsItsBacklog()
    {
        // Nothing will ever flush it, so holding it is a leak.
        var (hub, browser) = Pending();
        await hub.Conn.BroadcastToBrowsersAsync(WorkerId, HttpReq("r1", "/api/users"));

        hub.Conn.CleanupBrowser(WorkerId, browser);
        await hub.Conn.ActivateBrowserBroadcastsAsync(WorkerId, browser);

        Assert.Empty(browser.Messages);
    }

    [Fact]
    public async Task SocketThatCannotTakeItsBacklogDropsIt()
    {
        // Pending is the right resting state for a socket that just failed a
        // write: the broadcast path skips it rather than retrying into a dead
        // connection, and the disconnect path clears both.
        var hub = new TermHub(new TermHubConfig());
        hub.Conn.RegisterWorker(WorkerId, new CaptureSocket());
        var browser = new FailingSocket();
        hub.Conn.RegisterBrowser(WorkerId, browser, "viewer", deferBroadcast: true);
        await hub.Conn.BroadcastToBrowsersAsync(WorkerId, HttpReq("r1", "/api/users"));

        await hub.Conn.ActivateBrowserBroadcastsAsync(WorkerId, browser);

        // Nothing left to retry, and a second activate is a no-op rather than
        // a second doomed send.
        Assert.Equal(1, browser.Attempts);
        await hub.Conn.ActivateBrowserBroadcastsAsync(WorkerId, browser);
        Assert.Equal(1, browser.Attempts);
    }

    private sealed class FailingSocket : IWorkerWs
    {
        public int Attempts { get; private set; }

        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default)
        {
            Attempts++;
            throw new InvalidOperationException("socket gone");
        }
    }

    private sealed class CaptureSocket : IWorkerWs
    {
        public List<string> Messages { get; } = new();

        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default)
        {
            Messages.Add(payload);
            return Task.CompletedTask;
        }
    }
}
