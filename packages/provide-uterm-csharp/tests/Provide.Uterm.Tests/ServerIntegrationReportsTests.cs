//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections.Concurrent;
using System.Text.Json;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests;

/// <summary>
/// What a server tells its telemetry of a caller it refused, against
/// testdata/reports_golden.json, a copy of the TypeScript corpus that
/// gen_reports_golden.py records from Python.
/// </summary>
public sealed class ServerIntegrationReportsTests
{
    [Fact]
    public async Task A_refusal_is_told_with_its_reason()
    {
        var golden = Golden("reports_golden.json", "denied_telemetry");
        var caller = golden.GetProperty("principal");
        var told = new ConcurrentQueue<object>();
        await using var s = await C100Server.StartAsync(new C100Server.Options
        {
            Configure = cfg => cfg.Sessions = [new SessionDefinition { SessionId = "private", Owner = "carol", Visibility = "private", TenantId = Text(caller, "tenant_id") }],
            Hub = hub => hub.OnTelemetryEvent = (type, worker, principal, role, metadata) =>
                told.Enqueue(new { event_type = type, worker_id = worker, principal, role, metadata }),
        });
        static string[] Texts(JsonElement list) => [.. list.EnumerateArray().Select(text => text.GetString()!)];
        using var http = s.Http(s.TokenWith(
            Text(caller, "subject_id")!, Text(caller, "tenant_id"), Texts(caller.GetProperty("roles")), string.Join(' ', Texts(caller.GetProperty("scopes")))));

        var cases = golden.GetProperty("cases").EnumerateArray().ToList();
        Assert.Equal(5, cases.Count);
        foreach (var row in cases)
        {
            told.Clear();
            var path = Text(row, "path")!;
            var (status, _) = await SendAsync(http, path.EndsWith("/snapshot", StringComparison.Ordinal) ? "GET" : "POST", path, null);
            Assert.Equal((path, row.GetProperty("status").GetInt32()), (path, status));
            var said = JsonSerializer.SerializeToElement(Assert.Single(told));
            Assert.True(JsonElement.DeepEquals(row.GetProperty("event"), said), $"{path}: {said}");
        }

        // The routes of a session say the same as those of its worker.
        foreach (var (method, path, reason) in new[]
                 {
                     ("GET", "/api/sessions/private/snapshot", "read_denied"), ("POST", "/api/sessions/private/clear", "mutate_denied"),
                 })
        {
            told.Clear();
            Assert.Equal(403, (await SendAsync(http, method, path)).Status);
            Assert.Contains($"\"reason\":\"{reason}\"", JsonSerializer.Serialize(Assert.Single(told)), StringComparison.Ordinal);
        }
    }
}
