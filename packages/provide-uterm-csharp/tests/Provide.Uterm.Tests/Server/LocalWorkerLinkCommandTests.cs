//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections.Concurrent;
using System.Net;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Shell;

namespace Provide.Uterm.Tests.Server;

/// <summary>What the commands of a hosted session that take their time do to the session: nothing.</summary>
public class LocalWorkerLinkCommandTests
{
    private const string WorkerId = "slow";
    private const string Lease = "held";
    private static readonly TimeSpan Soon = TimeSpan.FromSeconds(10);

    private sealed class Viewer : IWorkerWs
    {
        private readonly ControlFrameDecoder _decoder = new();
        private readonly ConcurrentQueue<string> _shown = new();

        public string Shown => string.Concat(_shown);

        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default)
        {
            lock (_decoder)
            {
                foreach (var output in _decoder.Feed(payload).OfType<DataChunk>()) _shown.Enqueue(output.Data);
            }

            return Task.CompletedTask;
        }
    }

    /// <summary>A web that answers when it is told to, and notes the requests that were given up.</summary>
    private sealed class Web : HttpMessageHandler
    {
        public TaskCompletionSource<string> Answer { get; } = new(TaskCreationOptions.RunContinuationsAsynchronously);
        public TaskCompletionSource Asked { get; } = new(TaskCreationOptions.RunContinuationsAsynchronously);
        public TaskCompletionSource GivenUp { get; } = new(TaskCreationOptions.RunContinuationsAsynchronously);

        protected override async Task<HttpResponseMessage> SendAsync(
            HttpRequestMessage request, CancellationToken cancellationToken)
        {
            Asked.TrySetResult();
            try
            {
                return new HttpResponseMessage(HttpStatusCode.OK)
                {
                    Content = new StringContent(await Answer.Task.WaitAsync(cancellationToken)),
                };
            }
            catch (OperationCanceledException)
            {
                GivenUp.TrySetResult();
                throw;
            }
        }
    }

    private static async Task<(TermHub Hub, LocalWorkerLink Link, Viewer Viewer)> AttachAsync(Web web)
    {
        var hub = new TermHub(new TermHubConfig { BrowserSendTimeout = TimeSpan.FromSeconds(1) });
        var connector = new UshellConnector(WorkerId, new UshellConnectorConfig
        {
            HttpClient = new HttpClient(web),
        });
        await connector.OpenAsync(default);
        var link = new LocalWorkerLink(hub, WorkerId, connector);
        Assert.True(await link.AttachAsync(InputModes.Hijack));
        var viewer = new Viewer();
        hub.Conn.RegisterBrowser(WorkerId, viewer, "viewer");
        return (hub, link, viewer);
    }

    private static Task SeenAsync(Viewer viewer, string text) => SeenAsync(() => viewer.Shown.Contains(text, StringComparison.Ordinal));

    private static async Task SeenAsync(Func<bool> seen)
    {
        using var limit = new CancellationTokenSource(Soon);
        while (!seen()) await Task.Delay(5, limit.Token);
    }

    private static async Task TypeAsync(TermHub hub, string text) =>
        Assert.True((await hub.Conn.SendRestInputAsync(WorkerId, Lease, text)).Ok);

    [Fact]
    public async Task A_command_that_takes_longer_than_a_send_may_does_not_end_the_session()
    {
        var web = new Web();
        var (hub, link, viewer) = await AttachAsync(web);

        Assert.True((await hub.Lease.TryAcquireRestAsync(WorkerId, "holder", 60, Lease, hub.Clock.Monotonic())).Ok);
        await TypeAsync(hub, "fetch http://example.test/\r");
        await web.Asked.Task.WaitAsync(Soon);
        await TypeAsync(hub, "no_such_thing\r"); // waits for its turn, but not the sender
        await Task.Delay(hub.BrowserSendTimeout + LocalWorkerLink.AtOnce);
        Assert.True(link.IsActive);
        Assert.DoesNotContain("no_such_thing", viewer.Shown, StringComparison.Ordinal);

        web.Answer.SetResult("at last");
        await SeenAsync(viewer, "unknown command");
        Assert.InRange(viewer.Shown.IndexOf("at last", StringComparison.Ordinal), 0, viewer.Shown.IndexOf("unknown command", StringComparison.Ordinal));
        Assert.True(link.IsActive);
        await link.DetachAsync();
    }

    /// <summary>A page that takes one frame only when it is let to, and any other at once.</summary>
    private sealed class SlowViewer(string slowOn) : IWorkerWs
    {
        private readonly ConcurrentQueue<string> _taken = new();

        public TaskCompletionSource Reached { get; } = new(TaskCreationOptions.RunContinuationsAsynchronously);
        public TaskCompletionSource Go { get; } = new(TaskCreationOptions.RunContinuationsAsynchronously);
        public string Taken => string.Concat(_taken);

        public async Task SendTextAsync(string payload, CancellationToken cancellationToken = default)
        {
            if (payload.Contains(slowOn, StringComparison.Ordinal))
            {
                Reached.TrySetResult();
                await Go.Task.WaitAsync(cancellationToken);
            }

            _taken.Enqueue(payload);
        }
    }

    [Fact]
    public async Task What_two_commands_answer_is_shown_in_their_order()
    {
        var hub = new TermHub(new TermHubConfig { BrowserSendTimeout = Soon });
        var connector = new UshellConnector(WorkerId);
        await connector.OpenAsync(default);
        var link = new LocalWorkerLink(hub, WorkerId, connector);
        Assert.True(await link.AttachAsync(InputModes.Hijack));
        var viewer = new SlowViewer("first_thing");
        hub.Conn.RegisterBrowser(WorkerId, viewer, "viewer");

        await link.SendTextAsync("first_thing\r");
        await viewer.Reached.Task.WaitAsync(Soon);
        await link.SendTextAsync("second_thing\r");

        Assert.DoesNotContain(
            hub.Router.GetRecentEvents(WorkerId, 100),
            kept => kept["data"] is Dictionary<string, object?> data && data.GetValueOrDefault("data") is string text && text.Contains("second_thing", StringComparison.Ordinal));
        viewer.Go.SetResult();
        await SeenAsync(() => viewer.Taken.Contains("second_thing", StringComparison.Ordinal));
        Assert.InRange(viewer.Taken.IndexOf("first_thing", StringComparison.Ordinal), 0, viewer.Taken.IndexOf("second_thing", StringComparison.Ordinal));
        await link.DetachAsync();
    }

    [Fact]
    public async Task A_command_ends_with_its_session()
    {
        var web = new Web();
        var (_, link, viewer) = await AttachAsync(web);
        var sent = link.SendTextAsync("fetch http://example.test/\r");
        await web.Asked.Task.WaitAsync(Soon);

        await link.DetachAsync().WaitAsync(Soon);

        await web.GivenUp.Task.WaitAsync(Soon);
        await sent.WaitAsync(Soon);
        Assert.DoesNotContain("fetch", viewer.Shown, StringComparison.Ordinal);
    }

    [Fact]
    public async Task Too_much_text_waiting_holds_its_sender_up()
    {
        var web = new Web();
        var (_, link, _) = await AttachAsync(web);
        await link.SendTextAsync("fetch http://example.test/\r");

        var crowded = link.SendTextAsync(new string('x', LocalWorkerLink.MaxWaitingChars + 1));
        await Task.Delay(LocalWorkerLink.AtOnce * 2);
        Assert.False(crowded.IsCompleted);

        web.Answer.SetResult("");
        await crowded.WaitAsync(Soon);
        await link.DetachAsync();
    }

    [Fact]
    public async Task An_animation_reaches_those_who_watch_until_the_session_ends()
    {
        var web = new Web();
        web.Answer.SetResult("{\"version\":2}\n[0,\"o\",\"one \"]\n[0.01,\"o\",\"two \"]\n");
        var (hub, link, viewer) = await AttachAsync(web);
        using var over = new CancellationTokenSource();
        var served = link.ServeAsync(over.Token);

        await link.SendTextAsync("cast --fps 100 http://example.test/\r");
        await SeenAsync(viewer, "one two " + ShellOutput.Prompt);

        await link.SendTextAsync("cast --loop --fps 100 http://example.test/\r");
        await SeenAsync(viewer, "one two " + ShellOutput.ClearScreen + "one two " + ShellOutput.ClearScreen);
        await over.CancelAsync();
        Assert.Equal(LinkEnd.Stopped, await served.WaitAsync(Soon));
        await link.DetachAsync();
        await Task.Delay(50);
        var last = viewer.Shown;
        await Task.Delay(100);
        Assert.Equal(last, viewer.Shown);
        Assert.Null(hub.Registry.Get(WorkerId)?.WorkerWs);
    }
}
