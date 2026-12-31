//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using System.Text.Json;
using Provide.Uterm.Cli;
using Provide.Uterm.Platform;
using Provide.Uterm.Server;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Tests.Cli;

[Collection("UTERM_TEST_MODE")]
public class CliParityCommandsTests
{
    private sealed class TicketResponse(string path, HttpStatusCode status = HttpStatusCode.OK) : HttpMessageHandler
    {
        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken) =>
            Task.FromResult(new HttpResponseMessage(status)
            {
                Content = new StringContent(JsonSerializer.Serialize(new { url = path })),
            });
    }

    [Fact]
    public async Task Open_RejectsInvalidBasesPathsAndOversizedResponses()
    {
        foreach (var item in SecurityCorpus.Golden("open_golden.json", "invalid_bases").EnumerateArray())
        {
            using var handler = new TicketResponse("/app/");
            await Assert.ThrowsAsync<ArgumentException>(() => OpenCommand.RequestLoginTicketAsync(item.GetString()!, "tok", handler));
        }

        foreach (var item in SecurityCorpus.Golden("open_golden.json", "invalid_paths").EnumerateArray())
        {
            using var handler = new TicketResponse(item.GetString()!);
            await Assert.ThrowsAsync<InvalidOperationException>(() => OpenCommand.RequestLoginTicketAsync(OpenCommand.DefaultOpenUrl, "tok", handler));
        }

        using var oversized = new TicketResponse("/" + new string('a', 4096));
        await Assert.ThrowsAsync<HttpRequestException>(() => OpenCommand.RequestLoginTicketAsync(OpenCommand.DefaultOpenUrl, "tok", oversized));
        using var redirect = new TicketResponse("private", HttpStatusCode.Redirect);
        var error = await Assert.ThrowsAsync<HttpRequestException>(() => OpenCommand.RequestLoginTicketAsync(OpenCommand.DefaultOpenUrl, "tok", redirect));
        Assert.DoesNotContain("private", error.Message, StringComparison.Ordinal);
    }

    [Fact]
    public void Doctor_Executes_And_FormatsReport()
    {
        using var o = new StringWriter();
        using var e = new StringWriter();
        var port = FreePort();
        var code = Root.Execute(["doctor", "--port", port.ToString()], o, e);
        Assert.Equal(0, code);
        var text = o.ToString();
        Assert.Contains("dotnet", text, StringComparison.Ordinal);
        Assert.Contains("pty", text, StringComparison.Ordinal);
        Assert.Contains("server", text, StringComparison.Ordinal);
        Assert.Contains("frontend", text, StringComparison.Ordinal);
        Assert.Contains("port", text, StringComparison.Ordinal);
        Assert.Contains("dev-token", text, StringComparison.Ordinal);
        Assert.Contains("[PASS]", text, StringComparison.Ordinal);
    }

    [Fact]
    public void Doctor_PortInUse_Warns()
    {
        using var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        var occupiedPort = ((IPEndPoint)listener.LocalEndpoint).Port;
        try
        {
            var check = DoctorCommand.CheckPortAvailable(occupiedPort);
            Assert.Equal(DoctorCommand.StatusWarn, check.Status);
            Assert.Contains("in use", check.Detail, StringComparison.OrdinalIgnoreCase);
        }
        finally
        {
            listener.Stop();
        }
    }

    [Fact]
    public void Doctor_DevTokenPermissions_ChecksStrictAndLoose()
    {
        var path = Path.Combine(Path.GetTempPath(), $"uterm-doctor-tok-{Guid.NewGuid():N}");
        try
        {
            // Missing file -> PASS
            var missing = DoctorCommand.CheckDevTokenPermissions(path);
            Assert.Equal(DoctorCommand.StatusPass, missing.Status);

            File.WriteAllText(path, "dummy-token");
            if (OsPlatform.HasUnixFileModes)
            {
                FileIo.FileIo.TrySetUnixFileMode(path, UnixFileMode.UserRead | UnixFileMode.UserWrite);
                var strict = DoctorCommand.CheckDevTokenPermissions(path);
                Assert.Equal(DoctorCommand.StatusPass, strict.Status);
                Assert.Contains("0600", strict.Detail, StringComparison.Ordinal);

                FileIo.FileIo.TrySetUnixFileMode(
                    path,
                    UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.GroupRead | UnixFileMode.OtherRead);
                var loose = DoctorCommand.CheckDevTokenPermissions(path);
                Assert.Equal(DoctorCommand.StatusWarn, loose.Status);
                Assert.Contains("chmod 600", loose.Detail, StringComparison.Ordinal);
            }
        }
        finally
        {
            if (File.Exists(path)) File.Delete(path);
        }
    }

    [Fact]
    public void Doctor_InvalidPort_ExitsTwo()
    {
        using var e = new StringWriter();
        var code = Root.Execute(["doctor", "--port", "notanumber"], TextWriter.Null, e);
        Assert.Equal(2, code);
        Assert.Contains("--port", e.ToString(), StringComparison.Ordinal);
    }

    [Fact]
    public void McpConfig_DefaultAndCustomFlags_MatchPythonContract()
    {
        using (var o = new StringWriter())
        {
            var code = Root.Execute(["mcp-config"], o, TextWriter.Null);
            Assert.Equal(0, code);
            using var doc = JsonDocument.Parse(o.ToString());
            var uterm = doc.RootElement.GetProperty("mcpServers").GetProperty("uterm");
            Assert.Equal("uterm-mcp", uterm.GetProperty("command").GetString());
            var args = uterm.GetProperty("args").EnumerateArray().Select(x => x.GetString()!).ToArray();
            Assert.Equal(["--url", "http://127.0.0.1:8780", "--role", "viewer"], args);
        }

        using (var o = new StringWriter())
        {
            var code = Root.Execute(
                ["mcp-config", "--url", "http://127.0.0.1:9999/", "--role", "operator"],
                o,
                TextWriter.Null);
            Assert.Equal(0, code);
            using var doc = JsonDocument.Parse(o.ToString());
            var uterm = doc.RootElement.GetProperty("mcpServers").GetProperty("uterm");
            var args = uterm.GetProperty("args").EnumerateArray().Select(x => x.GetString()!).ToArray();
            Assert.Equal(["--url", "http://127.0.0.1:9999", "--role", "operator"], args);
        }
    }

    [Fact]
    public void McpConfig_InvalidRole_ExitsTwo()
    {
        using var e = new StringWriter();
        var code = Root.Execute(["mcp-config", "--role", "superuser"], TextWriter.Null, e);
        Assert.Equal(2, code);
        Assert.Contains("--role", e.ToString(), StringComparison.Ordinal);
    }

    [Fact]
    public void Open_NonLoopbackUrl_IsRejected()
    {
        using var e = new StringWriter();
        var code = Root.Execute(
            ["open", "--url", "https://example.com", "--token", "some-tok", "--no-browser"],
            TextWriter.Null,
            e);
        Assert.Equal(1, code);
        Assert.Contains("loopback", e.ToString(), StringComparison.OrdinalIgnoreCase);
    }

    [Fact]
    public void Open_MissingToken_ExitsOne()
    {
        var missingPath = Path.Combine(Path.GetTempPath(), $"uterm-missing-tok-{Guid.NewGuid():N}");
        var prev = Environment.GetEnvironmentVariable("UTERM_DEV_TOKEN_PATH");
        Environment.SetEnvironmentVariable("UTERM_DEV_TOKEN_PATH", missingPath);
        try
        {
            using var e = new StringWriter();
            var code = Root.Execute(["open", "--no-browser"], TextWriter.Null, e);
            Assert.Equal(1, code);
            Assert.Contains("no dev token found", e.ToString(), StringComparison.OrdinalIgnoreCase);
        }
        finally
        {
            Environment.SetEnvironmentVariable("UTERM_DEV_TOKEN_PATH", prev);
        }
    }

    [Fact]
    public async Task Open_EndToEnd_MintsTicketAndExchangesForCookie()
    {
        var cfg = UtermServerConfig.Default();
        cfg.Server.Host = "127.0.0.1";
        cfg.Server.Port = 0;

        var tempToken = Path.Combine(Path.GetTempPath(), $"uterm-open-e2e-{Guid.NewGuid():N}");
        var prevEnv = Environment.GetEnvironmentVariable("UTERM_DEV_TOKEN_PATH");
        Environment.SetEnvironmentVariable("UTERM_DEV_TOKEN_PATH", tempToken);

        var openedUrls = new List<string>();
        var prevOpener = OpenCommand.OpenBrowser;
        OpenCommand.OpenBrowser = url => openedUrls.Add(url);

        try
        {
            var (server, devToken) = ServerFactory.CreateFromConfig(cfg);
            Assert.False(string.IsNullOrWhiteSpace(devToken));

            await using (server)
            {
                await server.StartAsync();
                var baseUrl = server.BaseAddress!;

                // 1. --no-browser with dev token file (no --token flag)
                using (var o = new StringWriter())
                using (var e = new StringWriter())
                {
                    var code = Root.Execute(["open", "--url", baseUrl, "--no-browser"], o, e);
                    Assert.Equal(0, code);
                    var loginUrl = o.ToString().Trim();
                    Assert.StartsWith($"{baseUrl.TrimEnd('/')}/app/?ticket=", loginUrl, StringComparison.Ordinal);
                    Assert.Empty(openedUrls);

                    // Verify the minted URL exchanges for a 303 + HttpOnly cookie.
                    using var client = new HttpClient(new HttpClientHandler { AllowAutoRedirect = false });
                    var resp = await client.GetAsync(loginUrl);
                    Assert.Equal(HttpStatusCode.SeeOther, resp.StatusCode);
                    Assert.Equal("/app/", resp.Headers.Location?.ToString());
                }

                // 2. Without --no-browser and with explicit --token
                using (var o = new StringWriter())
                using (var e = new StringWriter())
                {
                    var code = Root.Execute(["open", "--url", baseUrl, $"--token={devToken}"], o, e);
                    Assert.Equal(0, code);
                    var loginUrl = o.ToString().Trim();
                    Assert.Single(openedUrls);
                    Assert.Equal(loginUrl, openedUrls[0]);
                }

                // 3. Invalid token -> HTTP 401 -> exit 1
                using (var e = new StringWriter())
                {
                    var code = Root.Execute(["open", "--url", baseUrl, "--token", "bad-token", "--no-browser"], TextWriter.Null, e);
                    Assert.Equal(1, code);
                    Assert.Contains("401", e.ToString(), StringComparison.Ordinal);
                }
            }
        }
        finally
        {
            OpenCommand.OpenBrowser = prevOpener;
            Environment.SetEnvironmentVariable("UTERM_DEV_TOKEN_PATH", prevEnv);
            if (File.Exists(tempToken)) File.Delete(tempToken);
        }
    }

    private static int FreePort()
    {
        using var l = new TcpListener(IPAddress.Loopback, 0);
        l.Start();
        var p = ((IPEndPoint)l.LocalEndpoint).Port;
        l.Stop();
        return p;
    }
}
