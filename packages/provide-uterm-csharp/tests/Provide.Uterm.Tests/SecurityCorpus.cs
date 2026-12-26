//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Text;
using System.Text.Json;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests;

/// <summary>Reads the security corpora and sends the requests they record.</summary>
internal static class SecurityCorpus
{
    internal static JsonElement Golden(string file, string section) =>
        JsonDocument.Parse(File.ReadAllText(TestData.PathTo(file))).RootElement.GetProperty(section);

    internal static List<JsonElement> Rows(string file, string section, int count)
    {
        var rows = Golden(file, section).EnumerateArray().ToList();
        Assert.Equal(count, rows.Count);
        return rows;
    }

    internal static string? Text(JsonElement row, string key) => row.GetProperty(key).GetString();

    /// <summary>As the recorder sends it: the body's exact bytes, and no length declared.</summary>
    private static HttpRequestMessage Request(string method, string path, string? body) => new(new HttpMethod(method), path)
    {
        Content = body is null ? null : new StreamContent(new MemoryStream(Encoding.UTF8.GetBytes(body))) { Headers = { ContentType = new("application/json") } },
        Headers = { TransferEncodingChunked = body is null ? null : true },
    };

    internal static async Task<(int Status, JsonElement Body)> SendAsync(
        HttpClient http, string method, string path, string? body = null)
    {
        using var response = await http.SendAsync(Request(method, path, body), HttpCompletionOption.ResponseHeadersRead);
        // A stream that is accepted never ends by itself, and some answers have no body.
        return response.Content.Headers.ContentType?.MediaType == "text/event-stream" || response.StatusCode == HttpStatusCode.NoContent
            ? ((int)response.StatusCode, default)
            : ((int)response.StatusCode, await C100Server.ReadJsonAsync(response));
    }

    /// <summary>The answer to a handshake that opens no socket, and how it asks to sign in.</summary>
    internal static async Task<(int Status, string Body, string Challenge)> RefusedAsync(HttpClient http, string path)
    {
        using var request = new HttpRequestMessage(HttpMethod.Get, path)
        {
            Headers = { { "Connection", "Upgrade" }, { "Upgrade", "websocket" }, { "Sec-WebSocket-Version", "13" }, { "Sec-WebSocket-Key", "AAAAAAAAAAAAAAAAAAAAAA==" } },
        };
        using var response = await http.SendAsync(request, HttpCompletionOption.ResponseHeadersRead);
        Assert.NotEqual(HttpStatusCode.SwitchingProtocols, response.StatusCode);
        return ((int)response.StatusCode, await response.Content.ReadAsStringAsync(), response.Headers.WwwAuthenticate.ToString());
    }

    internal static string? Detail(JsonElement body) =>
        body.ValueKind == JsonValueKind.Object && body.TryGetProperty("detail", out var detail) ? detail.GetString() : null;
}
