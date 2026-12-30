//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Net;
using System.Net.WebSockets;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using Org.BouncyCastle.Crypto.Parameters;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.SshLogin;

namespace Provide.Uterm.Tests.SshLogin;

/// <summary>What a gateway has of its own: its keys, the one server it asks, and what proves a key.</summary>
public sealed class GatewayPartsTests : IDisposable
{
    private static readonly Visitor Somebody = new("SHA256:" + new string('A', 43), "192.0.2.7");

    private readonly string _directory = Directory.CreateTempSubdirectory("uterm-parts-").FullName;

    public void Dispose() => Directory.Delete(_directory, recursive: true);

    private string InDirectory(string name) => Path.Combine(_directory, name);

    // --- the files of the keys ---

    [Fact]
    public void Keys_that_were_made_are_read_again()
    {
        var made = GatewayKeys.Create(InDirectory("a/office"));
        var read = GatewayKeys.Load(InDirectory("a/office"));
        Assert.Equal((made.PublicPem, made.HostKeyLine, made.HostKeyFingerprint), (read.PublicPem, read.HostKeyLine, read.HostKeyFingerprint));
        Assert.Equal(made.PassKey.D, read.PassKey.D);
        Assert.Equal(made.HostKeyFingerprint, SshPublicKey.Parse(made.HostKeyLine).Fingerprint);
        Assert.StartsWith("-----BEGIN PUBLIC KEY-----\n", made.PublicPem, StringComparison.Ordinal);
        Assert.EndsWith("-----END PUBLIC KEY-----\n", made.PublicPem, StringComparison.Ordinal);

        // What the configuration of a server takes, and .NET's own reader.
        Assert.True(GatewayRules.LoadKey(made.PublicPem).Q.Equals(made.PassKey.Parameters.G.Multiply(made.PassKey.D)));
        using var other = ECDsa.Create();
        other.ImportFromPem(File.ReadAllText(InDirectory("a/office/gateway_key.pem")));
        Assert.Equal(made.PublicPem, other.ExportSubjectPublicKeyInfoPem() + "\n");
        if (OperatingSystem.IsWindows()) return;
        Assert.Equal((UnixFileMode)0b111_000_000, File.GetUnixFileMode(InDirectory("a/office")));
        foreach (var file in Directory.GetFiles(InDirectory("a/office"))) Assert.Equal((UnixFileMode)0b110_000_000, File.GetUnixFileMode(file));
    }

    [Theory]
    [InlineData(GatewayKeys.PassKeyFile)]
    [InlineData(GatewayKeys.HostKeyFile)]
    public void Nothing_is_overwritten_and_no_half_is_left(string there)
    {
        File.WriteAllText(InDirectory(there), "mine");
        Assert.Equal($"{InDirectory(there)} is there already, and stays as it is", Assert.Throws<FormatException>(() => GatewayKeys.Create(_directory)).Message);
        Assert.Equal([InDirectory(there)], Directory.GetFiles(_directory));
        Assert.Equal("mine", File.ReadAllText(InDirectory(there)));
    }

    [Fact]
    public void A_link_that_leads_nowhere_is_not_written_through()
    {
        if (OperatingSystem.IsWindows()) return;
        File.CreateSymbolicLink(InDirectory(GatewayKeys.PassKeyFile), InDirectory("elsewhere"));
        Assert.Throws<FormatException>(() => GatewayKeys.Create(_directory));
        Assert.False(File.Exists(InDirectory("elsewhere")));
    }

    [Fact]
    public void Where_nothing_can_be_written_nothing_is_said_to_be_there()
    {
        File.WriteAllText(InDirectory("file"), "");
        Assert.ThrowsAny<IOException>(() => GatewayKeys.Create(InDirectory("file")));
        Assert.ThrowsAny<IOException>(() => GatewayKeys.Load(InDirectory("nowhere")));
    }

