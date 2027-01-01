//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections.Concurrent;
using Provide.Uterm.CaptureState;
using Provide.Uterm.Platform;
using Provide.Uterm.Pty;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Tests.CaptureState;

/// <summary>What is kept of the sessions of captured logins, for how long, and who can get at the files.</summary>
public sealed class CaptureStateStoreTests : IDisposable
{
    private const double Noon = 1_760_875_200;
    private const double Day = 86400;

    private readonly DirectoryInfo _above = Directory.CreateTempSubdirectory("uterm-ended-");
    private readonly ConcurrentQueue<string> _log = new();
    private double _now = Noon;

    public void Dispose() => _above.Delete(recursive: true);

    private string Kept => Path.Combine(_above.FullName, "kept");

    private string Previous => Path.Combine(Kept, "previous");

    private string FileOf(string id) => Path.Combine(Previous, id + ".json");

    private CaptureStateStore Store(int days = 7, int lines = 100) =>
        new(Kept, days, lines, (level, message) => _log.Enqueue($"{level} {message}")) { Now = () => _now };

    private static SessionDefinition Login(string id, string? owner = null, string? tenant = null) => new()
    {
        SessionId = id,
        ConnectorType = "pty_capture",
        Owner = owner,
        TenantId = tenant,
        Visibility = "private",
        ConnectorConfig = new() { ["socket_path"] = "/run/uterm-capture/s.sock", ["at"] = 10_000_000_000L },
    };

    private async Task EndAsync(CaptureStateStore store, string id, double at, string? owner = null, string? tenant = null)
    {
        store.Track(Login(id, owner, tenant), "i");
        store.KeepScreen(id, $"screen of {id}", 90, 30, ["one", "two", "three"]);
        _now = at;
        await store.EndAsync(id);
        _now = Noon;
    }

    private static List<string> Ids(CaptureStateStore store) => [.. store.List().Select(record => record.SessionId)];

    [Fact]
    public async Task Without_retention_neither_history_nor_a_late_update_survives_logout()
    {
        const string id = "pam-ada-capture-1-10";
        var store = Store(days: 0, lines: 20);
        store.Load();
        var login = Login(id, "ada");
        Assert.True(CaptureStateStore.Tracks(login));
        var current = store.Track(login, "first");
        Assert.Same(current, store.Track(Login(id), "second"));
        Assert.Equal(0, store.ScrollbackLines);
        store.KeepScreen(id, "live", 80, 24, ["old"]);
        Assert.Equal("live", current.Screen);
        Assert.Empty(current.Scrollback);
        Assert.Equal(Noon, current.SavedAt);
        await store.SaveAsync(id);

        await store.EndAsync(id);
        store.KeepScreen(id, "late", 80, 24, []);
        await store.EndAsync(id);
        Assert.Null(store.Current(id));
        Assert.Empty(store.List());
        Assert.Empty(store.LoadLive());
        Assert.Null(await store.ReadAsync(id));
        Assert.Null(await store.UpdateAsync(id, _ => Assert.Fail("no previous session to change")));
        Assert.False(Directory.Exists(Kept));
        Assert.Empty(_log);
    }

    [Fact]
    public void The_summary_of_an_adopted_login_omits_the_terminal_and_connector_details()
    {
        const string id = "pam-ada-capture-1-10";
        var store = Store(lines: 2);
        var login = Login(id, "ada", "team");
        var record = new CaptureRecord { Definition = login, RecordingInstance = "first" };
        store.Adopt(record);
        store.KeepScreen(id, "live", 90, 30, ["discard", "older", "newer"]);
        var entry = record.With(login, withScreen: false);
        Assert.Null(entry.Screen);
        Assert.Empty(entry.Scrollback);
        var summary = entry.Summary();
        Assert.Equal(["cols", "display_name", "ended_at", "id", "owner", "rows", "tenant_id"],
            summary.Keys.Order(StringComparer.Ordinal));
        Assert.Equal(id, summary["id"]);
        Assert.Equal("ada", summary["owner"]);
        Assert.Equal("team", summary["tenant_id"]);
        Assert.Equal(90L, summary["cols"]);
        Assert.Equal(30L, summary["rows"]);
        Assert.Same(record, store.Current(id));
        Assert.Equal("live", record.Screen);
        Assert.Equal(["older", "newer"], record.Scrollback);
    }

