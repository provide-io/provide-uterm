//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.Sockets;
using System.Text;
using System.Text.Json;
using Provide.Uterm.Pty;
using Provide.Uterm.Server;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Pty;

public sealed class CaptureSocketTests
{
    private const string Corpus = "ptycapture_golden.json";

    [Fact]
    public async Task Shutdown_drains_all_four_live_producers_without_accepting_a_waiting_one()
    {
        if (OperatingSystem.IsWindows()) return;
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(10));
        var ct = limit.Token;
        var folder = Directory.CreateTempSubdirectory("cap-");
        var path = Path.Combine(folder.FullName, "full.sock");
        var capture = new CaptureSocket(path, 384);
        List<Socket> peers = [];
        try
        {
            await capture.OpenAsync(ct);
            for (byte i = 1; i <= 5; i++)
            {
                var peer = new Socket(AddressFamily.Unix, SocketType.Stream, ProtocolType.Unspecified);
                peers.Add(peer);
                await peer.ConnectAsync(new UnixDomainSocketEndPoint(path), ct);
                using var stream = new NetworkStream(peer, ownsSocket: false);
                await stream.WriteAsync(new byte[] { i, 0, 0, 0, 0 }, ct);
                if (i == 5) break;
                await capture.WaitAsync(ct);
                Assert.Equal(i, Assert.Single(capture.Drain()).Channel);
            }

            await capture.EndAsync().WaitAsync(ct);
            Assert.Empty(capture.Drain());
            foreach (var peer in peers.Take(4))
                Assert.Equal(0, await peer.ReceiveAsync(new byte[1], SocketFlags.None, ct));
        }
        finally
        {
            foreach (var peer in peers) peer.Dispose();
            await capture.EndAsync();
            folder.Delete(true);
        }
    }

    [Fact]
    public async Task Frames_have_bounded_lengths_and_truncated_frames_end_the_stream()
    {
        Assert.Equal(CaptureSocket.FrameLimit, Golden(Corpus, "max_frame_bytes").GetInt32());
        Assert.Equal(5, Golden(Corpus, "header_size").GetInt32());
        foreach (var row in Rows(Corpus, "streams", 16))
        {
            using var stream = new MemoryStream(Encoding.Latin1.GetBytes(Text(row, "stream")!));
            List<CaptureFrame> actual = [];
            await CaptureSocket.ReadFramesAsync(stream, actual.Add, default);
            var frames = actual.Select(frame => new { channel = frame.Channel, data = Encoding.Latin1.GetString(frame.Data) });
            Assert.True(JsonElement.DeepEquals(row.GetProperty("frames"), JsonSerializer.SerializeToElement(frames)), Text(row, "name"));
        }
    }

    [Fact]
    public void A_full_queue_keeps_the_latest_output()
    {
        var row = Golden(Corpus, "backpressure");
        var socket = new CaptureSocket("", Golden(Corpus, "socket_mode").GetInt32());
        Assert.Equal(CaptureSocket.QueueLimit, row.GetProperty("maxsize").GetInt32());
        for (var n = 0; n < row.GetProperty("pushed").GetInt32(); n++)
            socket.Enqueue(new CaptureFrame(1, Encoding.ASCII.GetBytes($"{n}")));
        var frames = socket.Drain();
        Assert.Equal(row.GetProperty("kept").GetInt32(), frames.Length);
        Assert.Equal(Text(row, "first_kept"), Encoding.ASCII.GetString(frames[0].Data));
        Assert.Equal(Text(row, "last_kept"), Encoding.ASCII.GetString(frames[^1].Data));
        Assert.Empty(socket.Drain());
    }

    [Fact]
    public void Only_absolute_socket_paths_and_restricted_modes_are_allowed()
    {
        foreach (var row in Rows("ptyguards_golden.json", "socket_paths", 5))
            Assert.Equal(Text(row, "error"), Record.Exception(() => CaptureSocket.Validate(Text(row, "value")!))?.Message);
        foreach (var value in new object?[] { null, true, "384", 511 })
            Assert.Throws<ArgumentException>(() => new CaptureConnector("demo", new Dictionary<string, object?> { ["socket_path"] = "/private", ["socket_mode"] = value }));
    }

    [Fact]
    public void Reconfiguration_preserves_the_announced_input_path_until_an_admin_sets_one()
    {
        var capture = Golden(Corpus, "stdin_path")[0][0].GetProperty("announce").GetString()!
            .Replace(".stdin.sock", ".sock", StringComparison.Ordinal);
        foreach (var steps in Rows(Corpus, "stdin_path", 5))
        {
            var terminal = new CaptureConnector("demo", new Dictionary<string, object?> { ["socket_path"] = capture });
            terminal.Announce(capture + ".other");
            Assert.Null(terminal.InputPath);
            foreach (var row in steps.EnumerateArray())
            {
                if (row.TryGetProperty("announce", out var announce)) terminal.Announce(announce.GetString()!);
                else
                {
                    var config = (Dictionary<string, object?>)UtermServer.ConfigValue(row.GetProperty("config"))!;
                    config["socket_path"] = capture;
                    Assert.True(terminal.Reconfigure(config));
                }

                Assert.Equal(Text(row, "path"), terminal.InputPath);
            }
        }
    }

    [Fact]
    public void Split_text_is_replayed_at_the_latest_valid_size()
    {
        var terminal = new CaptureConnector("demo", new Dictionary<string, object?> { ["socket_path"] = "/capture" });
        Assert.Empty(terminal.Apply([new(1, [0xc3])]));
        var frames = terminal.Apply([new(1, [0xa9, 10]), new(5, [0, 42, 0, 6]), new(5, [0]), new(5, [0, 0, 0, 2])]);
        Assert.Equal("é\r\n", frames[0]["data"]);
        Assert.Equal(42, frames[1]["cols"]);
        Assert.Equal(6, frames[1]["rows"]);
        Assert.Null(frames[1]["prompt_detected"]);
        Assert.Contains("é", (string)frames[1]["screen"]!, StringComparison.Ordinal);
        Assert.Empty(terminal.Apply([new(2, []), new(3, "place"u8.ToArray()), new(4, "ready"u8.ToArray()), new(6, "bad"u8.ToArray())]));
        Assert.Null(terminal.InputPath);
        Assert.Contains("stdin_keystrokes=1 outbound_connections=1 shim[ready] recent_connect='place'", terminal.GetAnalysis(), StringComparison.Ordinal);
        Assert.Equal("", terminal.ClearScreen()[0]["data"]);
        Assert.DoesNotContain("é", (string)terminal.GetSnapshot()["screen"]!, StringComparison.Ordinal);
    }

    private static Socket Unix() => new(AddressFamily.Unix, SocketType.Stream, ProtocolType.Unspecified);

    [Fact]
    public async Task Producers_can_change_and_a_live_producer_does_not_hold_up_shutdown()
    {
        if (OperatingSystem.IsWindows()) return;
        var folder = Directory.CreateTempSubdirectory("cap-");
        try
        {
            var path = Path.Combine(folder.FullName, "c.sock");
            var keys = Path.Combine(folder.FullName, "k.sock");
            using var input = Unix();
            input.Bind(new UnixDomainSocketEndPoint(keys));
            input.Listen(1);
            using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(10));
            var connector = new CaptureConnector("demo", new Dictionary<string, object?> { ["socket_path"] = path, ["stdin_socket_path"] = keys });
            await connector.OpenAsync(limit.Token);
            try
            {
                Assert.Equal((UnixFileMode)384, File.GetUnixFileMode(path));
                using (var broken = Unix())
                {
                    await broken.ConnectAsync(new UnixDomainSocketEndPoint(path), limit.Token);
                    await broken.SendAsync(new byte[] { 1, 255, 255, 255, 255 }, SocketFlags.None, limit.Token);
                }

                using var peer = Unix();
                await peer.ConnectAsync(new UnixDomainSocketEndPoint(path), limit.Token);
                await peer.SendAsync(new byte[] { 1, 0, 0, 0, 3, 0xe7, 0x95, 0x8c }, SocketFlags.None, limit.Token);
                await connector.WaitForOutputAsync(limit.Token);
                Assert.Equal("界", Assert.Single(connector.Poll())["data"]);
                await connector.AnswerInputAsync("é", limit.Token);
                using var reader = new NetworkStream(await input.AcceptAsync(limit.Token), ownsSocket: true);
                var bytes = new byte[2];
                await reader.ReadExactlyAsync(bytes, limit.Token);
                Assert.Equal("é", Encoding.UTF8.GetString(bytes));
                await connector.EndAsync().WaitAsync(limit.Token);
                Assert.False(File.Exists(path));
            }
            finally
            {
                if (connector.IsConnected()) await connector.EndAsync();
            }
        }
        finally { folder.Delete(recursive: true); }
    }

    [Theory]
    [InlineData("pam_user")]
    [InlineData("hook")]
    [InlineData("none")]
    public void Capture_features_follow_the_server_configuration(string owner)
    {
        var config = new UtermServerConfig();
        config.Pam.Mode = "capture";
        config.Pam.CaptureOwner = owner;
        config.Pam.CaptureSocketMode = 432;
        config.SessionPersistence.PersistCapture = true;
        config.SessionPersistence.PreviousKeepDays = 1;
        var expected = new List<string> { "viewers.revoke.subject", "sessions.capture.persist",
            "sessions.previous", "sessions.previous.owner", "capture.socket_mode" };
        if (owner != "none") expected.Add($"sessions.capture.owner.{owner}");
        expected.AddRange(["capture.input", "sessions.capture.adopt"]);
        Assert.Equal(expected, UtermServer.ServerFeatures(config));
    }

    [Theory]
    [InlineData(0)]
    [InlineData(1)]
    public async Task The_host_applies_the_server_socket_mode_even_on_reconfiguration(int index)
    {
        if (OperatingSystem.IsWindows()) return;
        var modes = Golden(Corpus, "socket_modes");
        var mode = modes[index].GetInt32();
        var requested = modes[1 - index].GetInt32();
        var folder = Directory.CreateTempSubdirectory("mode-");
        try
        {
            var path = Path.Combine(folder.FullName, "c.sock");
            await using var server = await C100Server.StartAsync(new()
            {
                Configure = cfg =>
                {
                    cfg.Pam.CaptureSocketMode = mode;
                    var session = cfg.Sessions[^1];
                    session.AutoStart = true;
                    session.ConnectorType = "pty_capture";
                    session.ConnectorConfig = new() { ["socket_path"] = path, ["socket_mode"] = requested };
                },
            });
            Assert.Equal((UnixFileMode)mode, File.GetUnixFileMode(path));
            using var admin = server.Http(server.AdminToken);
            var patch = new { connector_config = new { socket_path = path, socket_mode = requested, stdin_socket_path = path + ".keys" } };
            var (status, _) = await SendAsync(admin, "PATCH", $"/api/sessions/{C100Server.Session}", JsonSerializer.Serialize(patch));
            Assert.Equal(200, status);
            Assert.True(server.Deps.Registry.TryGetStatus(C100Server.Session, out var updated));
            Assert.False(updated.ConfigPendingRestart);
            Assert.Equal((UnixFileMode)mode, File.GetUnixFileMode(path));
        }
        finally { folder.Delete(recursive: true); }
    }

    [Fact]
    public async Task The_host_applies_an_input_socket_patch_without_a_restart()
    {
        if (OperatingSystem.IsWindows()) return;
        var folder = Directory.CreateTempSubdirectory("cap-");
        try
        {
            var path = Path.Combine(folder.FullName, "c.sock");
            await using var server = await C100Server.StartAsync(new()
            {
                Configure = cfg =>
                {
                    var session = cfg.Sessions[^1];
                    session.AutoStart = true;
                    session.ConnectorType = "pty_capture";
                    session.ConnectorConfig = new() { ["socket_path"] = path };
                },
            });
            using var admin = server.Http(server.AdminToken);
            var invalid = new { connector_config = new { socket_path = path, rows = 0 } };
            var (rejected, detail) = await SendAsync(admin, "PATCH", $"/api/sessions/{C100Server.Session}", JsonSerializer.Serialize(invalid));
            Assert.Equal(422, rejected);
            Assert.Equal("capture dimensions must be between 1 and 1000", Text(detail, "detail"));

            var patch = new { connector_config = new { socket_path = path, stdin_socket_path = path + ".keys" } };
            var (status, _) = await SendAsync(admin, "PATCH", $"/api/sessions/{C100Server.Session}", JsonSerializer.Serialize(patch));
            Assert.Equal(200, status);
            Assert.True(server.Deps.Registry.TryGetStatus(C100Server.Session, out var updated));
            Assert.True(updated.Connected, updated.LastError);
            Assert.False(updated.ConfigPendingRestart);
        }
        finally { folder.Delete(recursive: true); }
    }

    [Fact]
    public async Task A_capture_reclaims_only_an_abandoned_socket_and_reconnects_after_input_failure()
    {
        if (!(OperatingSystem.IsMacOS() || OperatingSystem.IsLinux())) return;
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(10));
        var ct = limit.Token;
        var folder = Directory.CreateTempSubdirectory("cap-");
        try
        {
            var path = Path.Combine(folder.FullName, "active.sock");
            var original = Path.Combine(folder.FullName, "old.sock");
            using (var stale = Unix())
            {
                stale.Bind(new UnixDomainSocketEndPoint(original));
                File.Move(original, path);
            }
            var input = Path.Combine(folder.FullName, "input.sock");
            var config = new Dictionary<string, object?> { ["socket_path"] = path, ["stdin_socket_path"] = input };
            var capture = new CaptureConnector("demo", config);
            await capture.OpenAsync(ct);
            try
            {
                var problem = await Assert.ThrowsAsync<ArgumentException>(() => CaptureSocket.BindAsync(path, 384, ct));
                Assert.Equal("capture socket is in use", problem.Message);
                Assert.Empty(capture.HandleControl("pause"));
                Assert.Empty(await capture.AnswerInputAsync("first", ct));
                using var alive = await CaptureSocket.BindAsync(input, 384, ct);
                Assert.Empty(await capture.AnswerInputAsync("second", ct));
                using var accepted = await alive.AcceptAsync(ct);
                using var reader = new NetworkStream(accepted, ownsSocket: false);
                var bytes = new byte[6];
                await reader.ReadExactlyAsync(bytes, ct);
                Assert.Equal("second", Encoding.UTF8.GetString(bytes));
            }
            finally { await capture.EndAsync(); }
            config["connect_timeout_s"] = "bad";
            Assert.Throws<ArgumentException>(() => new CaptureConnector("demo", config));
        }
        finally { folder.Delete(true); }
    }

    [Fact]
    public void Only_the_login_or_its_descendant_can_announce_a_socket()
    {
        if (!OperatingSystem.IsLinux()) return;
        var pid = Environment.ProcessId;
        const string path = "/run/session.sock";
        const string input = "/run/session.stdin.sock";
        var config = new Dictionary<string, object?> { ["socket_path"] = path };
        var connector = new CaptureConnector($"pam-ada-capture-{pid}-123", config);
        void Announce(int from) => connector.Apply([new(6, Encoding.UTF8.GetBytes(input), from)]);
        Announce(int.MaxValue);
        Announce(1);
        Assert.Null(connector.InputPath);
        Announce(pid);
        Assert.Equal(input, connector.InputPath);
        connector.Apply([new(6, [], pid)]);
        Assert.Null(connector.InputPath);
    }

    [Fact]
    public async Task A_missing_directory_cannot_leave_a_listener_and_retry_works_after_creation()
    {
        if (OperatingSystem.IsWindows()) return;
        Assert.Throws<ArgumentException>(() => new CaptureConnector("demo", new Dictionary<string, object?>()));
        var dir = Directory.CreateTempSubdirectory("cap-");
        try
        {
            var parent = Path.Combine(dir.FullName, "new");
            var path = Path.Combine(parent, "output.sock");
            using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(10));
            await Assert.ThrowsAsync<SocketException>(() => CaptureSocket.BindAsync(path, 384, limit.Token));
            Assert.False(File.Exists(path));
            Directory.CreateDirectory(parent);
            using var listener = await CaptureSocket.BindAsync(path, 384, limit.Token);
            Assert.True(File.Exists(path));
        }
        finally { dir.Delete(true); }
    }
}
