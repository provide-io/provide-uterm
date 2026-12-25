//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Tests;

/// <summary>
/// <c>[pam]</c> loads as the reference loads it: this port binds no capture
/// socket and asks no owner hook, but it refuses a config the reference refuses,
/// with the reference's own text.
/// </summary>
public sealed class ServerConfigPamTests
{
    private static UtermServerConfig Load(string body)
    {
        var path = Path.Combine(Path.GetTempPath(), "uterm-pam-" + Guid.NewGuid().ToString("N") + ".toml");
        File.WriteAllText(path, "[pam]\n" + body + "\n");
        try
        {
            return ConfigLoader.Load(path);
        }
        finally
        {
            File.Delete(path);
        }
    }

    [Theory]
    [InlineData("capture_socket_mode = 0o600")]
    [InlineData("capture_socket_mode = 0o660")]
    [InlineData("capture_socket_mode = 432")]
    [InlineData("mode = \"capture\"")]
    public void OwnerOnlyAndOwnerAndGroupAreAccepted(string body)
    {
        Assert.NotNull(Load(body));
    }

    [Theory]
    [InlineData("0o666", "0o666")]
    [InlineData("0o664", "0o664")]
    [InlineData("0o640", "0o640")]
    [InlineData("0o700", "0o700")]
    [InlineData("0o770", "0o770")]
    [InlineData("0o2660", "0o2660")]
    [InlineData("0", "0o0")]
    [InlineData("-1", "-0o1")]
    [InlineData("-384", "-0o600")]
    [InlineData("-9223372036854775808", "-0o1000000000000000000000")]
    [InlineData("9223372036854775807", "0o777777777777777777777")]
    public void AnyOtherModeIsRefusedQuotingItAsPythonsOctDoes(string written, string shown)
    {
        var error = Assert.Throws<ArgumentException>(() => Load("capture_socket_mode = " + written));
        Assert.Equal("pam.capture_socket_mode must be 0o600 or 0o660, got: " + shown, error.Message);
    }

    [Theory]
    [InlineData("\"0o660\"")]
    [InlineData("\"432\"")]
    [InlineData("432.0")]
    [InlineData("true")]
    [InlineData("[432]")]
    public void AModeThatIsNotAnIntegerIsRefused(string written)
    {
        var error = Assert.Throws<ArgumentException>(() => Load("capture_socket_mode = " + written));
        Assert.Equal("pam.capture_socket_mode must be an integer: 0o600 or 0o660", error.Message);
    }

    private static string CorpusPath()
    {
        var parts = new[] { "packages", "provide-uterm-ts", "testdata", "serverconfig_golden.json" };
        for (var dir = new DirectoryInfo(AppContext.BaseDirectory); dir is not null; dir = dir.Parent)
        {
            var candidate = Path.Combine(new[] { dir.FullName }.Concat(parts).ToArray());
            if (File.Exists(candidate))
            {
                return candidate;
            }
        }

        throw new FileNotFoundException("serverconfig_golden.json not found above " + AppContext.BaseDirectory);
    }

    /// <summary>One recorded case as a TOML body: its JSON values are TOML literals too.</summary>
    private static string Body(JsonElement kwargs) =>
        string.Join('\n', kwargs.EnumerateObject().Select(pair => $"{pair.Name} = {pair.Value.GetRawText()}"));

    private static string? Error(Action load)
    {
        try
        {
            load();
            return null;
        }
        catch (ArgumentException error)
        {
            return error.Message;
        }
    }

    /// <summary>
    /// The PamConfig and capture-owner cases of the shared corpus
    /// (<c>gen_serverconfig_golden.py</c>) are accepted or refused with the
    /// reference's text.
    /// </summary>
    [Fact]
    public void PamSectionsMatchTheReferenceCorpus()
    {
        using var document = JsonDocument.Parse(File.ReadAllText(CorpusPath()));
        var root = document.RootElement;
        var models = root.GetProperty("models").EnumerateArray()
            .Where(record => record.GetProperty("model").GetString() == "PamConfig").ToList();
        var owners = root.GetProperty("pam_owner").EnumerateArray().ToList();
        Assert.Equal((14, 10), (models.Count, owners.Count));
        foreach (var record in models.Concat(owners))
        {
            var name = record.GetProperty("name").GetString();
            var got = Error(() => Load(Body(record.GetProperty("kwargs"))));
            Assert.Equal((name, record.GetProperty("error").GetString()), (name, got));
        }
    }

    [Fact]
    public void OutboundUrlsMatchTheReferenceCorpus()
    {
        using var document = JsonDocument.Parse(File.ReadAllText(CorpusPath()));
        var rows = document.RootElement.GetProperty("urls").EnumerateArray().ToList();
        Assert.Equal(16, rows.Count);
        foreach (var row in rows)
        {
            var name = row.GetProperty("name").GetString();
            var got = Error(() => SecureUrl.Require(row.GetProperty("url").GetString(), "auth.webhook_idp_url"));
            Assert.Equal((name, row.GetProperty("error").GetString()), (name, got));
        }
    }

    [Theory]
    [InlineData("capture_owner = \"login\"", "pam.capture_owner: Input should be 'pam_user', 'hook' or 'none'")]
    [InlineData("capture_owner = 1", "pam.capture_owner: Input should be 'pam_user', 'hook' or 'none'")]
    [InlineData("capture_owner_hook_timeout_s = \"soon\"", "pam.capture_owner_hook_timeout_s: Input should be a valid number, unable to parse string as a number")]
    [InlineData("capture_owner_hook_timeout_s = nan", "pam.capture_owner_hook_timeout_s must be between 0.1 and 5.0, got: nan")]
    public void AnOwnerSettingOfNoUseIsRefused(string body, string message) =>
        Assert.Equal(message, Error(() => Load(body)));
}
