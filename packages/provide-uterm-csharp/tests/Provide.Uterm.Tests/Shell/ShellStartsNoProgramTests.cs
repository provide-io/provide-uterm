//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Diagnostics;
using System.Globalization;
using System.Text.Json;
using Provide.Uterm.Connectors;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Shell;

/// <summary>Counts the programs that this process started, so nothing else may run beside it.</summary>
[CollectionDefinition(nameof(ShellStartsNoProgramTests), DisableParallelization = true)]
public sealed class AloneCollection;

/// <summary>
/// The type <c>shell</c> is the demonstration of the reference, whichever way a session comes
/// to be. Only <c>pty</c> starts a program on the machine of the server, and it is for admins.
/// </summary>
[Collection(nameof(ShellStartsNoProgramTests))]
public sealed class ShellStartsNoProgramTests
{
    /// <summary>The processes that this one started and that are still there, by their numbers alone.</summary>
    private static HashSet<int> Children()
    {
        if (OperatingSystem.IsLinux())
        {
            return Directory.EnumerateDirectories("/proc").Select(Path.GetFileName)
                .Where(name => int.TryParse(name, out var pid) && ParentOf(pid) == Environment.ProcessId)
                .Select(name => int.Parse(name!, CultureInfo.InvariantCulture)).ToHashSet();
        }

        using var ps = Process.Start(new ProcessStartInfo("/bin/ps", ["-A", "-o", "pid=,ppid="]) { RedirectStandardOutput = true })!;
        var rows = ps.StandardOutput.ReadToEnd().Split('\n', StringSplitOptions.RemoveEmptyEntries);
        ps.WaitForExit();
        return rows.Select(row => row.Split(' ', StringSplitOptions.RemoveEmptyEntries).Select(n => int.Parse(n, CultureInfo.InvariantCulture)).ToArray())
            .Where(row => row[1] == Environment.ProcessId && row[0] != ps.Id).Select(row => row[0]).ToHashSet();
    }

    private static int ParentOf(int pid)
    {
        try
        {
            var stat = File.ReadAllText($"/proc/{pid}/stat");
            return int.Parse(stat[(stat.LastIndexOf(')') + 2)..].Split(' ')[1], CultureInfo.InvariantCulture);
        }
        catch (IOException)
        {
            return 0; // It has ended meanwhile.
        }
    }

    [Fact]
    public async Task The_registry_makes_the_demonstration_for_a_shell()
    {
        if (OperatingSystem.IsWindows()) return;
        var registry = new ConnectorRegistry();
        var before = Children();
        var shell = registry.Create("shell", new Dictionary<string, object?> { ["session_id"] = "one", ["display_name"] = "First" });
        Assert.IsType<ReferenceShellConnector>(shell);
        await shell.StartAsync();
        Assert.True(shell.IsConnected());
        Assert.Contains("First (one)", shell.Snapshot().Screen, StringComparison.Ordinal);
        await shell.HandleInputAsync("echo $((41+1))\n");
        Assert.Contains("session: received \"echo $((41+1))\"", Assert.Single(shell.Events())["screen"]!.ToString(), StringComparison.Ordinal);
        Assert.Empty(shell.Events());
        shell.HandleControl("pause");
        shell.SetMode("hijack");
        shell.Clear();
        Assert.Equal(["snapshot", "worker_hello", "snapshot", "snapshot"], shell.Events().Select(one => one["type"]!.ToString()));
        Assert.Contains("input_mode: hijack", shell.Analysis(), StringComparison.Ordinal);
        Assert.Null(shell.Session());
        Assert.Empty(Children().Except(before));
        await shell.StopAsync();
        Assert.False(shell.IsConnected());

        // The one that does start a program is seen by the same count.
        var terminal = registry.Create("pty", new Dictionary<string, object?> { ["shell"] = "/bin/sh" });
        await terminal.StartAsync();
        Assert.Single(Children().Except(before));
        await terminal.StopAsync();
    }

    [Theory]
    [InlineData("shell")]
    [InlineData("command")]
    [InlineData("cwd")]
    [InlineData("args")]
    public void A_shell_takes_nothing_that_names_a_program(string key)
    {
        var refused = Assert.Throws<ArgumentException>(
            () => new ConnectorRegistry().Create("shell", new Dictionary<string, object?> { ["session_id"] = "one", [key] = "/bin/sh" }));
        Assert.Contains(key, refused.Message, StringComparison.Ordinal);
    }

    /// <summary>The session of the configuration, one made, a quick connect and a profile's connect.</summary>
    [Fact]
    public async Task No_door_of_the_server_leads_from_a_shell_to_a_program()
    {
        if (OperatingSystem.IsWindows()) return;
        var before = Children();
        await using var server = await C100Server.StartAsync();
        using var http = server.Http(server.TokenFor("olga", "acme", "operator"));
        using var admin = server.Http(server.AdminToken);
        var made = new List<string> { C100Server.Session };
        async Task<JsonElement> PostAsync(string path, object body)
        {
            var (status, answer) = await SendAsync(http, "POST", path, JsonSerializer.Serialize(body));
            Assert.True(status == 200, $"{path}: {status} {answer}");
            return answer;
        }

        await PostAsync("/api/sessions", new { session_id = "made", connector_type = "shell", auto_start = true });
        made.Add("made");
        made.Add(Text(await PostAsync("/api/connect", new { connector_type = "shell" }), "session_id")!);
        var profile = Text(await PostAsync("/api/profiles", new { name = "p", connector_type = "shell" }), "profile_id");
        made.Add(Text(await PostAsync($"/api/profiles/{profile}/connect", new { }), "session_id")!);
        foreach (var id in made)
        {
            var (_, screen) = await SendAsync(admin, "GET", $"/api/sessions/{id}/snapshot");
            Assert.Contains("Session online.", Text(screen, "screen"), StringComparison.Ordinal);
        }

        Assert.Empty(Children().Except(before));
    }
}
