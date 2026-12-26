//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Tests.Coverage100;
using Xunit;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

/// <summary>What the server says of itself: what a restart takes, and what it does not.</summary>
public sealed class DurabilityTests
{
    // Recorded from the reference; {0} is the backend, {1} what it keeps.
    private const string Answer =
        """{"control_plane_backend":"{0}","durable_state":[{1}],"process_local_state":["tunnel_tokens","webhook_registrations","fanout_groups","approvals","leases","live_session_arbitration","session_registry_runtime_state"],"ha_safe":false,"notes":["SQLite mode persists only the resume-token store wired into the factory.","Session records, approvals, and hijack leases are in-memory and are lost on restart.","Tunnel tokens, webhook registrations, and fan-out groups remain process-local.","Run one active FastAPI control-plane instance, or use the durable backend for HA deployments."]}""";

    [Theory]
    [InlineData("memory", "")]
    [InlineData("sqlite", "\"resume_tokens\"")]
    public async Task Whoever_is_signed_in_learns_what_outlives_a_restart(string backend, string kept)
    {
        await using var server = await C100Server.StartAsync(new() { Configure = config => config.ControlPlane.Backend = backend });
        using var viewer = server.Http(server.Token("vera", "viewer"));
        var (status, said) = await SendAsync(viewer, "GET", "/api/durability/capabilities", null);
        Assert.Equal((200, Answer.Replace("{0}", backend, StringComparison.Ordinal).Replace("{1}", kept, StringComparison.Ordinal)), (status, said.GetRawText()));
    }
}
