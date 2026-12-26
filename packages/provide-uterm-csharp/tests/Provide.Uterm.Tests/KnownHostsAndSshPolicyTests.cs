//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Provide.Uterm.Transports;
using Renci.SshNet;

namespace Provide.Uterm.Tests.SshPolicy;

public class KnownHostsAndSshPolicyTests
{
    // Replays ssh_credentials of testdata/security_connectors_golden.json, recorded from Python.
    [Fact]
    public void Only_the_credentials_in_the_options_are_offered()
    {
        using var golden = JsonDocument.Parse(File.ReadAllText(TestData.PathTo("security_connectors_golden.json")));
        var rows = golden.RootElement.GetProperty("ssh_credentials").EnumerateArray().ToList();
        Assert.Equal(4, rows.Count);
        foreach (var row in rows)
        {
            var name = row.GetProperty("name").GetString();
            var expected = row.GetProperty("offered");
            Assert.False(expected.GetProperty("agent").GetBoolean() || expected.GetProperty("kerberos").GetBoolean());
            var password = expected.GetProperty("password").GetString();

            using var rsa = RSA.Create(2048);
            var count = expected.GetProperty("keys").GetArrayLength();
            var ssh = new SshOptions
            {
                User = "u",
                Password = row.GetProperty("password").GetString(),
                Keys = [.. Enumerable.Repeat(new SshKeyAuth { PrivateKeyPem = Encoding.ASCII.GetBytes(rsa.ExportRSAPrivateKeyPem()) }, count)],
            };

            // The same password for a host that asks for one; and with nothing at all it may still let us in.
            List<string> methods = [.. Enumerable.Repeat("publickey", count), .. password is null ? Array.Empty<string>() : ["password", "keyboard-interactive"]];
            if (methods.Count == 0) methods = ["none"];
            Assert.Equal((name, string.Join(' ', methods)), (name, string.Join(' ', SshTransport.Credentials(ssh).Select(method => method.Name))));
        }
    }

    [Fact]
    public async Task Connect_FailsClosed_WithoutKnownHostsOrInsecure()
    {
        var tr = new SshTransport();
        var ex = await Assert.ThrowsAsync<InvalidOperationException>(() =>
            tr.ConnectAsync("127.0.0.1", 22, new ConnectOptions
            {
                Ssh = new SshOptions { User = "u", Password = "p" },
            }));
        Assert.Contains("host key verification", ex.Message, StringComparison.OrdinalIgnoreCase);
    }

    [Fact]
    public async Task Connect_FailsClosed_WhenKnownHostsFileMissing()
    {
        var tr = new SshTransport();
        var missing = Path.Combine(Path.GetTempPath(), "no-such-kh-" + Guid.NewGuid().ToString("N"));
        var ex = await Assert.ThrowsAsync<InvalidOperationException>(() =>
            tr.ConnectAsync("127.0.0.1", 22, new ConnectOptions
            {
                Ssh = new SshOptions
                {
                    User = "u",
                    Password = "p",
                    KnownHostsFiles = { missing },
                },
            }));
        Assert.Contains("no readable known_hosts", ex.Message, StringComparison.OrdinalIgnoreCase);
    }

    [Fact]
    public async Task Connect_WithInsecure_AttemptsConnection()
    {
        // Closed port → connection error after host-key policy allows insecure.
        var tr = new SshTransport();
        var closed = FreePort();
        await Assert.ThrowsAnyAsync<Exception>(() =>
            tr.ConnectAsync("127.0.0.1", closed, new ConnectOptions
            {
                Ssh = new SshOptions
                {
                    User = "u",
                    Password = "p",
                    InsecureSkipHostKeyVerify = true,
                },
                Timeout = TimeSpan.FromMilliseconds(400),
            }));
    }

    [Fact]
    public void Root_ProxySsh_RequiresUserAndKnownHosts()
    {
        var e = new StringWriter();
        var o = new StringWriter();
        var code = Provide.Uterm.Cli.Root.Execute(
            new[] { "proxy", "127.0.0.1", "22", "--transport", "ssh" }, o, e);
        Assert.Equal(1, code);
        Assert.Contains("ssh-user", e.ToString(), StringComparison.OrdinalIgnoreCase);

        e = new StringWriter();
        code = Provide.Uterm.Cli.Root.Execute(
            new[] { "proxy", "127.0.0.1", "22", "--transport", "ssh", "--ssh-user", "u" }, o, e);
        Assert.Equal(1, code);
        Assert.Contains("known-hosts", e.ToString(), StringComparison.OrdinalIgnoreCase);

        e = new StringWriter();
        o = new StringWriter();
        // --once with insecure should start and stop without connecting SSH
        var port = FreePort();
        code = Provide.Uterm.Cli.Root.Execute(
            new[]
            {
                "proxy", "127.0.0.1", "22", "--transport", "ssh", "--ssh-user", "u",
                "--insecure-ssh", "--port", port.ToString(), "--once", "--bind", "127.0.0.1",
            }, o, e);
        Assert.Equal(0, code);
        Assert.Contains("proxy ready", o.ToString(), StringComparison.OrdinalIgnoreCase);
    }
}