    [Fact]
    public async Task A_session_that_ended_is_there_after_a_restart_and_for_the_user_alone()
    {
        if (OperatingSystem.IsWindows()) return;
        var store = Store(lines: 2);
        Assert.True(CaptureStateStore.Tracks(Login("pam-ada-capture-1-10")));
        Assert.False(CaptureStateStore.Tracks(Login("s1")));
        Assert.False(CaptureStateStore.Tracks(new() { SessionId = "pam-ada-capture-1-10", ConnectorType = "shell" }));
        await EndAsync(store, "pam-ada-capture-1-10", Noon - 5, "ada");
        Assert.Same(store.Track(Login("pam-ada-capture-2-10"), "first"), store.Track(Login("pam-ada-capture-2-10"), "second"));

        foreach (var one in new[] { store, Store() })
        {
            if (one != store) one.Load();
            var listed = Assert.Single(one.List());
            Assert.Equal((Noon - 5, "ada", null, 90L, 0), (listed.EndedAt, listed.Definition.Owner, listed.Screen, listed.Cols, listed.Scrollback.Count));
            var record = await one.ReadAsync("pam-ada-capture-1-10");
            Assert.Equal(("screen of pam-ada-capture-1-10", 30L, (object?)10_000_000_000L), (record!.Screen, record.Rows, record.Definition.ConnectorConfig["at"]));
            Assert.Equal(["two", "three"], record.Scrollback);
        }

        Assert.Equal(UnixFileMode.UserRead | UnixFileMode.UserWrite, File.GetUnixFileMode(FileOf("pam-ada-capture-1-10")));
        Assert.Equal(UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute, File.GetUnixFileMode(Previous));
        Assert.Empty(_log);
    }

    [Fact]
    public async Task What_never_showed_anything_or_is_not_known_leaves_nothing()
    {
        if (OperatingSystem.IsWindows()) return;
        var store = Store();
        store.Track(Login("pam-ada-capture-1-10"), "i");
        await store.EndAsync("pam-ada-capture-1-10");
        await store.EndAsync("pam-ada-capture-2-10");
        store.KeepScreen("pam-ada-capture-2-10", "x", 1, 1, []);
        Assert.Empty(store.List());
        Assert.Null(await store.ReadAsync("pam-ada-capture-1-10"));
        Assert.False(Directory.Exists(Previous));
        store.Load();
        Assert.Empty(_log);
    }

    [Fact]
    public async Task The_oldest_go_by_their_days_and_by_their_number_for_each_owner()
    {
        if (OperatingSystem.IsWindows()) return;
        var store = Store();
        await EndAsync(store, "pam-eve-capture-1-10", Noon - (7 * Day) - 1);
        await EndAsync(store, "pam-eve-capture-2-10", Noon - (7 * Day) + 1);
        // Two of the same moment go by their ids; "ada" the owner is not "ada" the user, nor hers of the other tenant.
        for (var i = 10; i < 31; i++) await EndAsync(store, $"pam-ada-capture-{i}-10", Noon - 100, "ada");
        await EndAsync(store, "pam-ada-capture-1-10", Noon - 200);
        await EndAsync(store, "pam-bob-capture-1-10", Noon - 200, "ada", "acme");
        Assert.DoesNotContain("pam-ada-capture-30-10", Ids(store));
        Assert.False(File.Exists(FileOf("pam-ada-capture-30-10")));
        Assert.Equal(20 + 2 + 2, Ids(store).Count);

        store.Prune();
        Assert.Equal(["pam-ada-capture-29-10", "pam-ada-capture-1-10", "pam-bob-capture-1-10", "pam-eve-capture-2-10"], Ids(store)[19..]);
        Assert.False(File.Exists(FileOf("pam-eve-capture-1-10")));

        // A shorter time than before removes at the start what is past it.
        var shorter = Store(days: 1);
        shorter.Load();
        Assert.DoesNotContain("pam-eve-capture-2-10", Ids(shorter));
        Assert.Empty(_log);
    }

