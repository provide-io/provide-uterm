//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Diagnostics;
using System.Net.Http.Headers;
using System.Text.Json;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;

namespace Provide.Uterm.Cli;

/// <summary>
/// <c>uterm open</c> — open the local <c>/app/</c> dashboard with a one-time login ticket.
/// Parity with Python <c>provide.uterm.cli.open_browser</c>.
/// </summary>
public static class OpenCommand
{
    public const string DefaultOpenUrl = "http://127.0.0.1:8780";

    /// <summary>Test seam for launching the system browser.</summary>
    internal static Func<ProcessStartInfo, Process?> StartBrowser { get; set; } = Process.Start;

    /// <summary>POST <c>/auth/ticket</c> on a loopback server and return the full one-time URL.</summary>
    public static async Task<string> RequestLoginTicketAsync(
        string baseUrl,
        string token,
        HttpMessageHandler? handler = null,
        CancellationToken ct = default)
    {
        if (!Uri.TryCreate(baseUrl, UriKind.Absolute, out var parsed) ||
            (parsed.Scheme != Uri.UriSchemeHttp && parsed.Scheme != Uri.UriSchemeHttps) ||
            baseUrl.IndexOfAny(['@', '?', '#', '\\']) >= 0 || baseUrl.Any(char.IsControl) ||
            !LoginTickets.IsLoopbackPeer(parsed.Host))
        {
            throw new ArgumentException(
                "uterm open only supports loopback server URLs",
                nameof(baseUrl));
        }

        var root = baseUrl.TrimEnd('/');
        using var client = handler is null
            ? new HttpClient(new HttpClientHandler { AllowAutoRedirect = false, UseProxy = false }) { Timeout = TimeSpan.FromSeconds(5) }
            : new HttpClient(handler, disposeHandler: false) { Timeout = TimeSpan.FromSeconds(5) };

        client.MaxResponseContentBufferSize = 4096;
        using var req = new HttpRequestMessage(HttpMethod.Post, $"{root}/auth/ticket");
        req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
        req.Headers.TryAddWithoutValidation("User-Agent", "uterm-open/1.0");
        req.Content = new ByteArrayContent(Array.Empty<byte>());

        using var resp = await client.SendAsync(req, ct).ConfigureAwait(false);
        if (!resp.IsSuccessStatusCode)
        {
            throw new HttpRequestException(
                $"ticket request failed (HTTP {(int)resp.StatusCode})",
                null,
                resp.StatusCode);
        }

        using var doc = JsonDocument.Parse(await resp.Content.ReadAsByteArrayAsync(ct).ConfigureAwait(false));
        var relUrl = doc.RootElement.ValueKind == JsonValueKind.Object && doc.RootElement.TryGetProperty("url", out var urlEl) && urlEl.ValueKind == JsonValueKind.String
            ? urlEl.GetString() ?? ""
            : "";
        if (!relUrl.StartsWith('/') || relUrl.StartsWith("//", StringComparison.Ordinal) ||
            relUrl.Contains('\\') || relUrl.Any(char.IsControl))
        {
            throw new InvalidOperationException("server response missing ticket url");
        }

        return $"{root}{relUrl}";
    }

    internal static readonly Command Spec = new(
        "open", "Open the local dashboard", "Open the dashboard with a one-time login ticket.",
        [new("--url", "server URL", "URL", Default: DefaultOpenUrl),
         new("--token", "bearer token", "TOKEN"),
         new("--no-browser", "print the URL without launching a browser", Kind: ArgumentKind.Switch)],
        ExecuteAsync);

    private static async Task<int> ExecuteAsync(Given given, TextWriter o, TextWriter e)
    {
        var url = given.Needed("--url");
        var token = given.Said("--token")?.Trim() ?? DevIdp.ReadDevToken() ?? "";
        if (token.Length == 0)
        {
            e.WriteLine("error: no dev token found; start `uterm server` or pass --token");
            return 1;
        }

        var noBrowser = given.Has("--no-browser");
        string loginUrl;
        try
        {
            loginUrl = await RequestLoginTicketAsync(url, token).ConfigureAwait(false);
        }
        catch (ArgumentException ex)
        {
            e.WriteLine($"error: {ex.Message}");
            return 1;
        }
        catch (InvalidOperationException ex)
        {
            e.WriteLine($"error: {ex.Message}");
            return 1;
        }
        catch (HttpRequestException ex) when (ex.StatusCode is not null)
        {
            e.WriteLine($"error: {ex.Message}");
            return 1;
        }
        catch (Exception ex) when (ex is HttpRequestException or TaskCanceledException or FormatException or JsonException)
        {
            e.WriteLine("error: cannot obtain a ticket from the local server");
            return 1;
        }

        o.WriteLine(loginUrl);
        if (!noBrowser)
        {
            OpenBrowser(loginUrl, StartBrowser);
        }

        return 0;
    }

    internal static void OpenBrowser(string url, Func<ProcessStartInfo, Process?> start)
    {
        try
        {
            using var process = start(new ProcessStartInfo
            {
                FileName = url,
                UseShellExecute = true,
            });
        }
        catch
        {
            // best-effort browser launch
        }
    }
}
