//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Net.Http.Headers;
using System.Net.Http.Json;
using System.Text;
using System.Text.Json;
using Provide.Uterm.Defaults;
using Provide.Uterm.SshLogin;

namespace Provide.Uterm.TunnelClient;

/// <summary>A tunnel that a server has made: where it is, and who may see it.</summary>
/// <param name="Endpoint">The address of its WebSocket; empty if the server has not named one.</param>
internal sealed record TunnelAnswer(string Id, string ShareUrl, string ControlUrl, string Endpoint, string WorkerToken, double? ExpiresAt)
{
    /// <summary>The last second of the year 9999.</summary>
    private const double LastSecond = 253_402_300_799;

    /// <summary>What <paramref name="server"/> has said of a new tunnel. What is of another type is not there.</summary>
    internal static TunnelAnswer Of(string server, JsonElement answer)
    {
        JsonElement? Field(string name) => answer.ValueKind == JsonValueKind.Object && answer.TryGetProperty(name, out var value) ? value : null;
        string Text(string name) => Field(name) is { ValueKind: JsonValueKind.String } value ? value.GetString()! : "";
        var endpoint = Text("ws_endpoint");
        // A path is on the server that was named, and as safe as the way to it.
        if (endpoint.StartsWith('/'))
        {
            endpoint = server.TrimEnd('/').Replace("http://", "ws://", StringComparison.Ordinal).Replace("https://", "wss://", StringComparison.Ordinal) + endpoint;
        }

        var expires = Field("expires_at") is { ValueKind: JsonValueKind.Number } ends ? ends.GetDouble() : (double?)null;
        return new(Text("tunnel_id"), Text("share_url"), Text("control_url"), endpoint, Text("worker_token"), expires);
    }

    /// <summary>
    /// Until when the links let somebody in, as one line of output, if the server has said it. A
    /// zone has no short name here, so its distance from UTC stands for it.
    /// </summary>
    internal string? HowLong(TimeZoneInfo zone)
    {
        if (ExpiresAt is not (>= 0 and <= LastSecond)) return null;
        var until = TimeZoneInfo.ConvertTime(DateTimeOffset.FromUnixTimeSeconds((long)ExpiresAt), zone);
        var name = until.Offset == TimeSpan.Zero ? "UTC" : until.ToString("zzz", CultureInfo.InvariantCulture);
        return $"  Whoever opens a link may stay until {until.ToString("yyyy-MM-dd HH:mm", CultureInfo.InvariantCulture)} {name}.";
    }
}

/// <summary>How <c>uterm share</c>, <c>tunnel</c> and <c>inspect</c> ask a server for a tunnel.</summary>
internal static class TunnelRegistration
{
    private const int MaxResponseBytes = 64 * 1024;
    private static readonly string[] TextFields = ["tunnel_id", "session_id", "ws_endpoint", "share_url", "control_url", "worker_token"];

    /// <summary>Of a token file.</summary>
    private const int MostChars = 64 * 1024;

    /// <summary>The names a user may go by, in the order Python's <c>getpass.getuser</c> looks.</summary>
    private static readonly string[] UserNames = ["LOGNAME", "USER", "LNAME", "USERNAME"];

    /// <summary>The server that was named gets the token, and nobody else: a redirect is no answer.</summary>
    private static readonly HttpClient Http = new(new SocketsHttpHandler { AllowAutoRedirect = false }) { Timeout = TimeSpan.FromSeconds(30) };