    [Fact]
    public async Task What_lies_there_and_is_no_record_is_left_and_logged()
    {
        if (OperatingSystem.IsWindows()) return;
        await EndAsync(Store(), "pam-ada-capture-1-10", Noon);
        var good = await File.ReadAllBytesAsync(FileOf("pam-ada-capture-1-10"));
        File.WriteAllText(Path.Combine(Previous, ".tmp-left"), "half");
        Directory.CreateDirectory(Path.Combine(Previous, ".tmp-directory"));
        File.WriteAllText(Path.Combine(Previous, "notes.txt"), "mine");
        File.WriteAllBytes(FileOf("pam-ada-capture-2-10"), good);
        File.CreateSymbolicLink(FileOf("pam-ada-capture-3-10"), FileOf("pam-ada-capture-1-10"));
        Directory.CreateDirectory(FileOf("pam-ada-capture-4-10"));
        using (var large = File.Create(FileOf("pam-ada-capture-5-10"))) large.SetLength(RecordFiles.MaxBytes + 1);
        var newer = System.Text.Encoding.UTF8.GetString(good).Replace("capture-1-", "capture-6-", StringComparison.Ordinal)
            .Replace("\"pid\":1,", "\"pid\":6,", StringComparison.Ordinal).Replace("\"tags\":[]", "\"tags\":[],\"zeal\":1,\"aim\":2", StringComparison.Ordinal);
        File.WriteAllText(FileOf("pam-ada-capture-6-10"), newer);
        File.WriteAllBytes(FileOf("pam-ada-capture-7-10"), good);
        File.SetUnixFileMode(FileOf("pam-ada-capture-7-10"), UnixFileMode.None);

        var store = Store();
        store.Load();
        Assert.Equal(["pam-ada-capture-1-10", "pam-ada-capture-6-10"], Ids(store));
        string Ignored(string id, string why) => $"warning capture_state_file_ignored path={FileOf(id)} error={why}";
        var said = new List<string>
        {
            Ignored("pam-ada-capture-2-10", "session id is not the file's name"),
            Ignored("pam-ada-capture-3-10", "cannot open: ELOOP"),
            Ignored("pam-ada-capture-4-10", "not a regular file"),
            Ignored("pam-ada-capture-5-10", "too large"),
            $"info capture_state_keys_ignored path={FileOf("pam-ada-capture-6-10")} keys=aim,zeal",
        };
        // Root inside an unprivileged container can lack permission to read mode 000.
        const string restricted = "pam-ada-capture-7-10";
        try
        {
            using var readable = File.OpenRead(FileOf(restricted));
            said.Add(Ignored(restricted, "session id is not the file's name"));
        }
        catch (UnauthorizedAccessException)
        {
            said.Add(Ignored(restricted, "cannot open: EACCES"));
        }
        Assert.Equal(said, _log);
        Assert.False(File.Exists(Path.Combine(Previous, ".tmp-left")));
        Assert.True(File.Exists(Path.Combine(Previous, "notes.txt")));
    }

    [Fact]
    public async Task A_directory_that_others_may_use_is_not_used()
    {
        if (OperatingSystem.IsWindows()) return;
        await EndAsync(Store(), "pam-ada-capture-1-10", Noon);
        File.SetUnixFileMode(Previous, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute | UnixFileMode.GroupRead);
        var store = Store();
        store.Load();
        await EndAsync(store, "pam-ada-capture-2-10", Noon);
        Assert.Empty(store.List());
        Assert.Equal(
            [
                $"warning capture_state_dir_ignored path={Previous} error=mode 0740, not 0700",
                $"warning capture_state_write_failed session_id=pam-ada-capture-2-10 error={Previous}: mode 0740, not 0700",
            ], _log);
    }

    [Fact]
    public async Task Scrollback_that_outgrows_the_file_is_left_out_and_a_screen_is_not_kept_without_a_file()
    {
        if (OperatingSystem.IsWindows()) return;
        var store = Store();
        store.Track(Login("pam-ada-capture-1-10"), "i");
        store.KeepScreen("pam-ada-capture-1-10", "small", 80, 24, [new string('x', RecordFiles.MaxBytes)]);
        await store.EndAsync("pam-ada-capture-1-10");
        var record = await store.ReadAsync("pam-ada-capture-1-10");
        Assert.Equal(("small", 0), (record!.Screen, record.Scrollback.Count));

        store.Track(Login("pam-ada-capture-2-10"), "i");
        store.KeepScreen("pam-ada-capture-2-10", new string('x', RecordFiles.MaxBytes), 80, 24, []);
        await store.EndAsync("pam-ada-capture-2-10");
        Assert.Equal(["pam-ada-capture-1-10"], Ids(store));
        Assert.Matches("^warning capture_state_write_failed session_id=pam-ada-capture-2-10 error=[0-9]+ bytes is too large$", Assert.Single(_log));

        // What cannot take the file's place leaves nothing half-written behind.
        Directory.CreateDirectory(FileOf("pam-ada-capture-3-10"));
        await EndAsync(store, "pam-ada-capture-3-10", Noon);
        Assert.Equal(2, _log.Count);
        Assert.Empty(Directory.EnumerateFiles(Previous, ".tmp-*"));
    }

