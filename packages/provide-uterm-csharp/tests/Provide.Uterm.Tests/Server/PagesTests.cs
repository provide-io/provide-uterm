//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Text.Json;
using Provide.Uterm.Server;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;
using Xunit;

namespace Provide.Uterm.Tests.Server;

/// <summary>The server's HTML pages, as <c>ui.py</c> and <c>routes/pages.py</c> have them.</summary>
public sealed class PagesTests : IDisposable
{
    private const string React = """{"src/main.tsx": {"file": "assets/main-A.js", "css": ["assets/main-A.css"]}}""";
    private const string Vanilla = """{"src/hijack.ts": {"file": "assets/hijack_script-A.js"}}""";

    private readonly string _root = Directory.CreateTempSubdirectory("uterm-pages-").FullName;

    public void Dispose() => Directory.Delete(_root, recursive: true);

    private string Build(params (string Name, string Text)[] files)
    {
        var site = Path.Combine(_root, Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(site);
        foreach (var (name, text) in files)
        {
            var path = Path.Combine(site, name);
            Directory.CreateDirectory(Path.GetDirectoryName(path)!);
            File.WriteAllText(path, text);
        }

        return site;
    }

    private static JsonElement Data(string html)
    {
        var start = html.IndexOf('>', html.IndexOf("app-bootstrap", StringComparison.Ordinal)) + 1;
        var text = html[start..html.IndexOf('<', start)];
        Assert.StartsWith("</script>", html[(start + text.Length)..], StringComparison.Ordinal);
        return JsonDocument.Parse(text).RootElement;
    }

    private static Task<C100Server> Serve(string? frontendDir, Action<UtermServerConfig>? configure = null) =>
        C100Server.StartAsync(new C100Server.Options
        {
            Configure = configure,
            Deps = (cfg, hub) =>
            {
                var d = C100Server.Default(cfg, hub);
                return new ServerDeps
                {
                    Hub = d.Hub, Auth = d.Auth, Authz = d.Authz, Config = d.Config, Registry = d.Registry,
                    ApiKeys = d.ApiKeys, Profiles = d.Profiles, Version = d.Version, FrontendDir = frontendDir,
                };
            },
        });

    // ---- what a page holds ---------------------------------------------------

    [Fact]
    public void A_page_from_elsewhere_carries_its_integrity_only_when_there_is_one()
    {
        var ui = new UiConfig();
        var pages = new UiPages(null);
        Assert.DoesNotContain("integrity=", pages.Page(ui, "dashboard", "t"), StringComparison.Ordinal);
        ui.XtermCdnIntegrity = "sha384-xterm";
        ui.FitAddonCdnIntegrity = "sha384-fit";
        var html = pages.Page(ui, "dashboard", "t");
        Assert.Contains(
            $"<script src='{ui.XtermCdn}/lib/xterm.js' integrity='sha384-xterm' crossorigin='anonymous'></script>",
            html, StringComparison.Ordinal);
        Assert.Contains(
            $"<script src='{ui.FitAddonCdn}/lib/addon-fit.js' integrity='sha384-fit' crossorigin='anonymous'></script>",
            html, StringComparison.Ordinal);
    }

    // Replays page_bootstrap of testdata/security_output_golden.json. The page
    // escapes more than the reference (&, > and ' too), so what is compared is what
    // the browser reads: no < inside the element, and the same text out of it.
    [Fact]
    public void Page_data_cannot_leave_its_element()
    {
        using var golden = JsonDocument.Parse(File.ReadAllText(TestData.PathTo("security_output_golden.json")));
        var rows = golden.RootElement.GetProperty("page_bootstrap").EnumerateArray().ToList();
        Assert.Equal(5, rows.Count);
        foreach (var row in rows)
        {
            var title = row.GetProperty("title").GetString()!;
            Assert.Equal(title, Data(row.GetProperty("element").GetString()!).GetProperty("title").GetString());
            Assert.Equal(title, Data(new UiPages(null).Page(new UiConfig(), "dashboard", title)).GetProperty("title").GetString());
        }
    }

    // Replays `pages` of testdata/pages_golden.json. The two escape in different ways, and write
    // JSON with and without spaces, so what is compared is what the browser reads.
    [Fact]
    public void Each_page_is_the_one_of_the_reference()
    {
        var rows = SecurityCorpus.Rows("pages_golden.json", "pages", 92);
        foreach (var row in rows)
        {
            var ui = new UiConfig();
            foreach (var given in row.GetProperty("ui").EnumerateObject())
            {
                var name = given.Name.Replace("_", "", StringComparison.Ordinal);
                typeof(UiConfig).GetProperties().Single(field => string.Equals(field.Name, name, StringComparison.OrdinalIgnoreCase))
                    .SetValue(ui, given.Value.GetString());
            }

            var files = new[] { ("vite-manifest.json", "vite"), ("vanilla-manifest.json", "vanilla") }
                .Where(file => row.GetProperty(file.Item2).ValueKind != JsonValueKind.Null)
                .Select(file => (file.Item1, row.GetProperty(file.Item2).GetRawText())).ToArray();
            var html = SecurityCorpus.Text(row, "html")!;
            var data = Data(html);
            var session = data.TryGetProperty("session_id", out var id)
                ? new PageSession(id.GetString()!, data.GetProperty("surface").GetString()!, data.GetProperty("share_role").GetString())
                : (PageSession?)null;
            var page = new UiPages(Build(files)).Page(
                ui, SecurityCorpus.Text(row, "kind")!, SecurityCorpus.Text(row, "title")!, session, row.GetProperty("gateway").GetBoolean());
            Assert.Equal(Around(html), Around(page));
            Assert.True(JsonElement.DeepEquals(data, Data(page)), $"{data}\n{Data(page)}");
        }

        static string Around(string html)
        {
            var start = html.IndexOf('>', html.IndexOf("app-bootstrap", StringComparison.Ordinal)) + 1;
            return WebUtility.HtmlDecode(html[..start] + html[html.IndexOf('<', start)..]);
        }
    }

    [Fact]
    public void The_react_app_takes_over_every_page_when_it_was_built()
    {
        // Both names: the one without a leading dot survives packaging and goes first.
        var pages = new UiPages(Build(
            ("vite-manifest.json", React), (".vite/manifest.json", "{}"), ("vanilla-manifest.json", Vanilla)));
        var ui = new UiConfig { AssetsPath = "/ui" };
        var html = pages.Page(ui, "session", "t", new PageSession("s", "user", null));
        Assert.Contains("<div id='app-root'></div>", html, StringComparison.Ordinal);
        Assert.Contains(
            "<link rel='stylesheet' href='/ui/assets/main-A.css'><script type='module' src='/ui/assets/main-A.js'></script>",
            html, StringComparison.Ordinal);
        // It registers the elements itself; the other entry would do so again and throw.
        Assert.DoesNotContain("hijack_script", html, StringComparison.Ordinal);

        Assert.Contains(
            "/assets/main-A.js",
            new UiPages(Build((".vite/manifest.json", React))).Page(new UiConfig(), "dashboard", "t"),
            StringComparison.Ordinal);
    }

    [Theory]
    [InlineData(Vanilla, "/assets/hijack_script-A.js")]
    [InlineData(null, "/hijack.js")]
    public void Without_it_the_session_page_loads_the_plain_element(string? manifest, string script)
    {
        var pages = new UiPages(manifest is null ? null : Build(("vanilla-manifest.json", manifest)));
        var html = pages.Page(new UiConfig(), "operator", "t", new PageSession("s", "operator", null));
        Assert.Contains("<uterm-session id='app-root'></uterm-session>", html, StringComparison.Ordinal);
        Assert.Contains(script + "'></script>", html, StringComparison.Ordinal);
        Assert.DoesNotContain("<uterm-session", pages.Page(new UiConfig(), "connect", "t"), StringComparison.Ordinal);
    }

    // ---- who gets which ------------------------------------------------------

    [Theory]
    [InlineData("/app/", """{"page_kind":"dashboard","title":"Provide Terminal Server","app_path":"/app","assets_path":"/ui"}""", "operator")]
    [InlineData("/app/connect", """{"page_kind":"connect","title":"Provide Terminal Server","app_path":"/app","assets_path":"/ui"}""", "operator")]
    [InlineData("/app/session/demo", """{"page_kind":"session","title":"Demo","app_path":"/app","assets_path":"/ui","session_id":"demo","surface":"user","share_role":null}""", "user")]
    [InlineData("/app/operator/demo", """{"page_kind":"operator","title":"Demo","app_path":"/app","assets_path":"/ui","session_id":"demo","surface":"operator","share_role":null}""", "operator")]
    [InlineData("/app/replay/demo", """{"page_kind":"replay","title":"Demo","app_path":"/app","assets_path":"/ui","session_id":"demo","surface":"operator","share_role":null}""", "operator")]
    [InlineData("/app/inspect/demo", """{"page_kind":"inspect","title":"Demo","app_path":"/app","assets_path":"/ui","session_id":"demo","surface":"operator","share_role":null}""", "operator")]
    public async Task Each_page_says_what_it_is_and_who_opened_it(string path, string data, string surface)
    {
        await using var s = await Serve(null, cfg =>
        {
            cfg.Server.Title = "Provide Terminal Server";
            cfg.Ui.AssetsPath = "/ui";
        });
        var token = s.AdminToken;
        using var http = s.Http(token);
        var response = await http.GetAsync(path);
        Assert.Equal("text/html; charset=utf-8", response.Content.Headers.ContentType?.ToString());
        var html = await response.Content.ReadAsStringAsync();
        Assert.True(JsonElement.DeepEquals(JsonDocument.Parse(data).RootElement, Data(html)), html);
        Assert.Contains(path.Contains("replay") ? "<title>Demo Replay</title>" : "<title>", html, StringComparison.Ordinal);

        var cookies = response.Headers.GetValues("Set-Cookie").ToList();
        // Signing in with a dev token is signing in with a JWT.
        Assert.Equal(
            new[] { "uterm_principal=admin", "uterm_surface=" + surface, "uterm_token=" + token }
                .Select(cookie => cookie + "; path=/; samesite=lax; httponly"),
            cookies);
    }

    [Fact]
    public async Task Behind_tls_the_cookies_are_for_tls()
    {
        await using var s = await Serve(null);
        using var http = s.Http(s.AdminToken);
        http.DefaultRequestHeaders.Add("X-Forwarded-Proto", "https");
        var cookies = (await http.GetAsync("/app/")).Headers.GetValues("Set-Cookie").ToList();
        Assert.Equal(3, cookies.Count);
        Assert.All(cookies, cookie => Assert.Contains("; secure", cookie, StringComparison.Ordinal));
    }

    [Fact]
    public async Task A_caller_the_proxy_names_has_no_token_to_keep()
    {
        await using var s = await Serve(null);
        s.Config.Auth.Mode = "header";
        using var http = s.Http();
        http.DefaultRequestHeaders.Add("X-Uterm-Principal", "bob");
        http.DefaultRequestHeaders.Add("X-Uterm-Role", "admin");
        http.DefaultRequestHeaders.Add("Authorization", "Bearer for-the-proxy");
        var cookies = (await http.GetAsync("/app/")).Headers.GetValues("Set-Cookie").ToList();
        Assert.Equal(["uterm_principal=bob", "uterm_surface=operator"], cookies.Select(cookie => cookie.Split(';')[0]));
    }

    [Theory]
    [InlineData("admin", "/app/session/nowhere", 404, "unknown session: nowhere")]
    [InlineData("admin", "/app/operator/bad!id", 422, "invalid session_id")]
    [InlineData("mallory", "/app/session/hidden", 403, "insufficient privileges")]
    [InlineData("mallory", "/app/replay/hidden", 403, "insufficient privileges")]
    [InlineData(null, "/app/", 401, "authentication required")]
    [InlineData(null, "/app/connect", 401, "authentication required")]
    [InlineData(null, "/app/session/demo", 401, "authentication required")]
    [InlineData("admin", "/app/inspect/nowhere", 404, "unknown session: nowhere")]
    [InlineData("admin", "/app/inspect/bad!id", 422, "invalid session_id")]
    [InlineData("mallory", "/app/inspect/hidden", 403, "insufficient privileges")]
    [InlineData(null, "/app/inspect/demo", 401, "authentication required")]
    public async Task A_page_is_refused_like_the_session_it_shows(string? subject, string path, int status, string detail)
    {
        await using var s = await Serve(null, cfg => cfg.Sessions.Add(new SessionDefinition
        {
            SessionId = "hidden", DisplayName = "Hidden", Visibility = "private", Owner = "admin",
        }));
        using var http = s.Http(subject is null ? null : s.Token(subject, subject == "admin" ? "admin" : "viewer"));
        var response = await http.GetAsync(path);
        var body = await C100Server.ReadJsonAsync(response);
        Assert.Equal((status, detail), ((int)response.StatusCode, body.GetProperty("detail").GetString()));
        Assert.False(response.Headers.Contains("Set-Cookie"));
    }

    [Fact]
    public async Task The_inspect_page_loads_what_was_built()
    {
        await using var s = await Serve(Build(("vite-manifest.json", React)));
        using var http = s.Http(s.AdminToken);
        var html = await http.GetStringAsync("/app/inspect/demo");
        Assert.Contains("/assets/main-A.js'></script>", html, StringComparison.Ordinal);
        Assert.Equal("inspect", Data(html).GetProperty("page_kind").GetString());
    }

    [Fact]
    public async Task Files_are_served_directories_are_not_listed_and_the_rest_is_not_found()
    {
        await using var s = await Serve(Build(("assets/main-A.js", "app"), ("index.html", "<p>no page of ours</p>")));
        using var http = s.Http(s.AdminToken);
        var assets = s.Config.Ui.AssetsPath;
        Assert.Equal("app", await http.GetStringAsync(assets + "/assets/main-A.js"));
        Assert.Equal(HttpStatusCode.NotFound, (await http.GetAsync(assets + "/assets/")).StatusCode);
        Assert.Equal(HttpStatusCode.NotFound, (await http.GetAsync("/app/elsewhere")).StatusCode);
    }
}
