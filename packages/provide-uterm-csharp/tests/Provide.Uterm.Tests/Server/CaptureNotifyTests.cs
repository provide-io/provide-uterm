//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.Sockets;
using System.Text;
using System.Text.Json;
using Provide.Uterm.Platform;
using Provide.Uterm.Server;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

public sealed class CaptureNotifyTests
{
    [Fact]
    public async Task An_idle_peer_cannot_turn_a_partial_line_into_a_login_by_timing_out()
    {
        if (OperatingSystem.IsWindows()) return;
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(15));
        var ct = limit.Token;
        var folder = Directory.CreateTempSubdirectory("notify-");
        try
        {
            var path = Path.Combine(folder.FullName, "pam.sock");
            var received = new List<PamEvent>();
            var warnings = new List<string>();
            var notify = new PamNotify(null, login => { received.Add(login); return Task.CompletedTask; }, warnings.Add);
            using var listener = await Provide.Uterm.Pty.CaptureSocket.BindAsync(path, 384, ct);
            var serving = notify.ListenAsync(listener, ct);
            try
            {
                using var peer = new Socket(AddressFamily.Unix, SocketType.Stream, ProtocolType.Unspecified);
                await peer.ConnectAsync(new UnixDomainSocketEndPoint(path), ct);
                using var stream = new NetworkStream(peer, ownsSocket: false);
                await stream.WriteAsync("""{"event":"open","username":"ada","pid":41}"""u8.ToArray(), ct);
                Assert.Equal(0, await stream.ReadAsync(new byte[1], ct));
            }
            finally
            {
                await limit.CancelAsync();
                await serving;
            }
            Assert.Empty(received);
            Assert.Empty(warnings);
        }
        finally { folder.Delete(true); }
    }

    [Fact]
    public async Task A_failed_capture_start_releases_the_already_bound_notification_socket()
    {
        if (!(OperatingSystem.IsMacOS() || OperatingSystem.IsLinux())) return;
        var dir = Directory.CreateTempSubdirectory("pam-");
        try
        {
            var path = Path.Combine(dir.FullName, "notify.sock");
            await using var world = await C100Server.StartAsync(new()
            {
                Start = false,
                Configure = cfg =>
                {
                    cfg.Pam.Mode = "capture";
                    cfg.Pam.NotifySocket = path;
                },
                Hub = cfg => cfg.OnLog = (_, message) =>
                {
                    if (message.StartsWith("pam_capture_adopt ", StringComparison.Ordinal))
                        throw new InvalidOperationException("capture log unavailable");
                },
            });
            var error = await Assert.ThrowsAsync<InvalidOperationException>(() => world.Server.StartAsync());
            Assert.Equal("capture log unavailable", error.Message);
            Assert.False(File.Exists(path));
        }
        finally { dir.Delete(true); }
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task An_interrupted_listener_warns_only_on_unexpected_shutdown(bool cancelled)
    {
        if (!(OperatingSystem.IsMacOS() || OperatingSystem.IsLinux())) return;
        var dir = Directory.CreateTempSubdirectory("pam-");
        try
        {
            var path = Path.Combine(dir.FullName, "notify.sock");
            using var listener = await Provide.Uterm.Pty.CaptureSocket.BindAsync(path, 384, CancellationToken.None);
            var warnings = new List<string>();
            var notify = new PamNotify(null, _ => Task.CompletedTask, warnings.Add);
            var listening = notify.ListenAsync(listener, new CancellationToken(cancelled));
            if (!cancelled) listener.Dispose();
            await listening.WaitAsync(TimeSpan.FromSeconds(5));
            if (cancelled) Assert.Empty(warnings);
            else Assert.Equal(["pam_notify_listener_failed"], warnings);
            Assert.False(File.Exists(path));
        }
        finally { dir.Delete(true); }
    }

    [Fact]
    public async Task An_empty_peer_allowlist_closes_the_connection_without_processing_input()
    {
        if (!(OperatingSystem.IsMacOS() || OperatingSystem.IsLinux())) return;
        var dir = Directory.CreateTempSubdirectory("pam-");
        try
        {
            var path = Path.Combine(dir.FullName, "notify.sock");
            await using var world = await C100Server.StartAsync(new() { Configure = cfg =>
            {
                cfg.Sessions.Clear();
                cfg.Pam.Mode = "capture";
                cfg.Pam.NotifySocket = path;
                cfg.Pam.RequirePeerUids = [];
            } });
            using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(5));
            using var client = new Socket(AddressFamily.Unix, SocketType.Stream, ProtocolType.Unspecified);
            await client.ConnectAsync(new UnixDomainSocketEndPoint(path), limit.Token);
            Assert.Equal(0, await client.ReceiveAsync(new byte[1], SocketFlags.None, limit.Token));
            Assert.Empty(world.Deps.Registry.ListWithDefinitions());
        }
        finally { dir.Delete(true); }
    }

    [Fact]
    public async Task Only_the_selected_peer_can_open_a_confined_capture_until_close()
    {
        if (!(OperatingSystem.IsMacOS() || OperatingSystem.IsLinux())) return;
        var dir = Directory.CreateTempSubdirectory("pam-");
        try
        {
            var path = Path.Combine(dir.FullName, "notify.sock");
            var socket = Path.Combine(dir.FullName, "output.sock");
            var pid = Environment.ProcessId;
            string Line(string kind, string capture) => JsonSerializer.Serialize(new
            {
                @event = kind, username = "ada", tty = "tty1", pid, mode = "capture", capture_socket = capture,
            }) + "\n";
            using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(12));
            var ct = limit.Token;
            await using (var world = await C100Server.StartAsync(new() { Configure = cfg =>
            {
                cfg.Sessions.Clear();
                cfg.Pam.Mode = "capture";
                cfg.Pam.NotifySocket = path;
                cfg.Pam.RequirePeerUids = [UnixFiles.User];
                cfg.Pam.CaptureOwner = "none";
                cfg.Pam.CaptureSocketMode = 432;
            } }))
            {
                Assert.Equal(Golden("pamevent_golden.json", "socket_mode").GetInt32(), UnixFiles.Look(path).Found.Permissions);
                using var client = new Socket(AddressFamily.Unix, SocketType.Stream, ProtocolType.Unspecified);
                await client.ConnectAsync(new UnixDomainSocketEndPoint(path), ct);
                using var stream = new NetworkStream(client, ownsSocket: false);
                var bad = "bad json\n" + new string('x', Golden("pamevent_golden.json", "max_line").GetInt32()) + "\n";
                var occupied = Path.Combine(dir.FullName, "occupied");
                await File.WriteAllTextAsync(occupied, "untouched", ct);
                var events = bad + Line("open", path + "/../elsewhere") + Line("open", occupied) + Line("open", socket);
                await stream.WriteAsync(Encoding.UTF8.GetBytes(events), ct);
                while (UnixFiles.Look(socket).Found.Permissions != 432) await Task.Delay(5, ct);
                Assert.Equal("untouched", await File.ReadAllTextAsync(occupied, ct));
                var def = Assert.Single(world.Deps.Registry.ListWithDefinitions()).Definition!;
                Assert.Equal("hijack", def.InputMode);
                Assert.Null(def.Owner);
                await stream.WriteAsync(Encoding.UTF8.GetBytes(Line("close", socket)), ct);
                while (File.Exists(socket)) await Task.Delay(5, ct);
                Assert.Empty(world.Deps.Registry.ListWithDefinitions());
            }
            Assert.False(File.Exists(path));
            using var caller = new Socket(AddressFamily.Unix, SocketType.Stream, ProtocolType.Unspecified);
            Assert.True(PamNotify.Allowed(caller, null));
            Assert.False(PamNotify.Allowed(caller, []));
            Assert.False(PamNotify.Allowed(caller, [UnixFiles.User + 1]));
        }
        finally { dir.Delete(true); }
    }

    [Fact]
    public async Task A_failing_handler_does_not_hide_the_final_unterminated_message()
    {
        if (OperatingSystem.IsWindows()) return;
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(10));
        var folder = Directory.CreateTempSubdirectory("notify-");
        try
        {
            var ct = limit.Token;
            var path = Path.Combine(folder.FullName, "pam.sock");
            var last = new TaskCompletionSource<PamEvent>(TaskCreationOptions.RunContinuationsAsynchronously);
            var warnings = new List<string>();
            var notify = new PamNotify(null, login =>
            {
                if (login.Event == "open") throw new IOException("test");
                last.TrySetResult(login);
                return Task.CompletedTask;
            }, warnings.Add);
            using var listener = await Provide.Uterm.Pty.CaptureSocket.BindAsync(path, 384, ct);
            var serving = notify.ListenAsync(listener, ct);
            try
            {
                using var peer = new Socket(AddressFamily.Unix, SocketType.Stream, ProtocolType.Unspecified);
                await peer.ConnectAsync(new UnixDomainSocketEndPoint(path), ct);
                var line = """
                    {"event":"open","username":"ada","pid":41}
                    {"event":"close","username":"ada","pid":41}
                    """;
                using var stream = new NetworkStream(peer, ownsSocket: false);
                await stream.WriteAsync(Encoding.UTF8.GetBytes(line), ct);
                peer.Shutdown(SocketShutdown.Send);
                Assert.Equal("close", (await last.Task.WaitAsync(ct)).Event);
                Assert.Equal(["pam_notify_handler_failed"], warnings);
            }
            finally
            {
                await limit.CancelAsync();
                await serving;
            }
        }
        finally { folder.Delete(true); }
    }

    [Fact]
    public async Task Invalid_login_cannot_start_the_server_account_and_a_close_still_reaches_the_relay()
    {
        if (!(OperatingSystem.IsMacOS() || OperatingSystem.IsLinux())) return;
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(10));
        var ct = limit.Token;
        var dir = Directory.CreateTempSubdirectory("pam-");
        try
        {
            var path = Path.Combine(dir.FullName, "pam.sock");
            await using var relay = new TinyHttpServer();
            await using var world = await C100Server.StartAsync(new() { Configure = cfg =>
            {
                cfg.Sessions.Clear();
                cfg.Pam.NotifySocket = path;
                cfg.Pam.Mode = "notify";
                cfg.Pam.AutoSession = true;
                cfg.Pam.AutoSessionCommand = "/unused";
                cfg.Pam.RelayUrl = relay.Url("");
                cfg.Pam.RelayToken = Guid.NewGuid().ToString("N");
            } });
            using var peer = new Socket(AddressFamily.Unix, SocketType.Stream, ProtocolType.Unspecified);
            await peer.ConnectAsync(new UnixDomainSocketEndPoint(path), ct);
            using var stream = new NetworkStream(peer, ownsSocket: false);
            foreach (var kind in new[] { "open", "close" })
            {
                var line = JsonSerializer.Serialize(new { @event = kind, username = "invalid user", pid = 11 });
                await stream.WriteAsync(Encoding.UTF8.GetBytes(line + "\n"), ct);
                var request = await relay.Requests.Reader.ReadAsync(ct);
                Assert.StartsWith("POST /api/pam-events ", request, StringComparison.Ordinal);
                using var json = JsonDocument.Parse(request[(request.IndexOf('\n') + 1)..]);
                Assert.Equal(kind, Text(json.RootElement, "event"));
                Assert.Equal(kind == "open", json.RootElement.TryGetProperty("mode", out _));
                Assert.Empty(world.Deps.Registry.ListWithDefinitions());
            }

            // macOS cannot switch users. The isolated Linux image has no account
            // by this name. Neither may fall back to the server's own identity.
            if (OperatingSystem.IsMacOS() || Environment.GetEnvironmentVariable("UTERM_ISOLATED_NSS") == "1")
            {
                const string missing = "uterm_synthetic_no_account";
                if (OperatingSystem.IsLinux())
                    Assert.Throws<ArgumentException>(() => Provide.Uterm.Pty.PtyAccount.ForProgram(
                        new Dictionary<string, object?> { ["username"] = missing }));
                var line = JsonSerializer.Serialize(new { @event = "open", username = missing, pid = 75 });
                await stream.WriteAsync(Encoding.UTF8.GetBytes(line + "\n"), ct);
                Assert.StartsWith("POST /api/pam-events ", await relay.Requests.Reader.ReadAsync(ct), StringComparison.Ordinal);
                Assert.Empty(world.Deps.Registry.ListWithDefinitions());
            }
        }
        finally { dir.Delete(true); }
    }
}