    [Fact]
    public async Task Another_owner_is_written_down_and_one_past_his_number_is_gone()
    {
        if (OperatingSystem.IsWindows()) return;
        var store = Store();
        await EndAsync(store, "pam-bob-capture-1-10", Noon - 1000);
        await EndAsync(store, "pam-bob-capture-2-10", Noon - 1000);
        for (var i = 10; i < 30; i++) await EndAsync(store, $"pam-ada-capture-{i}-10", Noon - 100, "ada");

        var changed = await store.UpdateAsync("pam-bob-capture-1-10", session => (session.Owner, session.Visibility) = ("carol", "operator"));
        Assert.Equal(("carol", "operator", null, Noon - 1000), (changed!.Definition.Owner, changed.Definition.Visibility, changed.Screen, changed.EndedAt));
        var again = Store();
        again.Load();
        var record = await again.ReadAsync("pam-bob-capture-1-10");
        Assert.Equal(("carol", "operator", "screen of pam-bob-capture-1-10"), (record!.Definition.Owner, record.Definition.Visibility, record.Screen));

        Assert.Null(await store.UpdateAsync("pam-bob-capture-2-10", session => session.Owner = "ada"));
        Assert.False(File.Exists(FileOf("pam-bob-capture-2-10")));
        Assert.Null(await store.UpdateAsync("pam-bob-capture-2-10", session => session.Owner = "ada"));

        Directory.Move(Previous, Previous + "-gone");
        Assert.Null(await store.UpdateAsync("pam-ada-capture-10-10", session => session.Owner = "carol"));
        Assert.DoesNotContain("pam-ada-capture-10-10", Ids(store));
    }

    [Fact]
    public void The_directory_is_made_for_the_user_alone_or_the_server_does_not_start()
    {
        if (OperatingSystem.IsWindows()) return;
        void Log(string level, string message) => _log.Enqueue(message);
        SessionPersistenceConfig At(string directory) => new() { PreviousKeepDays = 1, StateDir = directory };
        string Why(string directory) => Assert.Throws<ArgumentException>(() => CaptureStateStore.For(At(directory), Log)).Message;

        Assert.Null(CaptureStateStore.For(new() { StateDir = Kept }, Log));
        Assert.False(Directory.Exists(Kept));
        Assert.NotNull(CaptureStateStore.For(At(Kept), Log));
        Assert.NotNull(CaptureStateStore.For(At(Kept), Log));
        Assert.Null(RecordFiles.Problem(Kept));

        var deep = Path.Combine(Kept, "no", "such");
        Assert.Equal($"session_persistence.state_dir {deep}: cannot create: ENOENT", Why(deep));
        var file = Path.Combine(_above.FullName, "file");
        File.WriteAllText(file, "");
        Assert.Equal($"session_persistence.state_dir {file}: not a directory this user owns", Why(file));
        var link = Path.Combine(_above.FullName, "link");
        File.CreateSymbolicLink(link, Kept);
        Assert.Equal($"session_persistence.state_dir {link}: not a directory this user owns", Why(link));
    }

    [Fact]
    public void A_server_for_windows_captures_no_logins()
    {
        var saved = OsPlatform.IsWindowsProbe;
        OsPlatform.IsWindowsProbe = () => true;
        try
        {
            var refused = Assert.Throws<ArgumentException>(() => CaptureStateStore.For(new() { PreviousKeepDays = 1, StateDir = Kept }, (_, _) => { }));
            Assert.Equal("session_persistence: logins are captured on Unix only", refused.Message);
        }
        finally
        {
            OsPlatform.IsWindowsProbe = saved;
        }
    }

    [Fact]
    public void An_error_has_the_name_that_every_port_gives_it()
    {
        if (OperatingSystem.IsWindows()) return;
        Assert.Equal(
            ["EPERM", "ENOENT", "EIO", "EACCES", "EEXIST", "ENOTDIR", "EISDIR", "EMFILE", "ENOSPC", "EROFS", "9999"],
            new[] { 1, 2, 5, 13, 17, 20, 21, 24, 28, 30, 9999 }.Select(UnixFiles.ErrorName));
        Assert.Equal("cannot stat: ENAMETOOLONG", RecordFiles.Problem("/" + new string('x', 5000)));
        Assert.Equal((0, true), (UnixFiles.Look("/").Error, UnixFiles.Look("/").Found.IsDirectory));
    }

    [Fact]
    public async Task Only_live_output_adds_scrollback_and_a_restored_screen_keeps_its_rows()
    {
        if (OperatingSystem.IsWindows()) return;
        var store = Store(lines: 1);
        const string id = "pam-ada-capture-2-10";
        var session = Login(id);
        session.ConnectorConfig = new() { ["socket_path"] = Path.Combine(Kept, "test.sock"), ["cols"] = 12, ["rows"] = 2 };
        store.Track(session, "instance");
        var active = new CaptureConnector(id, session.ConnectorConfig, store);
        active.Apply([new(1, "old\nnew\nleft\nright"u8.ToArray())]);
        await active.SaveAsync();
        var expected = active.GetSnapshot()["screen"];
        var restarted = new CaptureConnector(id, session.ConnectorConfig, store);
        Assert.Equal(expected, restarted.GetSnapshot()["screen"]);
        await store.EndAsync(id);
        Assert.Equal(["new"], (await store.ReadAsync(id))!.Scrollback);
    }
}