    [Fact]
    public void A_file_that_is_no_key_of_this_kind_is_refused()
    {
        var (pass, host) = (InDirectory(GatewayKeys.PassKeyFile), InDirectory(GatewayKeys.HostKeyFile));
        GatewayKeys.Create(_directory);
        var (goodPass, goodHost) = (File.ReadAllText(pass), File.ReadAllText(host));
        using var p256 = ECDsa.Create(ECCurve.NamedCurves.nistP256);
        using var p384 = ECDsa.Create(ECCurve.NamedCurves.nistP384);
        using var rsa = RSA.Create(2048);
        var encrypted = p256.ExportEncryptedPkcs8PrivateKeyPem("secret", new PbeParameters(PbeEncryptionAlgorithm.Aes256Cbc, HashAlgorithmName.SHA256, 1000));

        // As OpenSSL writes one as well.
        File.WriteAllText(pass, p256.ExportECPrivateKeyPem());
        Assert.Equal(p256.ExportSubjectPublicKeyInfoPem() + "\n", GatewayKeys.Load(_directory).PublicPem);

        foreach (var no in new[] { "", "no key", goodHost, encrypted, p256.ExportSubjectPublicKeyInfoPem(), goodPass[..80] }) Refused(pass, no, "holds no private key without a passphrase");
        foreach (var other in new[] { p384.ExportPkcs8PrivateKeyPem(), rsa.ExportPkcs8PrivateKeyPem() }) Refused(pass, other, "must hold a P-256 key");
        Refused(pass, new string('x', (64 * 1024) + 1), "is too large for a key");
        File.WriteAllText(pass, goodPass);
        foreach (var no in new[] { "", goodPass, goodHost[..120] }) Refused(host, no, "holds no OpenSSH private key without a passphrase");
        var strange = Org.BouncyCastle.Crypto.Utilities.OpenSshPrivateKeyUtilities.EncodePrivateKey(new Ed25519PrivateKeyParameters(new Org.BouncyCastle.Security.SecureRandom()));
        Refused(host, PemEncoding.WriteString("OPENSSH PRIVATE KEY", strange[..^40]), "holds no OpenSSH private key without a passphrase");
        File.Delete(host);
        Directory.CreateDirectory(host);
        Assert.Equal($"{host} is not a file", Assert.Throws<FormatException>(() => GatewayKeys.Load(_directory)).Message);

        void Refused(string path, string text, string why)
        {
            File.WriteAllText(path, text);
            Assert.Equal($"{path} {why}", Assert.Throws<FormatException>(() => GatewayKeys.Load(_directory)).Message);
        }
    }

    [Fact]
    public void A_key_that_others_can_read_is_refused()
    {
        if (OperatingSystem.IsWindows()) return;
        GatewayKeys.Create(_directory);
        var path = InDirectory(GatewayKeys.HostKeyFile);
        File.SetUnixFileMode(path, UnixFileMode.UserRead | UnixFileMode.GroupRead);
        Assert.Equal($"{path} can be read by others: chmod 600 {path}", Assert.Throws<FormatException>(() => GatewayKeys.Load(_directory)).Message);
    }

    // --- the server ---

    [Theory]
    [InlineData("http://uterm.example.com", "office", "the server's address must be https, unless its host is loopback")]
    [InlineData("ftp://uterm.example.com", "office", "must be an http(s) URL without a user, a query or a fragment")]
    [InlineData("https://uterm.example.com", "Office", "a gateway's id is 1 to 63 of a-z, 0-9 and -, and does not begin with -")]
    [InlineData("https://uterm.example.com", "-", "a gateway's id is 1 to 63 of a-z, 0-9 and -, and does not begin with -")]
    public void An_address_or_an_id_that_cannot_be_used_is_refused(string url, string id, string why) =>
        Assert.Equal(why, Assert.Throws<FormatException>(() => new ServerClient(url, id, Desk.NewPassKey())).Message);

