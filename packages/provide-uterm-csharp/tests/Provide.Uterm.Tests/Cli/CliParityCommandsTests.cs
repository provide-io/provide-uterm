//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Diagnostics;
using System.Net;
using System.Net.Sockets;
using System.Text.Json;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.Extensions.Logging;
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
    public void Doctor_JsonReportsWarningsAndStableNames()
    {
        using var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        var port = ((IPEndPoint)listener.LocalEndpoint).Port;
        using var output = new StringWriter();
        using var error = new StringWriter();
        var code = Root.Execute(["doctor", "--port", port.ToString(), "--json"], output, error);
        Assert.Equal(0, code);
        Assert.Empty(error.ToString());
        using var document = JsonDocument.Parse(output.ToString());
        Assert.True(document.RootElement.GetProperty("ok").GetBoolean());
        var checks = document.RootElement.GetProperty("checks");
        Assert.Equal(new[] { "runtime", "pty", "server", "frontend", "port", "dev-token" },
            checks.EnumerateArray().Select(check => check.GetProperty("name").GetString()));
        Assert.Equal("WARN", checks[4].GetProperty("status").GetString());
        foreach (var check in checks.EnumerateArray())
            Assert.False(string.IsNullOrWhiteSpace(check.GetProperty("message").GetString()));
    }

    [Theory]
    [InlineData("vite-manifest.json")]
    [InlineData(".vite/manifest.json")]
    public void Doctor_DetectsFrontendManifests(string file)
    {
        var dir = Directory.CreateTempSubdirectory();
        try
        {
            Assert.Equal(DoctorCommand.StatusWarn, DoctorCommand.CheckFrontendAssets(dir.FullName).Status);
            var manifest = Path.Combine(dir.FullName, file);
            Directory.CreateDirectory(Path.GetDirectoryName(manifest)!);
            File.WriteAllText(manifest, "{}");
            Assert.Equal(DoctorCommand.StatusPass, DoctorCommand.CheckFrontendAssets(dir.FullName).Status);
        }
        finally
        {
            dir.Delete(recursive: true);
        }
    }

    [Fact]
    public void Doctor_ReportsUnsupportedRuntimeAndUnavailablePty()
    {
        var runtime = DoctorCommand.CheckRuntimeVersion(new Version(9, 0));
        Assert.Equal(DoctorCommand.StatusFail, runtime.Status);
        Assert.Contains("requires >= 10.0", runtime.Detail, StringComparison.Ordinal);
        var pty = DoctorCommand.PtyResult(false, "not supported");
        Assert.Equal(DoctorCommand.StatusWarn, pty.Status);
        Assert.Equal("PTY unavailable: not supported", pty.Detail);
        Assert.Equal(DoctorCommand.StatusPass, DoctorCommand.PtyResult(true, "ok").Status);
    }

    [Theory]
    [InlineData(UnixFileMode.UserRead, DoctorCommand.StatusPass, "0400")]
    [InlineData(UnixFileMode.UserRead | UnixFileMode.GroupWrite, DoctorCommand.StatusWarn, "0420")]
    public void Doctor_ChecksReportedModesEvenOnHostsWithoutUnixPermissions(UnixFileMode mode, string status, string octal)
    {
        var path = Path.GetTempFileName();
        try
        {
            var result = DoctorCommand.CheckDevTokenPermissions(path, _ => mode);
            Assert.Equal(status, result.Status);
            Assert.Contains(octal, result.Detail, StringComparison.Ordinal);
        }
        finally
        {
            File.Delete(path);
        }
    }

    [Fact]
    public void Doctor_TokenModeUnavailableOrFileDisappearsDuringCheck()
    {
        var path = Path.GetTempFileName();
        try
        {
            var unsupported = DoctorCommand.CheckDevTokenPermissions(path, null);
            Assert.Equal(DoctorCommand.StatusPass, unsupported.Status);
            Assert.Equal($"{path} present", unsupported.Detail);

            var failed = DoctorCommand.CheckDevTokenPermissions(path, _ => throw new IOException("file disappeared"));
            Assert.Equal(DoctorCommand.StatusWarn, failed.Status);
            Assert.Equal($"cannot stat {path}: file disappeared", failed.Detail);
        }
        finally
        {
            File.Delete(path);
        }
    }

    [Fact]
    public void Doctor_PortInUse_Warns()
    {
        using var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        var occupiedPort = ((IPEndPoint)listener.LocalEndpoint).Port;
        try
        {
            var loopback = DoctorCommand.CheckPortAvailable(occupiedPort, "localhost");
            Assert.Equal(DoctorCommand.StatusWarn, loopback.Status);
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
            if (!OsPlatform.HasUnixFileModes)
            {
                var present = DoctorCommand.CheckDevTokenPermissions(path);
                Assert.Equal(DoctorCommand.StatusPass, present.Status);
                Assert.Equal($"{path} present", present.Detail);
            }
            else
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
        var invalid = Assert.Throws<ArgumentException>("role", () => McpConfigCommand.BuildMcpConfig(role: "superuser"));
        Assert.Contains("viewer, operator, admin", invalid.Message, StringComparison.Ordinal);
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

    [Theory]
    [InlineData("{}", "missing ticket url")]
    [InlineData("not json", "cannot obtain a ticket")]
    public async Task Open_ReportsUnusableResponsesWithoutPrintingAUrl(string response, string message)
    {
        var builder = WebApplication.CreateSlimBuilder();
        builder.Logging.ClearProviders();
        builder.WebHost.UseUrls("http://127.0.0.1:0");
        await using var app = builder.Build();
        app.MapPost("/auth/ticket", () => response);
        await app.StartAsync();
        using var output = new StringWriter();
        using var error = new StringWriter();
        var code = Root.Execute(["open", "--url", app.Urls.Single(), "--token", "fixture", "--no-browser"], output, error);
        Assert.Equal(1, code);
        Assert.Empty(output.ToString());
        Assert.Contains(message, error.ToString(), StringComparison.Ordinal);
        Assert.DoesNotContain("fixture", error.ToString(), StringComparison.Ordinal);
    }

    [Fact]
    public void Open_UnavailableLauncherIsNonFatal()
    {
        ProcessStartInfo? request = null;
        OpenCommand.OpenBrowser(OpenCommand.DefaultOpenUrl, info =>
        {
            request = info;
            throw new System.ComponentModel.Win32Exception();
        });
        Assert.NotNull(request);
        Assert.Equal(OpenCommand.DefaultOpenUrl, request.FileName);
        Assert.True(request.UseShellExecute);
        Assert.Empty(request.Arguments);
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
        var prevOpener = OpenCommand.StartBrowser;
        OpenCommand.StartBrowser = info =>
        {
            openedUrls.Add(info.FileName);
            return null;
        };

        try
        {
            var (server, devToken) = ServerFactory.CreateFromConfig(cfg);
            Assert.False(string.IsNullOrWhiteSpace(devToken));

            await using (server)
            {
                await server.StartAsync();
                var baseUrl = server.BaseAddress!;

                using (var client = new HttpClient(new HttpClientHandler { AllowAutoRedirect = false, UseProxy = false }))
                {
                    var health = await SecurityCorpus.SendAsync(client, "GET", $"{baseUrl.TrimEnd('/')}/api/health");
                    Assert.Equal(200, health.Status);
                    Assert.Equal(Root.Version, health.Body.GetProperty("version").GetString());
                    var mint = $"{baseUrl.TrimEnd('/')}/auth/ticket";
                    using var missing = await client.PostAsync(mint, null);
                    Assert.Equal(HttpStatusCode.Unauthorized, missing.StatusCode);
                    client.DefaultRequestHeaders.Authorization = new("Basic", "fixture");
                    using var wrongScheme = await client.PostAsync(mint, null);
                    Assert.Equal(HttpStatusCode.Unauthorized, wrongScheme.StatusCode);
                }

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
            OpenCommand.StartBrowser = prevOpener;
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
