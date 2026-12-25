//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Text;
using System.Text.Json;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.Tests.Hub;

namespace Provide.Uterm.Tests;

/// <summary>
/// What the HTTP routes accept, refuse and show, over a socket, against copies of
/// the TypeScript corpora that gen_security_*_golden.py, gen_approvals_golden.py
/// and gen_fanout_routes_golden.py record from Python.
/// </summary>
public sealed class ServerIntegrationSecurityGoldenTests
{
    private static JsonElement Golden(string file, string section) =>
        JsonDocument.Parse(File.ReadAllText(TestData.PathTo(file))).RootElement.GetProperty(section);

    private static List<JsonElement> Rows(string file, string section, int count)
    {
        var rows = Golden(file, section).EnumerateArray().ToList();
        Assert.Equal(count, rows.Count);
        return rows;
    }

    private static string? Text(JsonElement row, string key) => row.GetProperty(key).GetString();

    /// <summary>As the recorder sends it: the body's exact bytes, and no length declared.</summary>
    private static HttpRequestMessage Request(string method, string path, string? body) => new(new HttpMethod(method), path)
    {
        Content = body is null ? null : new StreamContent(new MemoryStream(Encoding.UTF8.GetBytes(body))),
        Headers = { TransferEncodingChunked = body is null ? null : true },
    };

    private static async Task<(int Status, JsonElement Body)> SendAsync(
        HttpClient http, string method, string path, string? body = null)
    {
        using var response = await http.SendAsync(Request(method, path, body), HttpCompletionOption.ResponseHeadersRead);
        // A stream that is accepted never ends by itself.
        return response.Content.Headers.ContentType?.MediaType == "text/event-stream"
            ? ((int)response.StatusCode, default)
            : ((int)response.StatusCode, await C100Server.ReadJsonAsync(response));
    }

    private static string? Detail(JsonElement body) =>
        body.ValueKind == JsonValueKind.Object && body.TryGetProperty("detail", out var detail) ? detail.GetString() : null;

    [Fact]
    public async Task Nobody_decides_their_own_command_either_way()
    {
        foreach (var row in Rows("approvals_golden.json", "decisions", 4))
        {
            await using var s = await C100Server.StartAsync();
            s.Hub.Conn.RegisterWorker("demo", new RecordingWorker());
            var browser = new RecordingBrowser();
            s.Hub.Conn.RegisterBrowser("demo", browser, "admin", principalSubjectId: Text(row, "submitter"));
            await s.Hub.Conn.ActivateBrowserBroadcastsAsync("demo", browser);
            s.Hub.Router.SetInputMode("demo", "hijack");
            Assert.True(s.Hub.Lease.TryAcquireWs("demo", browser).Ok);
            var parked = await s.Hub.ParkBrowserForApprovalAsync(
                "demo", browser, "ls", new PolicyDecision { Action = PolicyActions.Hold, TimeoutS = 60 });
            var id = parked.RequestId!;
            using var http = s.Http(s.Token(Text(row, "decider")!, "admin"));
            var (status, body) = await SendAsync(http, "POST", $"/api/approvals/{id}/{Text(row, "decision")}");
            Assert.Equal((row.GetRawText(), row.GetProperty("http_status").GetInt32()), (row.GetRawText(), status));
            Assert.True(JsonElement.DeepEquals(row.GetProperty("body"), body), body.GetRawText());
            Assert.Equal(Text(row, "status_after"), s.Hub.Approvals.Get(id)!.Status.ToString().ToLowerInvariant());
        }
    }
}
