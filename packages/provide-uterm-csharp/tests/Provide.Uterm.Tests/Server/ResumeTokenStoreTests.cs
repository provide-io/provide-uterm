//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.ControlPlane;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.Tunnel;

namespace Provide.Uterm.Tests.Server;

public sealed class ResumeTokenStoreTests
{
    [Fact]
    public async Task Consume_IsSingleUse()
    {
        var store = Store(out _);
        var token = await store.MintAsync("worker", "admin", null);

        var session = await store.ConsumeAsync(token);

        Assert.NotNull(session);
        Assert.Equal("worker", session.WorkerId);
        Assert.Equal("admin", session.Role);
        Assert.Null(await store.ConsumeAsync(token));
    }

    [Fact]
    public async Task TokensExpireAfterFiveMinutesAndConsumeSweepsAllExpiredEntries()
    {
        var store = Store(out var clock);
        var first = await store.MintAsync("w1", "viewer", null);
        var second = await store.MintAsync("w2", "viewer", null);
        clock.SetMonotonic(300);

        Assert.Null(await store.ConsumeAsync(first));
        Assert.Equal(0, store.Count);
        Assert.Null(await store.ConsumeAsync(second));
    }

    [Fact]
    public async Task MintSweepsExpiredEntries()
    {
        var store = Store(out var clock);
        await store.MintAsync("old", "viewer", null);
        clock.SetMonotonic(301);

        var fresh = await store.MintAsync("new", "viewer", null);

        Assert.Equal(1, store.Count);
        Assert.Equal("new", (await store.ConsumeAsync(fresh))!.WorkerId);
    }

    [Fact]
    public async Task HardCapEvictsOldestExpiry()
    {
        var tokens = new Queue<string>(["first", "second", "third"]);
        var clock = new ManualClock();
        var store = new ResumeTokenStore(clock, capacity: 2, tokenGenerator: () => tokens.Dequeue());
        var first = await store.MintAsync("w1", "viewer", null);
        clock.SetMonotonic(1);
        var second = await store.MintAsync("w2", "viewer", null);
        clock.SetMonotonic(2);
        var third = await store.MintAsync("w3", "viewer", null);

        Assert.Equal(2, store.Count);
        Assert.Null(await store.ConsumeAsync(first));
        Assert.Equal("w2", (await store.ConsumeAsync(second))!.WorkerId);
        Assert.Equal("w3", (await store.ConsumeAsync(third))!.WorkerId);
    }

    [Fact]
    public async Task OwnershipStateIsRecordedBeforeConsume()
    {
        var store = Store(out _);
        var token = await store.MintAsync("w", "admin", null);

        await store.MarkDisconnectedAsync(token, ownershipVersion: 7);
        var session = (await store.ConsumeAsync(token))!;

        Assert.True(session.WasHijackOwner);
        Assert.Equal(7, session.OwnershipVersion);
    }

    [Fact]
    public async Task ExpiryIndexTracksConsumeAndRevokeWithoutStaleEntries()
    {
        var store = Store(out _);
        var consumed = await store.MintAsync("w1", "viewer", null);
        var revoked = await store.MintAsync("w2", "viewer", null);
        Assert.Equal(2, store.ExpiryIndexCount);

        Assert.NotNull(await store.ConsumeAsync(consumed));
        Assert.Equal(1, store.ExpiryIndexCount);
        await store.RevokeAsync(revoked);
        Assert.Equal(0, store.ExpiryIndexCount);
    }

