//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.Json;
using Provide.Uterm.Connectors;
using Provide.Uterm.Pty;
using Provide.Uterm.Transports;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Pty;

/// <summary>
/// What of the server's environment the program of a session gets, against
/// testdata/ptyconnector_golden.json § environments. The rows of a PAM login, of another
/// user, of a configured env and of a capture are left out: these programs have none.
/// </summary>
public sealed class ChildEnvironmentTests
{
    private const string Hidden = "UTERM_WORKER_BEARER_TOKEN";

    private static Dictionary<string, string> Map(JsonElement row, string key) =>
        row.GetProperty(key).EnumerateObject().ToDictionary(one => one.Name, one => one.Value.GetString()!);

    [Fact]
    public void A_program_gets_only_what_is_named()
    {
        var rows = Rows("ptyconnector_golden.json", "environments", 12).Where(row =>
            !row.GetProperty("pam").EnumerateObject().Any() && !row.GetProperty("configured").EnumerateObject().Any()
            && row.GetProperty("user").ValueKind == JsonValueKind.Null && row.GetProperty("capture_socket").ValueKind == JsonValueKind.Null).ToList();
        Assert.Equal(2, rows.Count);
        foreach (var row in rows)
        {
            Assert.Equal(Map(row, "child"), ChildEnvironment.Of(Map(row, "server"), ignoreCase: false));
        }
    }

    [Fact]
    public void Windows_writes_the_names_as_it_likes()
    {
        var child = ChildEnvironment.Of(
            new Dictionary<string, string> { ["Path"] = "C:\\bin", ["SystemRoot"] = "C:\\Windows", ["Uterm_Token"] = "x" }, ignoreCase: true);
        Assert.Equal(["Path", "SystemRoot"], child.Keys.Order(StringComparer.Ordinal));
    }

    private static async Task<string> SaidAsync(Func<byte[], Task> send, Func<Task<byte[]>> receive)
    {
        // The marker in two parts, so that an echo of the line is not taken for the answer.
        await send(Encoding.UTF8.GetBytes($"echo \"<${{{Hidden}:-none}}>\"; echo 'do''ne'\n"));
        var said = new StringBuilder();
        for (var until = DateTime.UtcNow.AddSeconds(20); DateTime.UtcNow < until && !said.ToString().Contains("done", StringComparison.Ordinal);)
        {
            said.Append(Encoding.UTF8.GetString(await receive()));
        }

        return said.ToString();
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task A_program_of_a_session_knows_no_secret_of_the_server(bool native)
    {
        if (OperatingSystem.IsWindows()) return;
        Environment.SetEnvironmentVariable(Hidden, "s3cret");
        try
        {
            // A program that a person starts keeps that person's environment.
            using (var own = new PtyTransport("/bin/sh") { PreferNativePty = native })
            {
                await own.ConnectAsync("local", 0);
                Assert.Equal(native, own.IsNativePty);
                Assert.Contains("<s3cret>", await SaidAsync(data => own.SendAsync(data), () => own.ReceiveAsync(4096, TimeSpan.FromMilliseconds(200))));
            }

            using var given = new PtyTransport("/bin/sh") { PreferNativePty = native, ProgramEnvironment = ChildEnvironment.OfThisProcess() };
            await given.ConnectAsync("local", 0);
            var said = await SaidAsync(data => given.SendAsync(data), () => given.ReceiveAsync(4096, TimeSpan.FromMilliseconds(200)));
            Assert.Contains("<none>", said);
            Assert.DoesNotContain("s3cret", said);
        }
        finally
        {
            Environment.SetEnvironmentVariable(Hidden, null);
        }
    }
}
