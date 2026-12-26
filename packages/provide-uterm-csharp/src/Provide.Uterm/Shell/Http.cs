//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Text;
using System.Text.RegularExpressions;
using Microsoft.AspNetCore.WebUtilities;

namespace Provide.Uterm.Shell;

/// <summary>A request that is not made, or whose answer is of no use; its text is what the user is told.</summary>
internal sealed class ShellRequestException(string message) : Exception(message);

/// <summary>What came back: at most as much of the body as was asked for.</summary>
/// <param name="Status">The status of the answer.</param>
/// <param name="Body">What was read of its body.</param>
/// <param name="More">Whether the body goes on after that.</param>
/// <param name="Location">Where the answer sends the asker, if anywhere.</param>
internal sealed record ShellAnswer(int Status, byte[] Body, bool More, string? Location);

/// <summary>
/// What the shell's commands ask of the web: every request of <c>fetch</c>, <c>render</c>
/// and <c>cast</c> is made here. Python's <c>shell/_http.py</c>.
/// </summary>
/// <remarks>
/// <see cref="Allowed"/> sees every address before it is asked, that of a redirect too, and
/// is the one place for a rule on where the shell may go. The whole of a request has one time
/// limit, however slowly the answer comes.
/// </remarks>
internal static partial class ShellHttp
{
    public const int MaxDownloadBytes = 32 << 20;
    public const int MaxRedirects = 10;
    private const string UserAgent = "provide-uterm/1.0";
    private const string BodyType = "application/x-www-form-urlencoded";

    public static readonly TimeSpan FetchTimeout = TimeSpan.FromSeconds(10);
    public static readonly TimeSpan MediaTimeout = TimeSpan.FromSeconds(30);

    /// <summary>
    /// The client of every shell. It follows no redirect by itself, keeps nothing of one
    /// session for another, and leaves the time limit to <see cref="RequestAsync"/>.
    /// </summary>
    public static readonly HttpClient Client = new(new SocketsHttpHandler
    {
        AllowAutoRedirect = false,
        UseCookies = false,
        PooledConnectionLifetime = TimeSpan.Zero,
    })
    {
        Timeout = Timeout.InfiniteTimeSpan,
    };

    /// <summary>Ask <paramref name="url"/>, and whatever it redirects to, for at most <paramref name="maxBytes"/>.</summary>
    public static async Task<ShellAnswer> RequestAsync(
        HttpClient client, string method, string url, string? body, int maxBytes, TimeSpan timeout, CancellationToken ct)
    {
        if (!Method().IsMatch(method)) throw new ShellRequestException($"invalid method: {method}");
        using var limit = CancellationTokenSource.CreateLinkedTokenSource(ct);
        limit.CancelAfter(timeout);
        try
        {
            var asked = Allowed(url);
            for (var i = 0; i <= MaxRedirects; i++)
            {
                var answer = await SendAsync(client, method, asked, body, maxBytes, limit.Token).ConfigureAwait(false);
                if (answer.Status is not (301 or 302 or 303 or 307 or 308) || string.IsNullOrEmpty(answer.Location))
                {
                    return answer;
                }

                asked = Allowed(answer.Location, asked);
                if (answer.Status is 307 or 308) continue;
                method = method == "HEAD" ? method : "GET";
                body = null;
            }
        }
        catch (OperationCanceledException) when (!ct.IsCancellationRequested)
        {
            throw new ShellRequestException("timed out");
        }

        throw new ShellRequestException("too many redirects");
    }

    /// <summary>The whole of a picture or a recording.</summary>
    public static async Task<byte[]> DownloadAsync(HttpClient client, string url, CancellationToken ct)
    {
        var answer = await RequestAsync(client, "GET", url, null, MaxDownloadBytes, MediaTimeout, ct).ConfigureAwait(false);
        if (answer.Status is < 200 or >= 300)
        {
            var phrase = ReasonPhrases.GetReasonPhrase(answer.Status);
            throw new ShellRequestException($"HTTP Error {answer.Status}{(phrase.Length > 0 ? $": {phrase}" : "")}");
        }

        return answer.More
            ? throw new ShellRequestException($"longer than {MaxDownloadBytes >> 20} MiB")
            : answer.Body;
    }

    /// <summary>The address <paramref name="url"/> is, seen from <paramref name="from"/>, if the shell may ask it.</summary>
    private static Uri Allowed(string url, Uri? from = null)
    {
        var read = from is null ? Uri.TryCreate(url, UriKind.Absolute, out var found) : Uri.TryCreate(from, url, out found);
        if (read && (found!.Scheme == Uri.UriSchemeHttp || found.Scheme == Uri.UriSchemeHttps)) return found;
        throw new ShellRequestException(!read && WebAddress().IsMatch(url)
            ? "invalid URL"
            : "unsupported URL scheme (use http:// or https://)");
    }

    private static async Task<ShellAnswer> SendAsync(
        HttpClient client, string method, Uri url, string? body, int maxBytes, CancellationToken ct)
    {
        using var request = new HttpRequestMessage(new HttpMethod(method), url);
        request.Headers.UserAgent.ParseAdd(UserAgent);
        if (body is not null)
        {
            request.Content = new ByteArrayContent(Encoding.UTF8.GetBytes(body));
            request.Content.Headers.ContentType = new(BodyType);
        }

        using var response = await client.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, ct).ConfigureAwait(false);
        await using var stream = await response.Content.ReadAsStreamAsync(ct).ConfigureAwait(false);
        using var held = new MemoryStream();
        var part = new byte[64 << 10];
        // One more than is asked for, to know whether there is more.
        while (held.Length <= maxBytes)
        {
            var wanted = (int)Math.Min(part.Length, maxBytes + 1 - held.Length);
            var read = await stream.ReadAsync(part.AsMemory(0, wanted), ct).ConfigureAwait(false);
            if (read == 0) break;
            held.Write(part, 0, read);
        }

        // As it was sent: .NET would write an address of its own.
        var location = response.Headers.NonValidated.TryGetValues("Location", out var values) ? Quoted(values.First()) : null;
        var more = held.Length > maxBytes;
        if (more) held.SetLength(maxBytes);
        return new((int)response.StatusCode, held.ToArray(), more, location);
    }

    /// <summary>A header's text with every byte escaped that no address has as it is.</summary>
    private static string Quoted(string location) => string.Concat(location.Select(one =>
        one is > ' ' and <= '~' ? one.ToString() : "%" + ((int)one).ToString("X2", CultureInfo.InvariantCulture)));

    [GeneratedRegex(@"^[A-Z0-9!#$%&'*+.^_`|~-]+\z", RegexOptions.CultureInvariant)]
    private static partial Regex Method();

    [GeneratedRegex("^https?:", RegexOptions.IgnoreCase | RegexOptions.CultureInvariant)]
    private static partial Regex WebAddress();
}
