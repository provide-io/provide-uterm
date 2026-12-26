//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests;

/// <summary>Who may watch a worker that connected without a registered session.</summary>
public sealed class ServerIntegrationAdhocWorkerTests
{
    [Fact]
    public async Task Only_a_global_admin_reaches_a_worker_without_a_session()
    {
        foreach (var row in Rows("security_identity_golden.json", "adhoc_worker", 10))
        {
            await using var s = await C100Server.StartAsync(new C100Server.Options
            {
                Configure = cfg => cfg.Auth.AllowAdhocBrowserObservers = row.GetProperty("observers").GetBoolean(),
            });
            var role = Text(row, "role")!;
            var scope = Text(row, "admin_session_scope");
            var expected = Text(row, "browser_role");
            using var ws = await s.BrowserAsync(s.TokenWith("alice", null, [role], null, scope), "w1");
            if (await C100Server.NextMessageAsync(ws) is { } hello)
            {
                Assert.Contains("\"type\":\"hello\"", hello);
                Assert.Contains($"\"role\":\"{expected}\"", hello);
            }
            else
            {
                Assert.Null(expected);
                Assert.Equal(
                    (WebSocketCloseStatus.PolicyViolation, "insufficient privileges"),
                    (ws.CloseStatus, ws.CloseStatusDescription));
                Assert.Null(s.Hub.Registry.Get("w1"));
            }

            Assert.Equal(
                (row.GetRawText(), expected),
                (row.GetRawText(), s.Server.ResolvePrincipalRole(
                    new Principal { SubjectId = "alice", Roles = StringSet.Of(role), AdminSessionScope = scope }, "w1").Role));
        }
    }
}
