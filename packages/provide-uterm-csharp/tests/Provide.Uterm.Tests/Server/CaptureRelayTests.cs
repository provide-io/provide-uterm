//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.Sockets;
using Provide.Uterm.Server;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.Server;

public sealed class CaptureRelayTests
{
    [Theory]
    [InlineData(false, "")]
    [InlineData(true, "界")]
    public void Capture_ignores_remote_input_while_a_shell_decodes_across_frames(bool writable, string expected)
    {
        var input = new UtermServer.RelayInput(writable);
        Assert.Empty(input.Read(new() { Channel = 1, Payload = [0xe7] }));
        Assert.Empty(input.Read(new() { Channel = 0, Payload = [0x41] }));
        Assert.Equal(expected, input.Read(new() { Channel = 1, Payload = [0x95, 0x8c] }));
    }

    [Fact]
    public async Task Relay_opens_a_terminal_and_releases_it_with_the_login()
    {
        if (!(OperatingSystem.IsLinux() || OperatingSystem.IsMacOS())) return;
        var dir = Directory.CreateTempSubdirectory("pam-");
        try
        {
            using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(15));
            var ct = limit.Token;
            await using var relay = await C100Server.StartAsync(new() { Configure = cfg => cfg.Sessions.Clear() });
            await using var local = await C100Server.StartAsync(new() { Configure = cfg =>
            {
                cfg.Sessions.Clear();
                cfg.Pam.Mode = "capture";
                cfg.Pam.CaptureSocketDir = dir.FullName;
                cfg.Pam.RelayUrl = relay.BaseUrl;
                cfg.Pam.RelayToken = relay.AdminToken;
            } });
            var path = Path.Combine(dir.FullName, "uterm-cap-4242.sock");
            var login = new PamEvent("open", "ada", "pts/3", 4242, "capture", path, 123);
            Assert.Equal((1, 0), await local.Server.AdoptAsync([(4242, login)], _ => 123));
            Assert.True(relay.Deps.Registry.TryGetDefinition("pam-ada-3", out _));
            var tunnel = Assert.Single(relay.Deps.Registry.ListWithDefinitions(), r => r.Definition!.Ephemeral).Definition!.SessionId;
            using var peer = new Socket(AddressFamily.Unix, SocketType.Stream, ProtocolType.Unspecified);
            await peer.ConnectAsync(new UnixDomainSocketEndPoint(path), ct);
            await peer.SendAsync(new byte[] { 1, 0, 0, 0, 3, 0xe7, 0x95, 0x8c }, SocketFlags.None, ct);
            while (relay.Deps.Hub.Router.GetLastSnapshot(tunnel)?["screen"]?.ToString()?.Contains('界') != true)
                await Task.Delay(10, ct);
            await local.Server.ReapLoginsAsync(_ => null);
            while (relay.Deps.Hub.Registry.Get(tunnel)?.WorkerWs is not null) await Task.Delay(10, ct);
            Assert.Empty(local.Deps.Registry.ListWithDefinitions());
        }
        finally { dir.Delete(true); }
    }

    [Theory]
    [InlineData(200)]
    [InlineData(503)]
    public async Task A_broken_relay_cannot_prevent_a_local_capture_or_see_identity_material(int status)
    {
        if (OperatingSystem.IsWindows()) return;
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(15));
        var dir = Directory.CreateTempSubdirectory("pam-");
        try
        {
            await using var peer = new TinyHttpServer(_ => status);
            await using var local = await C100Server.StartAsync(new() { Configure = cfg =>
            {
                cfg.Sessions.Clear();
                cfg.Pam.Mode = "capture";
                cfg.Pam.CaptureSocketDir = dir.FullName;
                cfg.Pam.RelayUrl = peer.Url("");
                cfg.Pam.RelayToken = Guid.NewGuid().ToString("N");
            } });
            var path = Path.Combine(dir.FullName, "uterm-cap-4242.sock");
            var login = new PamEvent("open", "ada", "pts/3", 4242, "capture", path, 123, ["private-marker"]);
            Assert.Equal((1, 0), await local.Server.AdoptAsync([(4242, login)], _ => 123));
            Assert.True(Assert.Single(local.Deps.Registry.ListWithDefinitions()).Status!.Connected);
            var first = await peer.Requests.Reader.ReadAsync(limit.Token);
            Assert.StartsWith("POST /api/pam-events ", first, StringComparison.Ordinal);
            Assert.DoesNotContain(path, first, StringComparison.Ordinal);
            Assert.DoesNotContain("private-marker", first, StringComparison.Ordinal);
            Assert.DoesNotContain("start_ticks", first, StringComparison.Ordinal);
            Assert.StartsWith("POST /api/tunnels ", await peer.Requests.Reader.ReadAsync(limit.Token), StringComparison.Ordinal);
        }
        finally { dir.Delete(true); }
    }
}
