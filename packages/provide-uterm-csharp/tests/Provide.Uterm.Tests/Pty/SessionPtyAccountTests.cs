//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Runtime.InteropServices;
using System.Text.Json;
using Provide.Uterm.Pty;
using Provide.Uterm.Server;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Pty;

public sealed class SessionPtyAccountTests
{
    private const string Corpus = "security_platform_golden.json";

    [Theory]
    [InlineData("uid_map", 21)]
    [InlineData("pty_spawn", 7)]
    public void An_account_selection_never_wraps_ids_or_falls_back_to_the_server(string section, int count)
    {
        var users = Golden(Corpus, "passwd").EnumerateObject().Select(row =>
            new PtyAccount(row.Name, row.Value.GetProperty("uid").GetUInt32(), row.Value.GetProperty("gid").GetUInt32(),
                "/home/" + row.Name, "/bin/sh")).ToArray();
        foreach (var row in Rows(Corpus, section, count))
        {
            var args = row.GetProperty(section == "pty_spawn" ? "config" : "arguments").EnumerateObject()
                .ToDictionary(item => item.Name, item => UtermServer.ConfigValue(item.Value));
            var allow = row.TryGetProperty("allow_root", out var allowed) && allowed.GetBoolean();
            PtyAccount? account = null;
            var error = Record.Exception(() => account = PtyAccount.Resolve(args,
                (name, uid) => users.SingleOrDefault(user => uid is null ? user.Name == name : user.Uid == uid), allow));
            Assert.Equal(Text(row, "error"), error?.Message);
            if (error is not null || row.GetProperty("user").ValueKind == JsonValueKind.Null)
            {
                Assert.Null(account);
                continue;
            }

            var want = row.GetProperty("user");
            Assert.Equal(Text(want, "name"), account!.Name);
            Assert.Equal(want.GetProperty("uid").GetUInt32(), account.Uid);
            Assert.Equal(want.GetProperty("gid").GetUInt32(), account.Gid);
        }
    }

    [Fact]
    public void Privileged_launch_replaces_groups_and_refuses_library_overrides()
    {
        var user = new PtyAccount("ada", 1000, 1001, "/home/ada", "/bin/sh");
        var config = new ProgramConfig(new Dictionary<string, object?>
        {
            ["command"] = "/bin/echo", ["args"] = new[] { "hello" }, ["username"] = "ada",
            ["env"] = new Dictionary<string, string> { ["TERM"] = "xterm" },
        });
        var launch = config.PrepareLaunch(selection =>
        {
            Assert.Equal("ada", selection["username"]);
            return user;
        });
        Assert.Equal(["HOME", "LOGNAME", "PATH", "SHELL", "TERM", "USER"], launch.Environment.Keys.Order(StringComparer.Ordinal));
        Assert.Equal("xterm", launch.Environment["TERM"]);
        Assert.Equal("/usr/bin/setpriv", launch.File);
        Assert.Equal(["--reuid=1000", "--regid=1001", "--init-groups", "--no-new-privs", "--", "/bin/echo", "hello"], launch.Args);
        Assert.Equal("ada", launch.Environment["USER"]);
        Assert.Equal("/home/ada", launch.Environment["HOME"]);
        Assert.Throws<ArgumentException>(() => user.Launch("/bin/echo", [], new() { ["LD_PRELOAD"] = "bad" }));
    }

    [Fact]
    public void A_PAM_login_starts_a_hijack_only_terminal_bound_to_the_named_account()
    {
        var login = new PamEvent("open", "ada", "/dev/pts/5", 422, "notify", null, 123);
        var def = UtermServer.NotifyDefinition(login, new() { AutoSession = true, AutoSessionCommand = "/bin/sh", TenantId = "site" });
        Assert.Equal("pam-ada-5", def.SessionId);
        Assert.Equal("site", def.TenantId);
        Assert.Equal("operator", def.Visibility);
        Assert.Equal("hijack", def.InputMode);
        Assert.Null(def.Owner);
        Assert.False(def.Ephemeral);
        Assert.Equal("ada", def.ConnectorConfig["username"]);
        Assert.Equal("/bin/sh", def.ConnectorConfig["command"]);
        Assert.Equal(false, def.ConnectorConfig["inject"]);
        Assert.Equal("pam-ada-tty-422-123", UtermServer.NotifyDefinition(login with { Tty = "" }, new()).SessionId);
        Assert.Throws<ArgumentException>(() => UtermServer.NotifyDefinition(login with { Username = "" }, new()));
    }

    [Fact]
    public void An_unregistered_numeric_account_forgets_all_supplementary_groups()
    {
        var account = PtyAccount.Resolve(new Dictionary<string, object?> { ["run_as"] = "1002:1003" }, (_, _) => null);
        Assert.Contains("--clear-groups", account!.Launch("/bin/echo", [], []).Args);
    }

