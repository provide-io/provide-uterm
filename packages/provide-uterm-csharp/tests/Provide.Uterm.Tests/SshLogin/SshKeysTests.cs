//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.ControlPlane;
using Provide.Uterm.Hub;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.SshLogin;

namespace Provide.Uterm.Tests.SshLogin;

/// <summary>The registered keys, and what is written down of them, in both stores.</summary>
public sealed class SshKeysTests : IAsyncDisposable
{
    private const double Now = 1_800_000_000.0;

    private readonly string _directory = Directory.CreateTempSubdirectory("uterm-keys-").FullName;
    private readonly ManualClock _clock = new(Now);
    private readonly List<SqliteEngine> _opened = [];

    public async ValueTask DisposeAsync()
    {
        foreach (var engine in _opened) await engine.CloseAsync();
        Directory.Delete(_directory, recursive: true);
    }

    private async Task<IEngine> EngineAsync(bool onDisk)
    {
        if (!onDisk) return new MemoryEngine();
        var engine = new SqliteEngine(Path.Combine(_directory, "db"));
        await engine.OpenAsync();
        await engine.MigrateAsync();
        _opened.Add(engine);
        return engine;
    }

    private static Principal Person(string subject, string? tenant = "acme", params string[] roles) => new()
    {
        SubjectId = subject, TenantId = tenant, Roles = StringSet.Of(roles.Length == 0 ? ["operator"] : roles),
    };

    /// <summary>A key of its own for each number.</summary>
    private static SshPublicKey Key(int number)
    {
        var blob = new byte[51];
        "\0\0\0\vssh-ed25519\0\0\0 "u8.CopyTo(blob);
        BitConverter.TryWriteBytes(blob.AsSpan(19), number);
        return SshPublicKey.FromBlob(blob);
    }

