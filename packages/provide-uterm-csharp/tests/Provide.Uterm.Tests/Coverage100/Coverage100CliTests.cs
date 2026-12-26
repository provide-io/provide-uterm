//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using System.Text;
using System.Reflection;
using System.Runtime.InteropServices;
using Provide.Uterm.Cli;
using Provide.Uterm.Manager;
using Provide.Uterm.Platform;
using Provide.Uterm.Server;
using Provide.Uterm.TunnelClient;
using Provide.Uterm.Tests.Cli;

namespace Provide.Uterm.Tests.Coverage100;

/// <summary>
/// CLI and manager arms: the Ctrl-C wait, non-<c>--once</c> command paths, the
/// manager's fault path and the share/inspect helpers.
/// </summary>
[Collection("UTERM_TEST_MODE")]
public sealed class Coverage100CliTests
{
    private static ConsoleCancelEventArgs CtrlC() =>
        (ConsoleCancelEventArgs)Activator.CreateInstance(
            typeof(ConsoleCancelEventArgs),
            BindingFlags.NonPublic | BindingFlags.Instance,
            binder: null,
            args: new object[] { ConsoleSpecialKey.ControlC },
            culture: null)!;

    [Fact]
    public async Task Ctrl_c_wait_returns_once_the_keypress_arrives_and_consumes_it()
    {
        // The real subscription is harmless to add and remove in a test host.
        ConsoleCancelEventHandler noop = (_, _) => { };
        ConsoleCancel.Subscribe(noop);
        ConsoleCancel.Unsubscribe(noop);

        var savedSub = ConsoleCancel.Subscribe;
        var savedUnsub = ConsoleCancel.Unsubscribe;
        var subscribed = new TaskCompletionSource<ConsoleCancelEventHandler>(TaskCreationOptions.RunContinuationsAsynchronously);
        ConsoleCancelEventHandler? removed = null;
        ConsoleCancel.Subscribe = h => subscribed.TrySetResult(h);
        ConsoleCancel.Unsubscribe = h => removed = h;
        try
        {
            var waiting = Task.Run(ConsoleCancel.WaitForStop);
            var handler = await subscribed.Task.WaitAsync(TimeSpan.FromSeconds(10));
            Assert.False(waiting.IsCompleted);
            var args = CtrlC();
            handler(null, args);
            await waiting.WaitAsync(TimeSpan.FromSeconds(10));
            Assert.True(args.Cancel);
            Assert.Same(handler, removed);
        }
        finally
        {
            ConsoleCancel.Subscribe = savedSub;
            ConsoleCancel.Unsubscribe = savedUnsub;
        }
    }

    [Fact]
    public async Task The_wait_returns_on_the_signal_that_ends_a_service_and_consumes_it()
    {
        // The real registration is harmless to add and remove in a test host.
        ConsoleCancel.OnTerminate(_ => { }).Dispose();

        var saved = ConsoleCancel.OnTerminate;
        var registered = new TaskCompletionSource<Action<PosixSignalContext>>(TaskCreationOptions.RunContinuationsAsynchronously);
        ConsoleCancel.OnTerminate = h =>
        {
            registered.TrySetResult(h);
            return new MemoryStream();
        };
        try
        {
            var waiting = Task.Run(ConsoleCancel.WaitForStop);
            var handler = await registered.Task.WaitAsync(TimeSpan.FromSeconds(10));
            Assert.False(waiting.IsCompleted);
            var signal = new PosixSignalContext(PosixSignal.SIGTERM);
            handler(signal);
            await waiting.WaitAsync(TimeSpan.FromSeconds(10));
            Assert.True(signal.Cancel);
        }
        finally
        {
            ConsoleCancel.OnTerminate = saved;
        }
    }

    private static T WithWait<T>(Action wait, Func<T> body)
    {
        var saved = Root.WaitForCancel;
        Root.WaitForCancel = wait;
        try
        {
            return body();
        }
        finally
        {
            Root.WaitForCancel = saved;
        }
    }

    [Fact]
    public void Listen_hands_each_telnet_client_to_the_gateway_pump()
    {
        var port = FreePort();
        var o = new StringWriter();
        var code = WithWait(
            () =>
            {
                // While "running": a client connects, and is told that nobody is there upstream.
                using var c = new TcpClient();
                c.Connect(IPAddress.Loopback, port);
                c.ReceiveTimeout = 10_000;
                var shown = "";
                var buffer = new byte[256];
                while (!shown.Contains("reconnecting", StringComparison.Ordinal))
                {
                    var n = c.GetStream().Read(buffer);
                    Assert.NotEqual(0, n);
                    shown += Encoding.Latin1.GetString(buffer, 0, n);
                }
            },
            () => Root.Execute(new[] { "listen", $"ws://127.0.0.1:{FreePort()}/ws", "--bind", "127.0.0.1", "--port", port.ToString() }, o, o));
        Assert.Equal(0, code);
        Assert.Contains("uterm listen  telnet://127.0.0.1:", o.ToString(), StringComparison.Ordinal);
    }

    [Fact]
    public void Server_in_test_mode_prints_the_test_mode_banner()
    {
        var saved = Environment.GetEnvironmentVariable("UTERM_TEST_MODE");
        var savedPath = Environment.GetEnvironmentVariable("UTERM_DEV_TOKEN_PATH");
        var tokenPath = Path.Combine(Path.GetTempPath(), "c100-cli-token-" + Guid.NewGuid().ToString("N"));
        Environment.SetEnvironmentVariable("UTERM_TEST_MODE", "1");
        Environment.SetEnvironmentVariable("UTERM_DEV_TOKEN_PATH", tokenPath);
        try
        {
            var (status, said, errors) = RunningCommand.Until("development token in ", "server", "--host", "127.0.0.1", "--port", "0");
            Assert.Equal((0, ""), (status, said));
            Assert.Contains(TestModeBanner.Warning, errors, StringComparison.Ordinal);
        }
        finally
        {
            Environment.SetEnvironmentVariable("UTERM_TEST_MODE", saved);
            Environment.SetEnvironmentVariable("UTERM_DEV_TOKEN_PATH", savedPath);
            File.Delete(tokenPath);
        }
    }

    [Fact]
    public async Task Manager_handler_fault_answers_500_and_survives_a_500_that_cannot_be_written()
    {
        var mgr = new AgentManager(new ManagerConfig { Host = "127.0.0.1", Port = FreePort() });
        await using var server = new ManagerServer(mgr);
        var statuses = new List<int>();
        server.WriteResponse = (ctx, status, _) =>
        {
            lock (statuses)
            {
                statuses.Add(status);
            }

            if (status == 500)
            {
                ctx.Response.Abort(); // the client sees the connection drop
            }

            throw new IOException("write failed");
        };
        await server.StartAsync();
        using var http = new HttpClient();
        // Whether the aborted response reaches the client as an error or an
        // empty reply depends on the listener implementation; the handler's
        // own path is what is asserted.
        try
        {
            using var _ = await http.GetAsync(server.BaseAddress + "/health");
        }
        catch (HttpRequestException)
        {
        }

        lock (statuses)
        {
            Assert.Equal(new[] { 200, 500 }, statuses);
        }
    }
}
