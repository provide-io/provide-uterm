//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.Json;
using Provide.Uterm.Platform;
using Provide.Uterm.CaptureState;
using Provide.Uterm.Server;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

public sealed class CaptureAdoptTests
{
    [Fact]
    public void Only_root_records_in_a_trusted_directory_can_name_a_login()
    {
        foreach (var row in Rows("security_platform_golden.json", "login_records", 17))
        {
            var dir = row.GetProperty("directory");
            var file = row.GetProperty("record");
            var directory = new UnixFiles.Found(0x4000 | Convert.ToInt32(Text(dir, "mode"), 8), dir.GetProperty("uid").GetUInt32(), 0, 0);
            var kind = Text(file, "kind") switch { "file" => 0x8000, "fifo" => 0x1000, "directory" => 0x4000, _ => 0xa000 };
            var record = new UnixFiles.Found(kind | Convert.ToInt32(Text(file, "mode"), 8), file.GetProperty("uid").GetUInt32(), file.GetProperty("size").GetInt64(), 0);
            var login = new PamEvent("open", "ada", "", file.GetProperty("pid").GetInt32(), "capture", "/run/uterm-cap-4242.sock", 123);
            var accepted = CaptureAdopt.TrustedDirectory(directory, 1000) && CaptureAdopt.TrustedFile(record)
                && CaptureAdopt.Matches(login, "/run", 4242, 123);
            Assert.Equal(row.GetProperty("adopted").GetBoolean(), accepted);
        }
    }

    [Fact]
    public void Pam_event_corpus()
    {
        foreach (var row in Golden("pamevent_golden.json", "lines").EnumerateArray())
        {
            var expected = row.GetProperty("event");
            var actual = PamEvent.Parse(Encoding.Latin1.GetBytes(Text(row, "line")!));
            if (expected.ValueKind == JsonValueKind.Null) Assert.Null(actual);
            else Assert.Equal(new PamEvent(Text(expected, "event")!, Text(expected, "username")!, Text(expected, "tty")!,
                expected.GetProperty("pid").GetInt32(), Text(expected, "mode")!, Text(expected, "capture_socket"), null), actual);
        }
    }

    [Fact]
    public async Task Linux_scans_a_pinned_directory_and_never_follows_login_links()
    {
        if (!OperatingSystem.IsLinux()) return;
        var dir = Directory.CreateTempSubdirectory("pam-");
        try
        {
            var pid = Environment.ProcessId;
            var ticks = CaptureAdopt.StartTicks(pid);
            Assert.True(ticks > 0);
            var path = Path.Combine(dir.FullName, $"uterm-cap-{pid}.login");
            var socket = Path.Combine(dir.FullName, $"uterm-cap-{pid}.sock");
            File.WriteAllText(path, JsonSerializer.Serialize(new { @event = "open", mode = "capture", username = "ada", pid, start_ticks = ticks, capture_socket = socket }));
            File.SetUnixFileMode(path, (UnixFileMode)384);
            File.CreateSymbolicLink(Path.Combine(dir.FullName, "uterm-cap-0.login"), path);
            var records = CaptureAdopt.Records(dir.FullName).ToDictionary(pair => pair.Item1, pair => pair.Item2);
            Assert.Null(records[0]);
            Assert.Equal(UnixFiles.User == 0, records[pid] is not null);
            await using var world = await C100Server.StartAsync(new() { Configure = cfg =>
            {
                cfg.Sessions.Clear();
                cfg.Pam.Mode = "capture";
                cfg.Pam.CaptureSocketDir = dir.FullName;
            } });
            Assert.Equal(UnixFiles.User == 0, world.Deps.Registry.TryGetStatus($"pam-ada-capture-{pid}-{ticks}", out _));
        }
        finally { dir.Delete(true); }
    }

