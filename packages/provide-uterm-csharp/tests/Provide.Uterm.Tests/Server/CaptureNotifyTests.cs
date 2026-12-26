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
                await stream.WriteAsync(Encoding.UTF8.GetBytes(bad + Line("open", path + "/../elsewhere") + Line("open", socket)), ct);
                while (UnixFiles.Look(socket).Found.Permissions != 432) await Task.Delay(5, ct);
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
}
