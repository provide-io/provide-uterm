//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.ControlPlane;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using Xunit;
using FileIoHelpers = Provide.Uterm.FileIo.FileIo;

namespace Provide.Uterm.Tests;

/// <summary>What holds tokens, leases or logins is for the user the server runs as, and nobody else.</summary>
public sealed class PrivateFileTests : IDisposable
{
    private const UnixFileMode Owner = UnixFileMode.UserRead | UnixFileMode.UserWrite;
    private const UnixFileMode Everybody = Owner | UnixFileMode.GroupRead | UnixFileMode.OtherRead;

    private readonly DirectoryInfo _directory = Directory.CreateTempSubdirectory("uterm-private-");

    public void Dispose() => _directory.Delete(recursive: true);

    private string At(string name) => Path.Combine(_directory.FullName, name);

    private string OpenToAll(string name, string content = "")
    {
        File.WriteAllText(At(name), content);
        if (!OperatingSystem.IsWindows()) File.SetUnixFileMode(At(name), Everybody);
        return At(name);
    }

    private static void AssertPrivate(string path)
    {
        if (!OperatingSystem.IsWindows()) Assert.Equal((path, Owner), (path, File.GetUnixFileMode(path)));
    }

    [Fact]
    public async Task A_database_and_what_lies_beside_it_are_private_whether_new_or_not()
    {
        foreach (var name in new[] { "new.db", "old.db" })
        {
            if (name == "old.db") OpenToAll(name);
            var engine = new SqliteEngine("sqlite:///" + At(name));
            await engine.OpenAsync();
            await engine.MigrateAsync();
            foreach (var end in new[] { "", "-wal", "-shm" }) AssertPrivate(At(name) + end);
            if (OperatingSystem.IsWindows()) return;

            // A server that died has left them, and somebody has opened them to all.
            foreach (var end in new[] { "", "-wal", "-shm" }) File.SetUnixFileMode(At(name) + end, Everybody);
            var second = new SqliteEngine("sqlite:///" + At(name));
            await second.OpenAsync();
            foreach (var end in new[] { "", "-wal", "-shm" }) AssertPrivate(At(name) + end);
            await second.CloseAsync();
            await engine.CloseAsync();
        }
    }

    [Fact]
    public void A_dev_token_and_profiles_replace_what_all_could_read()
    {
        var token = OpenToAll("dev_token", new string('x', 4096));
        var written = DevIdp.Setup(UtermServerConfig.Default().Auth, new DevIdp.Options { TokenPath = token });
        Assert.Equal(written, File.ReadAllText(token));
        AssertPrivate(token);

        var profiles = OpenToAll("profiles.json", "[]");
        var store = new FileProfileStore(_directory.FullName);
        AssertPrivate(profiles);
        store.CreateProfile(new ConnectionProfile { ProfileId = "p1", Name = "n", Owner = "ada" });
        AssertPrivate(profiles);
        Assert.Equal("p1", Assert.Single(new FileProfileStore(_directory.FullName).ListProfiles(null)).ProfileId);
    }

    [Fact]
    public void A_file_of_another_user_stays_as_it_is_and_the_start_goes_on()
    {
        var path = OpenToAll("theirs");
        var saved = FileIoHelpers.ApplyUnixFileMode;
        FileIoHelpers.ApplyUnixFileMode = (_, _) => throw new UnauthorizedAccessException("not permitted");
        try
        {
            FileIoHelpers.KeepToOwner(path);
            FileIoHelpers.KeepToOwner(At("nothing here"));
        }
        finally
        {
            FileIoHelpers.ApplyUnixFileMode = saved;
        }

        if (!OperatingSystem.IsWindows()) Assert.Equal(Everybody, File.GetUnixFileMode(path));
    }
}
