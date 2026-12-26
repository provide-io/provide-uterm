//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Text.Json;
using System.Text.Json.Nodes;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Server;

/// <summary>The session a page shows, and to whom.</summary>
internal readonly record struct PageSession(string Id, string Surface, string? ShareRole);

/// <summary>
/// The HTML pages, and the names a frontend build gave the files they load.
/// Port of <c>ui.py</c>.
/// </summary>
internal sealed class UiPages
{
    /// <summary>Where the bare terminal's page finds the frontend's files.</summary>
    internal const string TerminalAssets = "/static";

    private readonly JsonObject? _vanilla;

    /// <summary>What the React app loads; null when it was not built.</summary>
    private readonly JsonObject? _react;

    /// <summary>Reads the manifests of the build in <paramref name="frontendDir"/>, once. Without one the pages have none.</summary>
    internal UiPages(string? frontendDir)
    {
        if (frontendDir is null)
        {
            return;
        }

        // The ones without a leading dot survive packaging.
        _vanilla = Manifest(frontendDir, ".vite/vanilla-manifest.json", "vanilla-manifest.json");
        var react = Manifest(frontendDir, "vite-manifest.json", ".vite/manifest.json");
        _react = react?["src/main.tsx"] as JsonObject;
    }

    /// <summary>
    /// The first of <paramref name="names"/> that is there. One that cannot be
    /// read is as good as none, as in the reference.
    /// </summary>
    private static JsonObject? Manifest(string frontendDir, params string[] names)
    {
        var path = names.Select(name => Path.Combine(frontendDir, name)).FirstOrDefault(File.Exists);
        if (path is null)
        {
            return null;
        }

        try
        {
            return JsonNode.Parse(File.ReadAllText(path)) as JsonObject;
        }
        catch (JsonException)
        {
            return null;
        }
    }

    /// <summary>The script an entry of a manifest stands for, or null.</summary>
    private static string? ScriptOf(JsonObject? manifest, string entry) =>
        ((manifest?[entry] as JsonObject)?["file"] as JsonValue)?.ToString();

    private static string StyleTags(JsonObject? entry, string assets) =>
        string.Concat((entry?["css"] as JsonArray ?? []).Select(
            style => $"<link rel='stylesheet' href='{Escape(assets)}/{Escape(style?.ToString())}'>"));

    private static string ScriptTag(string assets, string name) =>
        $"<script type='module' src='{Escape(assets)}/{Escape(name)}'></script>";

    private static string Escape(string? text) => WebUtility.HtmlEncode(text ?? "");

    /// <summary>The tags for what a page loads from elsewhere: xterm.js, its add-on and the font.</summary>
    private static string CdnTags(UiConfig ui)
    {
        var tags = "";
        if (!string.IsNullOrEmpty(ui.XtermCdn))
        {
            tags += $"<link rel='stylesheet' href='{Escape(ui.XtermCdn)}/css/xterm.css'>";
        }

        if (!string.IsNullOrEmpty(ui.FontsCdn))
        {
            tags += $"<link href='{Escape(ui.FontsCdn)}' rel='stylesheet'>";
        }

        return tags + Script(ui.XtermCdn, "xterm.js", ui.XtermCdnIntegrity)
            + Script(ui.FitAddonCdn, "addon-fit.js", ui.FitAddonCdnIntegrity);

        // With a hash the browser refuses a script that was tampered with: the
        // page's cookies and share tokens depend on it.
        static string Script(string cdn, string file, string integrity) =>
            string.IsNullOrEmpty(cdn)
                ? ""
                : $"<script src='{Escape(cdn)}/lib/{file}'"
                    + (string.IsNullOrEmpty(integrity) ? "" : $" integrity='{Escape(integrity)}' crossorigin='anonymous'")
                    + "></script>";
    }

    /// <summary>
    /// A page of the server. What it shows is up to the frontend, which reads
    /// <paramref name="kind"/> and the rest from the page's data. Port of the
    /// <c>*_page_html</c> functions and <c>_shell</c>.
    /// </summary>
    internal string Page(UiConfig ui, string kind, string title, PageSession? session = null, bool leadsToSshKeys = false)
    {
        var assets = UiPaths.MountPrefix(ui.AssetsPath, "/ui");
        var data = new Dictionary<string, object?>
        {
            ["page_kind"] = kind,
            ["title"] = title,
            ["app_path"] = UiPaths.MountPrefix(ui.AppPath, "/app"),
            ["assets_path"] = assets,
        };
        if (session is { } shown)
        {
            data["session_id"] = shown.Id;
            data["surface"] = shown.Surface;
            data["share_role"] = shown.ShareRole;
        }

        if (leadsToSshKeys) data["ssh_keys"] = true;

        var app = "<div id='app-root'></div>";
        var scripts = StyleTags(_react, assets);
        if (_react?["file"]?.ToString() is { Length: > 0 } script) scripts += ScriptTag(assets, script);

        // The React app registers the terminal elements itself: loading the plain entry as
        // well would define them twice and throw.
        if (scripts.Length == 0 && (kind is "session" or "operator"))
        {
            app = "<uterm-session id='app-root'></uterm-session>";
            scripts = ScriptTag(assets, ScriptOf(_vanilla, "src/hijack.ts") ?? "hijack.js");
        }

        return "<!DOCTYPE html><html><head><meta charset='UTF-8'>"
            + "<meta name='viewport' content='width=device-width, initial-scale=1.0'>"
            + $"<title>{Escape(kind == "replay" ? title + " Replay" : title)}</title>"
            // What runs in the page for keys can open the server to somebody else for good, so it
            // loads nothing from another host. It shows no terminal and needs none of it.
            + (kind == "ssh-keys" ? "" : CdnTags(ui)) + scripts
            + $"<body>{app}"
            + "<noscript><div class='page'><div class='card'>This application requires JavaScript.</div></div></noscript>"
            // The serializer writes < as \u003C, so the text cannot end the element it is in.
            + $"<script type='application/json' id='app-bootstrap'>{JsonSerializer.Serialize(data)}</script>"
            + "</body></html>";
    }

    /// <summary>
    /// The page of a bare terminal on the socket at <paramref name="wsPath"/>, for
    /// a host that has a socket and no server around it. Null when the build has
    /// no terminal. Port of <c>terminal_page_html</c>.
    /// </summary>
    internal string? TerminalPage(string title, string wsPath)
    {
        if (ScriptOf(_vanilla, "src/terminal.ts") is not { } script)
        {
            return null;
        }

        // The serializer writes < as \u003C, so the text cannot end the element it is in.
        var config = JsonSerializer.Serialize(new { wsUrl = wsPath, title });
        return "<!DOCTYPE html><html lang='en'><head><meta charset='UTF-8'>"
            + "<meta name='viewport' content='width=device-width, initial-scale=1.0, maximum-scale=1.0'>"
            + $"<title>{Escape(title)}</title>"
            // The page of the build that has the same styles.
            + StyleTags(_vanilla!["terminal.html"] as JsonObject, TerminalAssets) + CdnTags(new UiConfig())
            + ScriptTag(TerminalAssets, script)
            + "</head><body><div id='app'></div><script type='module'>"
            + "await customElements.whenDefined('uterm-terminal');"
            + "const terminal = document.createElement('uterm-terminal');"
            + $"terminal.config = {config};"
            + "document.getElementById('app').appendChild(terminal);"
            + "window.demoTerminal = terminal;"
            + "terminal.connect();"
            + "</script></body></html>";
    }
}
