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
            var token = s.TokenWith("alice", null, [role], null, scope);
            if (expected is null)
            {
                using var http = s.Http(token);
                Assert.Equal((403, """{"detail":"insufficient privileges"}""", ""), await RefusedAsync(http, "/ws/browser/w1/term"));
                Assert.Null(s.Hub.Registry.Get("w1"));
            }
            else
            {
                using var ws = await s.BrowserAsync(token, "w1");
                var hello = await C100Server.NextMessageAsync(ws);
                Assert.Contains("\"type\":\"hello\"", hello);
                Assert.Contains($"\"role\":\"{expected}\"", hello);
            }

            Assert.Equal(
                (row.GetRawText(), expected),
                (row.GetRawText(), s.Server.ResolvePrincipalRole(
                    new Principal { SubjectId = "alice", Roles = StringSet.Of(role), AdminSessionScope = scope }, "w1").Role));
        }
    }
}
