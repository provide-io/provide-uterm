//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Buffers.Binary;
using System.Security.Cryptography;
using System.Text;
using Provide.Uterm.Transports;

namespace Provide.Uterm.Tests;

/// <summary>Whose key a file of host keys vouches for, with the rows of the Rust and TypeScript ports.</summary>
public sealed class KnownHostsTests : IDisposable
{
    private readonly string _path = Path.GetTempFileName();

    private static readonly byte[] One = Key("ssh-ed25519", "one");
    private static readonly byte[] Other = Key("ssh-ed25519", "other");
    private static readonly byte[] Rsa = Key("ssh-rsa", "rsa");

    public void Dispose() => File.Delete(_path);

    /// <summary>A key of a kind, as its bytes. Nothing here signs with one.</summary>
    private static byte[] Key(string type, string secret)
    {
        var length = new byte[4];
        BinaryPrimitives.WriteInt32BigEndian(length, type.Length);
        return [.. length, .. Encoding.ASCII.GetBytes(type), .. Encoding.ASCII.GetBytes(secret)];
    }

    private static string Line(string names, byte[]? key = null, string type = "ssh-ed25519") => $"{names} {type} {Convert.ToBase64String(key ?? One)}";

    private static string Hashed(string name)
    {
        var salt = "0123456789abcdefghij"u8.ToArray();
        return $"|1|{Convert.ToBase64String(salt)}|{Convert.ToBase64String(HMACSHA1.HashData(salt, Encoding.UTF8.GetBytes(name)))}";
    }

    /// <summary>The names in a row as they stand in the file: <c>#name</c> is written hashed.</summary>
    private static string Names(string written) => written.StartsWith('#') ? Hashed(written[1..]) : written;

    private KnownHosts Known(params string[] lines)
    {
        File.WriteAllText(_path, string.Join('\n', lines));
        return KnownHosts.Read([_path]);
    }

    [Theory]
    [InlineData("box.example", "box.example", 22)]
    [InlineData("box.example", "BOX.example", 22)]
    [InlineData("Box.Example", "box.example", 22)]
    [InlineData("a.example,box.example", "box.example", 22)]
    [InlineData("*.example", "box.example", 22)]
    [InlineData("*", "box.example", 22)]
    [InlineData("b*x*e", "box.example", 22)]
    [InlineData("box.exampl?", "box.example", 22)]
    [InlineData("box.example**", "box.example", 22)]
    [InlineData("*.example,!other.example", "box.example", 22)]
    [InlineData("[box.example]:2222", "box.example", 2222)]
    [InlineData("[box.example]", "box.example", 22)]
    [InlineData("[*.example]:2222", "box.example", 2222)]
    [InlineData("#box.example", "box.example", 22)]
    [InlineData("#[box.example]:2222", "box.example", 2222)]
    public void A_host_that_a_line_is_about_may_have_its_key(string names, string host, int port) =>
        Assert.Null(Known(Line(Names(names))).Complaint(host, port, One));

    [Theory]
    [InlineData("box.example", "other.example", 22)]
    [InlineData("box.example", "box.example", 2222)]
    [InlineData("[box.example]:2222", "box.example", 22)]
    [InlineData("*.example,!box.example", "box.example", 22)]
    [InlineData("!box.example", "box.example", 22)]
    [InlineData("!box.example", "other.example", 22)]
    [InlineData("box.exampl?", "box.exampl", 22)]
    [InlineData("box", "box.example", 22)]
    [InlineData("*.example", "box.example.org", 22)]
    [InlineData("box.example?", "box.example", 22)]
    [InlineData("#box.example", "other.example", 22)]
    [InlineData("#box.example", "box.example", 2222)]
    [InlineData("|1|A|A", "box.example", 22)]
    public void Of_any_other_it_says_nothing(string names, string host, int port) =>
        Assert.Equal($"no key is known for {host} port {port}", Known(Line(Names(names))).Complaint(host, port, One));

    [Fact]
    public void A_host_is_asked_for_the_kinds_of_key_that_can_be_checked()
    {
        var known = Known(Line("box"), Line("box", Rsa, "ssh-rsa"), Line("other", Other));
        Assert.Equal(["ssh-ed25519", "ssh-rsa"], known.TypesFor("box", 22).Order());
        Assert.Empty(known.TypesFor("nobody", 22));
    }

    [Fact]
    public void A_host_with_several_keys_has_to_show_one_of_them()
    {
        var known = Known(Line("box", Other), Line("box"));
        Assert.Null(known.Complaint("box", 22, One));
        Assert.Matches(@"^ssh-rsa SHA256:[\w+/]+ is not the key known for box port 22$", known.Complaint("box", 22, Rsa));
    }

    [Fact]
    public void A_key_that_is_revoked_is_nobodys_wherever_else_it_is_written()
    {
        var known = Known(Line("box"), "@revoked " + Line("somebody.else"));
        Assert.EndsWith(" is revoked", known.Complaint("box", 22, One), StringComparison.Ordinal);
        Assert.EndsWith(" is revoked", known.Complaint("somebody.else", 22, One), StringComparison.Ordinal);
        Assert.Empty(known.TypesFor("somebody.else", 22));
        Assert.StartsWith("no key is known for", known.Complaint("somebody.else", 22, Other), StringComparison.Ordinal);
    }

    [Fact]
    public void A_file_may_have_blank_lines_comments_and_authorities_that_nobody_asks()
    {
        var known = Known("# hosts\r", "", $"  {Line("box")} me@here\r", $"@cert-authority {Line("*")}", "");
        Assert.Null(known.Complaint("box", 22, One));
        Assert.StartsWith("no key is known for", known.Complaint("other", 22, One), StringComparison.Ordinal);
    }

    [Fact]
    public void A_file_with_a_line_that_cannot_be_read_is_refused_as_a_whole()
    {
        foreach (var (bad, why) in new[]
                 {
                     ("box", "not a host key"),
                     ("@revoked", "not a host key"),
                     ("box ssh-ed25519", "not a host key"),
                     ("box ssh-ed25519 not*base64", "not a host key"),
                     (Line("box", Rsa), "not the kind of key it says"),
                     ("box ssh-ed25519 AAA=", "not the kind of key it says"),
                     ("box ssh-ed25519 /////w==", "not the kind of key it says"),
                     ("@future " + Line("box"), "unknown marker @future"),
                 })
        {
            Assert.Equal($"{_path}: line 2: {why}", Assert.Throws<ArgumentException>(() => Known(Line("fine"), bad)).Message);
        }
    }

    [Fact]
    public void A_file_that_is_too_large_is_not_read()
    {
        using (var file = File.OpenWrite(_path)) file.SetLength(KnownHosts.MaxFileBytes + 1);
        Assert.Equal($"{_path}: larger than 4194304 bytes", Assert.Throws<ArgumentException>(() => KnownHosts.Read([_path])).Message);
    }

    [Fact]
    public void Several_files_are_one()
    {
        var second = Path.GetTempFileName();
        try
        {
            File.WriteAllText(_path, Line("box"));
            File.WriteAllText(second, "@revoked " + Line("*"));
            Assert.NotNull(KnownHosts.Read([_path, second]).Complaint("box", 22, One));
        }
        finally
        {
            File.Delete(second);
        }
    }
}
