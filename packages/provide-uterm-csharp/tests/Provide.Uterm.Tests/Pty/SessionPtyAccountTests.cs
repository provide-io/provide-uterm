//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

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
        var launch = user.Launch("/bin/echo", ["hello"], new() { ["TERM"] = "xterm" });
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
}