    [Theory]
    [InlineData("", "viewer")]
    [InlineData("janitor", "viewer")]
    [InlineData("viewer,janitor", "viewer")]
    [InlineData("operator,viewer", "operator")]
    [InlineData("viewer,admin,operator", "admin")]
    public void The_highest_role_says_most(string roles, string highest) =>
        Assert.Equal(highest, SshKeys.HighestRole(roles.Split(',', StringSplitOptions.RemoveEmptyEntries)));

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task A_key_is_kept_as_it_was_registered(bool onDisk)
    {
        var keys = new SshKeys(await EngineAsync(onDisk), 30, _clock);
        var own = await keys.AddOwnAsync(Person("alice"), Key(1), "laptop");
        _clock.SetWall(Now + 1);
        var given = await keys.AddForAsync(Person("root", null, "admin"), Key(2), "robot", "deploy", "viewer", 60);
        Assert.Equal((Now, Now, null, "operator", "alice"), (own.CreatedAt, own.LastSeenAt, own.ExpiresAt, own.Role, own.CreatedBy));
        Assert.Equal((Now + 61, "viewer", "root", (string?)null), (given.ExpiresAt, given.Role, given.CreatedBy, given.TenantId));
        Assert.Equal([own], await keys.ListForAsync(Person("alice"), asAdmin: false));
        Assert.Equal([own], await keys.ListForAsync(Person("bob", "acme", "admin"), asAdmin: true));
        Assert.Equal([own, given], await keys.ListForAsync(Person("root", null, "admin"), asAdmin: true));
        Assert.Empty(await keys.ListForAsync(Person("alice", null), asAdmin: false));

        Assert.Equal((own with { LastUsedAt = Now + 1 }, null), await keys.LookUpAsync(own.Fingerprint, use: true));
        Assert.Equal((null, SshKeys.Unknown), await keys.LookUpAsync("SHA256:none", use: true));
        _clock.SetWall(Now + 61);
        Assert.Equal((given, SshKeys.Expired), await keys.LookUpAsync(given.Fingerprint, use: true));
        Assert.Equal(new[] { own.Fingerprint }, (await keys.LookUpAllAsync([own.Fingerprint, "SHA256:none"])).Keys);

        // Nobody learns that there is a key of somebody else's.
        Assert.Null(await keys.RemoveAsync(own.Fingerprint, Person("alice", "other"), asAdmin: false));
        Assert.Null(await keys.RemoveAsync(own.Fingerprint, Person("eve", "other", "admin"), asAdmin: true));
        Assert.Null(await keys.RemoveAsync("SHA256:none", Person("root", null, "admin"), asAdmin: true));
        Assert.NotNull(await keys.RemoveAsync(own.Fingerprint, Person("alice"), asAdmin: false));
        Assert.Equal((null, SshKeys.Unknown), await keys.LookUpAsync(own.Fingerprint));
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task There_is_an_end_to_how_many_even_at_once(bool onDisk)
    {
        var keys = new SshKeys(await EngineAsync(onDisk), 30, _clock) { Max = SshKeys.MaxPerSubject + 1 };
        var tries = await Task.WhenAll(Enumerable.Range(0, SshKeys.MaxPerSubject + 3).Select(async number =>
            await Record.ExceptionAsync(() => keys.AddOwnAsync(Person("alice"), Key(number), "k"))));
        Assert.Equal(3, tries.OfType<SshKeyRefusedException>().Count(refused => refused.Message == "at most 20 keys for one person"));
        Assert.Equal(SshKeys.MaxPerSubject, tries.Count(refused => refused is null));

        // The same name in another tenant, or in none, is another person.
        await keys.AddOwnAsync(Person("alice", null), Key(100), "k");
        var full = await Assert.ThrowsAsync<SshKeyRefusedException>(() => keys.AddOwnAsync(Person("bob"), Key(101), "k"));
        Assert.Equal("this server has no room for another key", full.Message);
        var taken = await Assert.ThrowsAsync<SshKeyRefusedException>(() => keys.AddOwnAsync(Person("bob"), Key(100), "k"));
        Assert.Equal(SshKeyRefusedException.Taken, taken.Message);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task A_sign_in_is_written_down_once_a_minute_and_a_new_role_at_once(bool onDisk)
    {
        var keys = new SshKeys(await EngineAsync(onDisk), 30, _clock);
        var own = await keys.AddOwnAsync(Person("alice"), Key(1), "k");
        var given = await keys.AddForAsync(Person("root", "acme", "admin"), Key(2), "k", "alice", "operator", 86_400);

        async Task<(double Seen, string Own, string Given)> AfterAsync(double at, Principal who)
        {
            _clock.SetWall(Now + at);
            await keys.SignedInAsync(who);
            var found = await keys.LookUpAllAsync([own.Fingerprint, given.Fingerprint]);
            return (found[own.Fingerprint].LastSeenAt - Now, found[own.Fingerprint].Role, found[given.Fingerprint].Role);
        }

        Assert.Equal((1, "operator", "operator"), await AfterAsync(1, Person("alice")));
        Assert.Equal((1, "operator", "operator"), await AfterAsync(60, Person("alice")));
        Assert.Equal((61, "operator", "operator"), await AfterAsync(61, Person("alice")));
        Assert.Equal((62, "viewer", "viewer"), await AfterAsync(62, Person("alice", "acme", "viewer")));

        // What the admin allowed does not grow again with the person.
        Assert.Equal((63, "admin", "viewer"), await AfterAsync(63, Person("alice", "acme", "admin")));
        Assert.Equal((63, "admin", "viewer"), await AfterAsync(300, Person("alice", null, "viewer")));
        Assert.Equal((63, "admin", "viewer"), await AfterAsync(300, new Principal
        {
            SubjectId = "alice", TenantId = "acme", Roles = StringSet.Of("viewer"), Scopes = StringSet.Of("session:read"),
        }));
    }

    [Fact]
    public async Task Who_signed_in_is_remembered_for_so_many_people_only()
    {
        var keys = new SshKeys(new MemoryEngine(), 30, _clock) { SeenMax = 1 };
        var own = await keys.AddOwnAsync(Person("alice"), Key(1), "k");
        await keys.SignedInAsync(Person("alice"));
        await keys.SignedInAsync(Person("bob"));
        _clock.SetWall(Now + 5);
        await keys.SignedInAsync(Person("alice"));
        Assert.Equal(Now + 5, (await keys.LookUpAsync(own.Fingerprint)).Record!.LastSeenAt);
    }

    /// <summary>A name may hold any sign that could stand between it and the tenant.</summary>
    [Fact]
    public async Task People_of_like_names_are_told_apart()
    {
        var keys = new SshKeys(new MemoryEngine(), 30, _clock);
        var own = await keys.AddOwnAsync(Person("c", "a/b"), Key(1), "k");
        await keys.SignedInAsync(Person("b/c", "a"));
        _clock.SetWall(Now + 5);
        await keys.SignedInAsync(Person("c", "a/b"));
        Assert.Equal(Now + 5, (await keys.LookUpAsync(own.Fingerprint)).Record!.LastSeenAt);
    }
}