    [Fact]
    public async Task Only_a_session_that_started_counts_as_adopted()
    {
        if (OperatingSystem.IsWindows()) return;
        var dir = Directory.CreateTempSubdirectory("pam-");
        try
        {
            await using var world = await C100Server.StartAsync(new() { Configure = cfg =>
            {
                cfg.Sessions.Clear();
                cfg.Pam.Mode = "capture";
                cfg.Pam.CaptureSocketDir = dir.FullName;
                cfg.Pam.TenantId = "acme";
            } });
            var path = Path.Combine(dir.FullName, "uterm-cap-4242.sock");
            var login = new PamEvent("open", "ada", "pts/3", 4242, "capture", path, 123);
            Task<(int, int)> Scan() => world.Server.AdoptAsync([(4242, login)], _ => 123);
            Assert.False(CaptureAdopt.Matches(login, dir.FullName, 4242, 456));
            Assert.False(CaptureAdopt.Matches(login with { CaptureSocket = path + ".other" }, dir.FullName, 4242, 123));
            world.Config.Server.MaxSessions = 0;
            Assert.Equal((0, 1), await Scan());
            world.Config.Server.MaxSessions = 1;
            File.WriteAllText(path, "must survive");
            Assert.Equal((0, 1), await Scan());
            Assert.Empty(world.Deps.Registry.ListWithDefinitions());
            Assert.Equal("must survive", File.ReadAllText(path));
            File.Delete(path);
            Assert.Equal((1, 0), await Scan());
            Assert.Equal((0, 1), await Scan());
            var session = Assert.Single(world.Deps.Registry.ListWithDefinitions());
            Assert.True(session.Status!.Connected);
            var def = session.Definition!;
            Assert.Equal(("pam-ada-capture-4242-123", "operator", "ada", "acme", "hijack"),
                (def.SessionId, def.Visibility, def.Owner, def.TenantId, def.InputMode));
            await world.Server.ReapLoginsAsync(_ => 234);
            Assert.Empty(world.Deps.Registry.ListWithDefinitions());
            Assert.False(File.Exists(path));
        }
        finally { dir.Delete(true); }
    }

    [Theory]
    [InlineData(123, true)]
    [InlineData(234, true)]
    [InlineData(123, false)]
    public async Task Restart_requires_the_same_login_and_a_confined_socket(int ticks, bool confined)
    {
        if (OperatingSystem.IsWindows()) return;
        var dir = Directory.CreateTempSubdirectory("pam-");
        try
        {
            const string id = "pam-ada-capture-4242-123";
            var state = Path.Combine(dir.FullName, "state");
            var socket = Path.Combine(dir.FullName, confined ? "s.sock" : "sub/s.sock");
            await using var world = await C100Server.StartAsync(new() { Configure = cfg =>
            {
                cfg.Sessions.Clear();
                cfg.Pam.Mode = "capture";
                cfg.Pam.CaptureSocketDir = dir.FullName;
                cfg.SessionPersistence.PersistCapture = true;
                cfg.SessionPersistence.PreviousKeepDays = 7;
                cfg.SessionPersistence.PreviousScrollbackLines = 1;
                cfg.SessionPersistence.StateDir = state;
            } });
            var store = CaptureStateStore.For(world.Config.SessionPersistence, (_, _) => { })!;
            store.Track(new() { SessionId = id, ConnectorType = "pty_capture", Owner = "resolved",
                Visibility = "private", ConnectorConfig = new() { ["socket_path"] = socket } }, "instance");
            store.KeepScreen(id, "retained", 80, 24, ["old", "new"]);
            await store.SaveAsync(id);
            Assert.Equal("instance", Assert.Single(store.LoadLive()).RecordingInstance);
            await world.Server.RestoreCapturesAsync(_ => ticks);
            if (ticks == 123 && confined)
            {
                var session = Assert.Single(world.Deps.Registry.ListWithDefinitions());
                Assert.Equal("resolved", session.Definition!.Owner);
                Assert.True(session.Status!.Connected);
                await world.Server.ReapLoginsAsync(_ => 999);
            }

            Assert.Empty(world.Deps.Registry.ListWithDefinitions());
            Assert.Empty(store.LoadLive());
            store.Load();
            var ended = await store.ReadAsync(id);
            Assert.Equal("instance", ended!.RecordingInstance);
            Assert.Contains("retained", ended.Screen, StringComparison.Ordinal);
            Assert.Equal(["new"], ended.Scrollback);
        }
        finally { dir.Delete(true); }
    }
}