    /// <summary>A token that is kept is good in the next process, with what was written down of it, and once.</summary>
    [Fact]
    public async Task A_token_that_is_kept_outlives_the_store()
    {
        await WithEngineAsync(async engine =>
        {
            ResumeTokenStore Next() => new(new ManualClock(), kept: engine);
            var first = Next();
            var held = await first.MintAsync("w", "admin", "ann");
            var revoked = await first.MintAsync("w", "viewer", "ann");
            var left = await first.MintAsync("w", "viewer", null);
            await first.MarkDisconnectedAsync(held, 7);
            await first.MarkDisconnectedAsync(left);
            await first.MarkDisconnectedAsync("unknown", 7);
            await first.RevokeAsync(revoked);
            Assert.True((await first.FindAsync(held))!.Detached.Task.IsCompleted);

            var second = Next();
            var session = (await second.FindAsync(held))!;
            Assert.Same(session, await second.FindAsync(held));
            Assert.Equal(("w", "admin", "ann", true, null), (session.WorkerId, session.Role, session.Holder, session.WasHijackOwner, session.OwnershipVersion));
            Assert.InRange((DateTimeOffset.UtcNow - session.IssuedAt).TotalSeconds, 0, 60);
            Assert.InRange(session.ExpiresAt, 200, ResumeTokenStore.LifetimeSeconds);
            Assert.True(session.Detached.Task.IsCompleted);
            Assert.Null(await second.FindAsync(revoked));
            Assert.Null(await second.FindAsync("unknown"));
            var other = (await second.FindAsync(left))!;
            Assert.Equal((null, false), (other.Holder, other.WasHijackOwner));

            // Used up in a third one, which has not seen it before; that holds for the second as well.
            var third = Next();
            Assert.Equal("w", (await third.ConsumeAsync(held))!.WorkerId);
            Assert.Equal(0, third.Count);
            Assert.Null(await second.ConsumeAsync(held));
            Assert.Null(await Next().FindAsync(held));
        });
    }

    [Fact]
    public async Task A_token_that_is_kept_expires()
    {
        await WithEngineAsync(async engine =>
        {
            var now = DateTimeOffset.UtcNow.ToUnixTimeSeconds();
            await engine.Tokens().CreateResumeTokenAsync(
                new ResumeTokenRecord { TokenValue = "old", SessionId = "w", Role = "viewer", CreatedAt = now - 301, ExpiresAt = now - 1 });
            var store = new ResumeTokenStore(new ManualClock(), kept: engine);

            Assert.Null(await store.FindAsync("old"));
            Assert.Null(await store.ConsumeAsync("old"));
        });
    }

    /// <summary>The engine has one connection, and a server uses it for several things at once.</summary>
    [Fact]
    public async Task Whoever_uses_the_control_plane_at_the_same_time_does_not_disturb_the_others()
    {
        await WithEngineAsync(async engine =>
        {
            var store = new ResumeTokenStore(new RealClock(), kept: engine);
            var targets = new ControlPlaneGraphicalTargetRegistry(engine);
            await Task.WhenAll(Enumerable.Range(0, 8).Select(worker => Task.Run(async () =>
            {
                for (var i = 0; i < 25; i++)
                {
                    var token = await store.MintAsync($"w{worker}", "admin", "ann");
                    await store.MarkDisconnectedAsync(token, i);
                    Assert.Null(await targets.GetAsync(GraphicalTargetScope.System(), "none"));
                    Assert.NotNull(await store.ConsumeAsync(token));
                }
            })));
        });
    }

    [Theory]
    [InlineData("ann\u00eb", "acme", "https://a.example", """["https://a.example", "acme", "ann\u00eb"]""")]
    [InlineData("a,b", null, null, """[null, null, "a,b"]""")]
    public void A_person_is_written_as_the_reference_writes_them(string subject, string? tenant, string? issuer, string written)
    {
        var principal = new Principal { SubjectId = subject, TenantId = tenant };
        if (issuer is not null) principal.Claims["iss"] = issuer;
        Assert.Equal(written, ResumeTokenStore.HolderOf(principal, "a link that they hold as well"));
    }

    [Fact]
    public void A_link_is_written_by_its_hash() => Assert.Equal(
        $"""["link", "{TunnelTokens.HashToken("one")}"]""",
        ResumeTokenStore.HolderOf(Principal.Anonymous().With(new Principal { SubjectId = "share:s1:operator" }), "one"));

    private static async Task WithEngineAsync(Func<SqliteEngine, Task> work)
    {
        var path = Path.Combine(Path.GetTempPath(), $"resume-{Guid.NewGuid():N}.db");
        await using (var engine = new SqliteEngine(path))
        {
            await engine.OpenAsync();
            await engine.MigrateAsync();
            await work(engine);
        }

        SqliteTestDb.Delete(path);
    }

    private static ResumeTokenStore Store(out ManualClock clock)
    {
        clock = new ManualClock();
        var next = 0;
        return new ResumeTokenStore(clock, tokenGenerator: () => "token-" + ++next);
    }
}
