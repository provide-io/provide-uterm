//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.Hub;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.Conformance;

public sealed class SharedRest
{
    private sealed class Worker : IWorkerWs
    {
        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default) => Task.CompletedTask;
    }

    [Fact]
    public void Bearer_headers()
    {
        foreach (var row in CorpusRows.Load("serverjwt_golden.json").Rows("bearer_headers"))
        {
            var request = new AuthRequest();
            request.Headers["Authorization"] = row.S("header") ?? "";
            Assert.Equal(row.S("token") ?? "", LocalIdentityProvider.ExtractBearerToken(request));
        }
    }

    [Theory]
    [InlineData("serverhttp_golden.json")]
    [InlineData("serverhijack_golden.json")]
    public async Task Http_probes(string corpus)
    {
        await using var server = await C100Server.StartAsync();
        Assert.True(server.Hub.Conn.RegisterWorker(C100Server.Session, new Worker()));
        using var client = server.Http();
        client.Timeout = TimeSpan.FromSeconds(8);
        var leaseIds = new Dictionary<string, string>();
        var mismatches = new List<string>();
        foreach (var probe in CorpusRows.Load(corpus).Rows("probes"))
        {
            var path = probe.S("path").Replace("provide-shell", C100Server.Session, StringComparison.Ordinal);
            foreach (var (key, value) in leaseIds)
                path = path.Replace(key, value, StringComparison.Ordinal);
            Assert.StartsWith("/", path);
            Assert.Equal(client.BaseAddress!.Authority, new Uri(client.BaseAddress, path).Authority);
            using var request = new HttpRequestMessage(new HttpMethod(probe.S("method")), path);
            var auth = probe.S("auth") switch
            {
                "none" => null, "bad" => "Bearer invalid", "basic" => "Basic invalid",
                "token" => "Bearer " + server.AdminToken, "bare" => "Bearer",
                _ => throw new InvalidDataException(),
            };
            if (auth is not null) request.Headers.TryAddWithoutValidation("Authorization", auth);
            if (probe.TryGetProperty("json", out var body)) request.Content = C100Server.Json(body);
            using var response = await client.SendAsync(request);
            var id = probe.S("id");
            if ((int)response.StatusCode != probe.N("status"))
                mismatches.Add($"{id} expected {probe.N("status")} got {(int)response.StatusCode}");
            if (response.IsSuccessStatusCode && path.EndsWith("/acquire", StringComparison.Ordinal))
            {
                var result = await C100Server.ReadJsonAsync(response);
                leaseIds["${" + id + ".body.hijack_id}"] = result.S("hijack_id");
            }
        }
        Assert.True(mismatches.Count == 0, string.Join(", ", mismatches));
    }
}
