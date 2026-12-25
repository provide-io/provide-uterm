//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using Xunit;

namespace Provide.Uterm.Tests.Server;

public class StaticUiSriTests
{
    private static UtermServer Server(UtermServerConfig cfg)
    {
        var clock = new RealClock();
        var hub = new TermHub(new TermHubConfig { Clock = clock });
        return new UtermServer(new ServerDeps
        {
            Hub = hub,
            Auth = new LocalIdentityProvider(cfg.Auth, new ApiKeyStore()),
            Authz = new AuthorizationService(),
            Config = cfg,
            Registry = new InMemorySessionRegistry(cfg.Sessions),
            Clock = clock,
            Version = "test",
        });
    }

    [Fact]
    public void FallbackShell_Emits_Sri_When_Configured()
    {
        var cfg = UtermServerConfig.Default();
        cfg.Ui.XtermCdn = "https://cdn.jsdelivr.net/npm/@xterm/xterm@6.0.0";
        cfg.Ui.XtermCdnIntegrity = "sha384-testcss";
        cfg.Ui.FitAddonCdn = "https://cdn.jsdelivr.net/npm/@xterm/addon-fit@0.11.0";
        cfg.Ui.FitAddonCdnIntegrity = "sha384-testfit";
        var html = Server(cfg).BuildFallbackShellHtml("inspect/demo");
        Assert.Contains("integrity=\"sha384-testcss\"", html, StringComparison.Ordinal);
        Assert.Contains("crossorigin=\"anonymous\"", html, StringComparison.Ordinal);
        Assert.Contains("xterm.css", html, StringComparison.Ordinal);
        Assert.Contains("integrity=\"sha384-testfit\"", html, StringComparison.Ordinal);
        Assert.Contains("addon-fit.js", html, StringComparison.Ordinal);
    }

    [Fact]
    public void FallbackShell_Omits_Integrity_Without_Config()
    {
        var cfg = UtermServerConfig.Default();
        var html = Server(cfg).BuildFallbackShellHtml("");
        Assert.DoesNotContain("integrity=", html, StringComparison.Ordinal);
    }

    // Replays page_bootstrap of testdata/security_output_golden.json. The shell is
    // the one page of this port that carries free text, the path it was asked for.
    // It escapes more than the reference (&, > and ' too), so what is compared is
    // what the browser reads: no < inside the element, and the same text out of it.
    [Fact]
    public void Shell_data_cannot_leave_its_element()
    {
        var server = Server(UtermServerConfig.Default());
        using var golden = JsonDocument.Parse(File.ReadAllText(TestData.PathTo("security_output_golden.json")));
        var rows = golden.RootElement.GetProperty("page_bootstrap").EnumerateArray().ToList();
        Assert.Equal(5, rows.Count);
        foreach (var row in rows)
        {
            var title = row.GetProperty("title").GetString()!;
            Assert.Equal(title, Data(row.GetProperty("element").GetString()!).GetProperty("title").GetString());
            Assert.Equal(title, Data(server.BuildFallbackShellHtml(title)).GetProperty("path").GetString());
        }

        static JsonElement Data(string html)
        {
            var start = html.IndexOf('>', html.IndexOf("app-bootstrap", StringComparison.Ordinal)) + 1;
            var text = html[start..html.IndexOf('<', start)];
            Assert.StartsWith("</script>", html[(start + text.Length)..], StringComparison.Ordinal);
            return JsonDocument.Parse(text).RootElement;
        }
    }
}