    /// <summary>
    /// Make a tunnel at <paramref name="server"/>. The command that asks is known there by its
    /// <paramref name="name"/>.
    /// </summary>
    /// <exception cref="InvalidOperationException">There is none, and this says why.</exception>
    internal static async Task<TunnelAnswer> CreateAsync(
        string server, string name, string type, string displayName, string? token, int? localPort, CancellationToken ct)
    {
        var body = new Dictionary<string, object> { ["tunnel_type"] = type, ["display_name"] = displayName };
        if (localPort is { } port) body["local_port"] = port;
        if (!Uri.TryCreate($"{server.TrimEnd('/')}/api/tunnels", UriKind.Absolute, out var url) || url.Scheme is not ("http" or "https"))
            throw new InvalidOperationException("cannot reach server: --server must be an http:// or https:// URL");
        using var request = new HttpRequestMessage(HttpMethod.Post, url) { Content = JsonContent.Create(body) };
        request.Headers.UserAgent.Add(new ProductInfoHeaderValue($"uterm-{name}", "1.0"));
        if (!string.IsNullOrEmpty(token))
        {
            if (token.Any(one => one is < ' ' or > '~')) throw new InvalidOperationException("the token is none: it has characters that cannot be sent");
            request.Headers.TryAddWithoutValidation("Authorization", $"Bearer {token}");
        }

        try
        {
            using var deadline = CancellationTokenSource.CreateLinkedTokenSource(ct);
            deadline.CancelAfter(Http.Timeout);
            using var answer = await Http.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, deadline.Token).ConfigureAwait(false);
            using var stream = await answer.Content.ReadAsStreamAsync(deadline.Token).ConfigureAwait(false);
            var bytes = new byte[MaxResponseBytes + 1];
            var count = await stream.ReadAtLeastAsync(bytes, bytes.Length, false, deadline.Token).ConfigureAwait(false);
            if (!answer.IsSuccessStatusCode)
            {
                var text = count > MaxResponseBytes ? "" : Encoding.UTF8.GetString(bytes, 0, count);
                var detail = string.Concat(PlainText.WithoutControls(text).EnumerateRunes().Take(2048));
                throw new InvalidOperationException($"tunnel creation failed (HTTP {(int)answer.StatusCode}): {detail}");
            }

            if (count > MaxResponseBytes || !System.Text.Unicode.Utf8.IsValid(bytes.AsSpan(0, count)))
                throw new InvalidOperationException("invalid tunnel response");
            using var document = JsonDocument.Parse(bytes.AsMemory(0, count));
            var root = document.RootElement;
            if (root.ValueKind != JsonValueKind.Object || TextFields.Any(key =>
                root.TryGetProperty(key, out var value) && value.ValueKind is not (JsonValueKind.String or JsonValueKind.Null)))
                throw new InvalidOperationException("invalid tunnel response");
            return TunnelAnswer.Of(server, document.RootElement);
        }
        catch (Exception error) when (error is HttpRequestException or IOException)
        {
            throw new InvalidOperationException($"cannot reach server: {error.Message}", error);
        }
        catch (JsonException error)
        {
            throw new InvalidOperationException("the server's answer to a new tunnel is no JSON", error);
        }
    }

    /// <summary>
    /// The token that was given, or else what is in the file that was named, or in the usual one.
    /// An empty one is none.
    /// </summary>
    internal static string? Token(string? token, string? file)
    {
        if (!string.IsNullOrEmpty(token)) return token;
        var path = InHome(string.IsNullOrEmpty(file) ? TerminalDefaults.TokenFile() : file);
        if (!File.Exists(path)) return null;
        using var reader = new StreamReader(path);
        var held = new char[MostChars];
        return new string(held, 0, reader.ReadBlock(held)).Trim();
    }

    /// <summary>A path that starts with <c>~/</c> is in the user's home.</summary>
    internal static string InHome(string path) => path.StartsWith("~/", StringComparison.Ordinal)
        ? Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), path[2..])
        : path;

    /// <summary>What a viewer sees the terminal of this user on this machine called.</summary>
    internal static string UserAtHost(Func<string, string?> environment, string host) =>
        $"{UserNames.Select(environment).FirstOrDefault(one => !string.IsNullOrEmpty(one)) ?? "unknown"}@{(host.Length > 0 ? host : "localhost")}";
}