    [Fact]
    public void A_group_alone_cannot_select_the_server_and_an_unknown_name_cannot_select_a_numeric_account()
    {
        foreach (var refusal in new Dictionary<string, object?>[]
        {
            new() { ["username"] = "nobody" },
            new() { ["username"] = "not/a/user" },
            new() { ["run_as_gid"] = 23 },
            new() { ["run_as_uid"] = 12, ["run_as_gid"] = 0 },
            new() { ["run_as_uid"] = true },
            new() { ["run_as_uid"] = "12" },
            new() { ["run_as"] = "10:0" },
            new() { ["run_as"] = "10:4294967295" },
        })
        {
            Assert.Throws<ArgumentException>(() => PtyAccount.Resolve(refusal, (_, _) => null));
        }
        var privileged = new PtyAccount("root", 0, 0, "/", "/bin/sh");
        Assert.Throws<ArgumentException>(() => privileged.Launch("/unused", [], []));
        var invalid = privileged with { Uid = uint.MaxValue, Gid = 1 };
        Assert.Throws<ArgumentException>(() => PtyAccount.Resolve(
            new Dictionary<string, object?> { ["username"] = "ada" }, (_, _) => invalid));
        if (!OperatingSystem.IsLinux())
            Assert.Throws<NotSupportedException>(() => PtyAccount.ForProgram(new Dictionary<string, object?> { ["username"] = "ada" }));
    }

    [Fact]
    public void A_specific_uid_precedes_names_and_an_explicit_group_replaces_the_default()
    {
        var config = new Dictionary<string, object?>
        {
            ["run_as_uid"] = 101, ["run_as_gid"] = 23, ["run_as"] = "ignored", ["username"] = "other",
        };
        var account = PtyAccount.Resolve(config, (name, uid) =>
        {
            Assert.Null(name);
            Assert.Equal(101U, uid);
            return new PtyAccount("ada", 101, 300, "/home/ada", "/bin/sh");
        });
        Assert.Equal(23U, account!.Gid);
    }

    [Theory]
    [InlineData(0x81ed, 0, true)]
    [InlineData(0x81fd, 0, false)]
    [InlineData(0x81ef, 0, false)]
    [InlineData(0x81ed, 22, false)]
    [InlineData(0xa1ed, 0, false)]
    [InlineData(0x41ed, 0, false)]
    public void Privilege_drop_requires_a_root_owned_regular_helper(int mode, int uid, bool accepted)
    {
        var found = new Provide.Uterm.Platform.UnixFiles.Found(mode, (uint)uid, 100, 17);
        if (accepted) PtyAccount.RequireSwitchAuthority(0, found);
        else Assert.Contains("trusted /usr/bin/setpriv",
            Assert.Throws<NotSupportedException>(() => PtyAccount.RequireSwitchAuthority(0, found)).Message);
        foreach (var server in new uint?[] { null, 123 })
            Assert.Contains("Linux server running as root",
                Assert.Throws<NotSupportedException>(() => PtyAccount.RequireSwitchAuthority(server, found)).Message);
    }

    [Fact]
    public void Native_account_fields_are_copied_before_releasing_the_lookup_buffer()
    {
        var entry = new PtyAccount.Passwd { Uid = 3200000001, Gid = 3100000002 };
        PtyAccount? account;
        try
        {
            Assert.Throws<IOException>(() => entry.Decode(34, IntPtr.Zero));
            Assert.Null(entry.Decode(0, IntPtr.Zero));
            entry.Name = Marshal.StringToCoTaskMemUTF8("testuser");
            Assert.Equal(new PtyAccount("testuser", entry.Uid, entry.Gid, "/", "/bin/sh"),
                entry.Decode(0, entry.Name));
            entry.Home = Marshal.StringToCoTaskMemUTF8("/home/Åda");
            entry.Shell = Marshal.StringToCoTaskMemUTF8("/bin/test");
            account = entry.Decode(0, entry.Name);
        }
        finally
        {
            Marshal.FreeCoTaskMem(entry.Name);
            Marshal.FreeCoTaskMem(entry.Home);
            Marshal.FreeCoTaskMem(entry.Shell);
        }
        Assert.Equal(new PtyAccount("testuser", 3200000001, 3100000002, "/home/Åda", "/bin/test"), account);
    }

    // Opt in only on an isolated Linux test image with an empty synthetic UID range.
    // Resolve user records through libc, without invoking the launch helper.
    [Fact]
    public void A_missing_Linux_name_is_refused_but_an_explicit_numeric_identity_needs_no_passwd_entry()
    {
        if (!OperatingSystem.IsLinux() || Environment.GetEnvironmentVariable("UTERM_ISOLATED_NSS") != "1") return;
        const string missing = "uterm_synthetic_no_account";
        var refusal = Assert.Throws<ArgumentException>(() =>
            PtyAccount.ForProgram(new Dictionary<string, object?> { ["username"] = missing }));
        Assert.Equal($"no such OS user: '{missing}'", refusal.Message);
        const uint absent = 3750000042;
        var account = PtyAccount.ForProgram(new Dictionary<string, object?> { ["run_as_uid"] = absent });
        Assert.False(account.Known);
        Assert.Equal(absent, account.Uid);
        Assert.Equal(absent, account.Gid);
        Assert.Equal("/", account.Home);
        Assert.Equal("/bin/sh", account.Shell);
    }
}