    [Fact]
    public void A_server_may_be_below_a_path()
    {
        using var server = new ServerClient("HTTPS://uterm.Example.com:443/terminal/", "office", Desk.NewPassKey());
        Assert.Equal(("https://uterm.example.com/terminal", "https://uterm.example.com/terminal/app/ssh-keys"), (server.Url, server.KeysPage));
    }

    [Fact]
    public async Task An_answer_that_is_too_long_or_compressed_or_elsewhere_is_none()
    {
        await using var desk = await Desk.OpenAsync();
        using var server = desk.Client();
        Assert.True(await server.IsKnownAsync(Somebody, CancellationToken.None));
        desk.Key = _ => (200, "\"" + new string('x', 4 * 1024 * 1024) + "\"");
        await Assert.ThrowsAsync<NoAnswerException>(() => server.IsKnownAsync(Somebody, CancellationToken.None));
        desk.Key = _ => (200, """{"known":true}""");
        desk.Headers = answer => answer.Headers.ContentEncoding = "gzip";
        await Assert.ThrowsAsync<NoAnswerException>(() => server.IsKnownAsync(Somebody, CancellationToken.None));
        desk.Headers = answer => answer.Headers.Location = "/elsewhere";
        desk.Key = _ => (302, "{}");
        desk.Passes.Clear();
        await Assert.ThrowsAsync<NoAnswerException>(() => server.IsKnownAsync(Somebody, CancellationToken.None));
        desk.Refusal = () => 302;
        await Assert.ThrowsAsync<NoAnswerException>(() => server.TerminalAsync(Somebody, "demo", CancellationToken.None));
        Assert.Equal([GatewayPass.ActKey, GatewayPass.ActOpen], desk.Passes.Select(pass => pass.Act));
        using var stopped = new CancellationTokenSource();
        await stopped.CancelAsync();
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() => server.IsKnownAsync(Somebody, stopped.Token));
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() => server.TerminalAsync(Somebody, "demo", stopped.Token));
    }

    [Fact]
    public async Task A_server_that_is_not_there_does_not_answer()
    {
        ServerClient server;
        await using (var desk = await Desk.OpenAsync()) server = desk.Client();
        using (server)
        {
            await Assert.ThrowsAsync<NoAnswerException>(() => server.IsKnownAsync(Somebody, CancellationToken.None));
            await Assert.ThrowsAsync<NoAnswerException>(() => server.TerminalAsync(Somebody, "demo", CancellationToken.None));
        }
    }

    [Fact]
    public async Task A_private_authority_is_trusted_alone_and_only_if_it_is_named()
    {
        using var authority = Certificate("CN=authority", null);
        using var other = Certificate("CN=other", null);
        using var signed = Certificate("CN=desk", authority);
        using var usable = X509CertificateLoader.LoadPkcs12(signed.Export(X509ContentType.Pfx), null);
        await using var desk = await Desk.OpenAsync(usable);
        desk.Terminal = socket => Desk.Close(socket, 1000);
        await File.WriteAllTextAsync(InDirectory("ca.pem"), authority.ExportCertificatePem());
        await File.WriteAllTextAsync(InDirectory("other.pem"), other.ExportCertificatePem());
        using (var server = desk.Client(caFile: InDirectory("ca.pem")))
        {
            Assert.True(await server.IsKnownAsync(Somebody, CancellationToken.None));
            using var socket = await server.TerminalAsync(Somebody, "demo", CancellationToken.None);
            Assert.Equal(WebSocketState.Open, socket.State);
        }

        foreach (var file in new[] { null, InDirectory("other.pem") })
        {
            using var server = desk.Client(caFile: file);
            await Assert.ThrowsAsync<NoAnswerException>(() => server.IsKnownAsync(Somebody, CancellationToken.None));
            await Assert.ThrowsAsync<NoAnswerException>(() => server.TerminalAsync(Somebody, "demo", CancellationToken.None));
        }

        foreach (var no in new[] { "", "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n" })
        {
            await File.WriteAllTextAsync(InDirectory("no.pem"), no);
            Assert.Equal($"{InDirectory("no.pem")} holds no certificate", Assert.Throws<FormatException>(() => desk.Client(caFile: InDirectory("no.pem"))).Message);
        }

        Assert.ThrowsAny<IOException>(() => desk.Client(caFile: InDirectory("nowhere.pem")));
    }

    private static X509Certificate2 Certificate(string name, X509Certificate2? by)
    {
        using var key = ECDsa.Create(ECCurve.NamedCurves.nistP256);
        var request = new CertificateRequest(name, key, HashAlgorithmName.SHA256);
        var (from, until) = (DateTimeOffset.UtcNow.AddDays(-1), DateTimeOffset.UtcNow.AddDays(30));
        request.CertificateExtensions.Add(new X509BasicConstraintsExtension(by is null, false, 0, true));
        if (by is null) return request.CreateSelfSigned(from, until);
        var names = new SubjectAlternativeNameBuilder();
        names.AddIpAddress(IPAddress.Loopback);
        request.CertificateExtensions.Add(names.Build());
        request.CertificateExtensions.Add(new X509EnhancedKeyUsageExtension([new Oid("1.3.6.1.5.5.7.3.1")], false));
        using var signed = request.Create(by, from, until.AddDays(-1), [1, 2, 3, 4]);
        return signed.CopyWithPrivateKey(key);
    }

    // --- the door ---

    [Theory]
    [InlineData("192.0.2.7", "192.0.2.7")]
    [InlineData("::ffff:192.0.2.7", "192.0.2.7")]
    [InlineData("fe80::1%3", "fe80::1")]
    [InlineData("2001:db8:0:0:1::", "2001:db8:0:0:1::")]
    public void An_address_has_one_form(string peer, string address) => Assert.Equal(address, Doorway.AddressOf(IPAddress.Parse(peer)));

    [Fact]
    public void One_place_is_one_address_or_a_whole_network_of_the_new_ones()
    {
        var door = new Doorway();
        for (var at = 0; at < Doorway.MaxWaitingPerAddress; at++)
        {
            Assert.True(door.Come("192.0.2.7"));
            Assert.True(door.Come($"2001:db8::{at}"));
        }

        Assert.False(door.Come("192.0.2.7"));
        Assert.False(door.Come("2001:db8::ffff"));
        Assert.True(door.Come("192.0.2.8"));
        Assert.True(door.Come("2001:db8:0:1::1"));
        door.LoggedIn("192.0.2.7");
        Assert.True(door.Come("192.0.2.7"));
        door.Leave("192.0.2.7", waiting: true);
        door.Leave("192.0.2.7", waiting: false);
        Assert.True(door.Come("192.0.2.7"));
        Assert.False(door.Come("192.0.2.7"));
    }

    [Fact]
    public void There_is_room_for_a_thousand()
    {
        var door = new Doorway();
        for (var at = 0; at < Doorway.MaxConnections; at++) Assert.True(door.Come(string.Create(CultureInfo.InvariantCulture, $"10.0.{at / 200}.{at % 200}")));
        Assert.False(door.Come("192.0.2.7"));
        door.Leave("10.0.0.0", waiting: true);
        Assert.True(door.Come("192.0.2.7"));
    }

    // --- signatures ---

    private static byte[] Field(byte[] value) => [0, 0, (byte)(value.Length >> 8), (byte)value.Length, .. value];

    private static byte[] Field(string value) => Field(Encoding.ASCII.GetBytes(value));

    [Fact]
    public void A_signature_of_a_device_over_an_elliptic_curve_is_checked_with_its_tail()
    {
        const string type = "sk-ecdsa-sha2-nistp256@openssh.com";
        using var key = ECDsa.Create(ECCurve.NamedCurves.nistP256);
        var point = key.ExportParameters(false).Q;
        byte[] blob = [.. Field(type), .. Field("nistp256"), .. Field([4, .. point.X!, .. point.Y!]), .. Field("ssh:")];
        byte[] tail = [1, 0, 0, 0, 9];
        var data = "what was signed"u8.ToArray();
        for (var time = 0; time < 40; time++)
        {
            // Now and then a number begins with a zero, or needs one.
            var made = key.SignData([.. SHA256.HashData("ssh:"u8), .. tail, .. SHA256.HashData(data)], HashAlgorithmName.SHA256);
            byte[] signature = [.. Field([0, .. made[..32]]), .. Field(made[32..].AsSpan().TrimStart((byte)0).ToArray())];
            Assert.True(SshSignatures.IsSigned(type, blob, data, signature, tail));
            Assert.True(SshSignatures.IsSigned(type, blob, data, signature, [.. tail, 7, 7]));
            Assert.False(SshSignatures.IsSigned(type, blob, data, signature, [1, 0, 0, 0, 8]));
            Assert.False(SshSignatures.IsSigned(type, blob, data, signature, tail.AsSpan(0, 4)));
            Assert.False(SshSignatures.IsSigned(type, blob, [.. data, 0], signature, tail));
        }
    }

    [Fact]
    public void Peer_key_import_normalizes_only_wrapped_crypto_errors()
    {
        var rejected = new PlatformNotSupportedException("import", new CryptographicException());
        var error = Assert.Throws<CryptographicException>(() =>
            SshPeerKey.Import<ECDsa>(default, _ => throw rejected));
        Assert.Same(rejected, error.InnerException);

        var unavailable = new PlatformNotSupportedException("provider");
        Assert.Same(unavailable, Assert.Throws<PlatformNotSupportedException>(() =>
            SshPeerKey.Import<ECDsa>(default, _ => throw unavailable)));
    }

    [Fact]
    public void What_is_no_signature_proves_nothing()
    {
        using var key = ECDsa.Create(ECCurve.NamedCurves.nistP256);
        var point = key.ExportParameters(false).Q;
        byte[] blob = [.. Field("ecdsa-sha2-nistp256"), .. Field("nistp256"), .. Field([4, .. point.X!, .. point.Y!])];
        byte[] offCurve = [.. Field("ecdsa-sha2-nistp256"), .. Field("nistp256"), .. Field([4, .. point.X!, .. point.X!])];
        var data = "what was signed"u8.ToArray();
        var made = key.SignData(data, HashAlgorithmName.SHA256);
        byte[] good = [.. Field(made[..32]), .. Field(made[32..])];
        Assert.True(SshSignatures.IsSigned("ecdsa-sha2-nistp256", blob, data, good, []));
        Assert.False(SshSignatures.IsSigned("ecdsa-sha2-nistp256", offCurve, data, good, []));
        foreach (var no in new byte[][] { [], [1], good[..^1], Field(made[..32]), [.. good, .. Field([1])], [.. Field([1, .. made[..32]]), .. Field(made[32..])] })
        {
            Assert.False(SshSignatures.IsSigned("ecdsa-sha2-nistp256", blob, data, no, []));
        }

        Assert.False(SshSignatures.IsSigned("ssh-ed25519", [.. Field("ssh-ed25519"), .. Field(new byte[32])], data, new byte[63], []));
        Assert.False(SshSignatures.IsSigned("ssh-ed25519", [.. Field("ssh-ed25519"), .. Field(new byte[31])], data, new byte[64], []));
    }

    [Theory]
    [InlineData("rsa-sha2-256")]
    [InlineData("rsa-sha2-512")]
    public void An_rsa_signature_is_good_for_the_hash_that_is_named(string algorithm)
    {
        using var key = RSA.Create(3072);
        var numbers = key.ExportParameters(false);
        byte[] blob = [.. Field("ssh-rsa"), .. Field(numbers.Exponent!), .. Field([0, .. numbers.Modulus!])];
        var data = "what was signed"u8.ToArray();
        var made = key.SignData(data, algorithm == "rsa-sha2-256" ? HashAlgorithmName.SHA256 : HashAlgorithmName.SHA512, RSASignaturePadding.Pkcs1);
        Assert.True(SshSignatures.IsSigned(algorithm, blob, data, made, []));
        Assert.False(SshSignatures.IsSigned(algorithm == "rsa-sha2-256" ? "rsa-sha2-512" : "rsa-sha2-256", blob, data, made, []));
        Assert.False(SshSignatures.IsSigned(algorithm, blob, data, [1, .. made], []));
    }

    [Fact]
    public void A_key_that_is_offered_is_kept_as_it_came_and_that_of_the_host_stays_here()
    {
        using var offered = (SshSignatures.OfferedKey)new SshSignatures.Algorithm("rsa-sha2-256", "ssh-rsa").CreateKeyPair();
        byte[] blob = [.. Field("ssh-rsa"), 1, 2, 3];
        offered.SetPublicKeyBytes(Microsoft.DevTunnels.Ssh.Buffer.From(blob));
        offered.Comment = "x";
        Assert.Equal(blob, offered.GetPublicKeyBytes().ToArray());
        Assert.Equal((false, "ssh-rsa", "x"), (offered.HasPrivateKey, offered.KeyAlgorithmName, offered.Comment));
        foreach (var no in new byte[][] { [], Field("ssh-ed25519"), [0, 0, 0, 7, .. "ssh-dss"u8] })
        {
            Assert.Throws<FormatException>(() => offered.SetPublicKeyBytes(Microsoft.DevTunnels.Ssh.Buffer.From(no)));
        }

        var keys = GatewayKeys.Create(_directory);
        using var host = new SshSignatures.HostKey(keys) { Comment = "y" };
        Assert.Equal((true, "y"), (host.HasPrivateKey, host.Comment));
        Assert.Throws<NotSupportedException>(() => host.SetPublicKeyBytes(default));
        var algorithm = new SshSignatures.Algorithm("ssh-ed25519", "ssh-ed25519");
        Assert.Throws<NotSupportedException>(() => algorithm.GenerateKeyPair());
        using var signer = algorithm.CreateSigner(host);
        offered.Dispose();
        using var known = algorithm.CreateKeyPair();
        known.SetPublicKeyBytes(host.GetPublicKeyBytes());
        using var verifier = algorithm.CreateVerifier(known);
        var signature = new Microsoft.DevTunnels.Ssh.Buffer(signer.DigestLength);
        signer.Sign(Microsoft.DevTunnels.Ssh.Buffer.From([1, 2]), signature);
        Assert.True(verifier.Verify(Microsoft.DevTunnels.Ssh.Buffer.From([1, 2]), signature));
        Assert.Equal(0, verifier.DigestLength);
    }

    [Fact]
    public void An_exchange_of_keys_gives_both_ends_the_same_and_takes_no_point_from_elsewhere()
    {
        foreach (var algorithm in new[] { SshKeyExchange.P256, SshKeyExchange.P384 })
        {
            using var one = algorithm.CreateKeyExchange();
            using var other = algorithm.CreateKeyExchange();
            var (mine, theirs) = (one.StartKeyExchange(), other.StartKeyExchange());
            Assert.Equal(one.DecryptKeyExchange(theirs).ToArray(), other.DecryptKeyExchange(mine).ToArray());
            var spoiled = theirs.ToArray();
            spoiled[^1] ^= 1;
            foreach (var no in new byte[][] { [], spoiled, [2, .. theirs.ToArray()[1..]], theirs.ToArray()[..^1] })
            {
                Assert.ThrowsAny<CryptographicException>(() => one.DecryptKeyExchange(Microsoft.DevTunnels.Ssh.Buffer.From(no)));
            }
        }
    }
}
