//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.SshLogin;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.SshLogin;

/// <summary>Replays testdata/sshkeys_golden.json: the lines of public keys, and names.</summary>
public sealed class SshPublicKeyTests
{
    private const string Corpus = "sshkeys_golden.json";

    [Fact]
    public void Lines_are_read_as_the_reference_reads_them()
    {
        foreach (var row in Rows(Corpus, "lines", 95))
        {
            var line = row.TryGetProperty("line", out var whole)
                ? whole.GetString()!
                : Text(row, "head") + string.Concat(Enumerable.Repeat(Text(row, "repeat"), row.GetProperty("times").GetInt32())) + Text(row, "tail");
            if (row.TryGetProperty("refused", out var reason))
            {
                var refused = Assert.Throws<SshKeyTextException>(() => SshPublicKey.Parse(line));
                Assert.Equal((Text(row, "name"), reason.GetString(), Text(row, "message")), (Text(row, "name"), refused.Reason, refused.Message));
                continue;
            }

            var key = SshPublicKey.Parse(line);
            Assert.Equal(new SshPublicKey(Text(row, "key_type")!, Text(row, "text")!, Text(row, "fingerprint")!), key);
            Assert.Equal(key, SshPublicKey.FromBlob(Convert.FromBase64String(key.Text.Split(' ')[1])));
        }
    }

    [Fact]
    public void The_limits_are_those_of_the_reference()
    {
        var limits = Golden(Corpus, "limits");
        Assert.Equal(
            (limits.GetProperty("max_line_bytes").GetInt32(), limits.GetProperty("min_rsa_bits").GetInt32(),
                limits.GetProperty("max_rsa_bits").GetInt32(), limits.GetProperty("max_name_chars").GetInt32()),
            (SshPublicKey.MaxLineBytes, SshPublicKey.MinRsaBits, SshPublicKey.MaxRsaBits, PlainText.MaxKeyNameChars));
    }

    [Fact]
    public void Names_are_cleaned_as_the_reference_cleans_them()
    {
        foreach (var row in Rows(Corpus, "names", 35))
        {
            var text = Text(row, "text")!;
            Assert.Equal((text, Text(row, "name"), Text(row, "shown")), (text, PlainText.NameOfKey(text), PlainText.WithoutControls(text)));
        }

        // Half a character, which System.Text.Json does not read.
        Assert.Equal(JsonValueKind.Null, Golden(Corpus, "broken_name").GetProperty("name").ValueKind);
        Assert.Null(PlainText.NameOfKey("a\ud83d"));
    }

    [Theory]
    [InlineData("")]
    [InlineData("AAAA")]
    [InlineData("AAAAAQ==")]
    [InlineData("AAAAC3NzaC1lZDI1NTE5")]
    [InlineData("AAAAB3NzaC1kc3M=")]
    public void A_blob_that_is_no_key_is_refused(string blob) =>
        Assert.Throws<SshKeyTextException>(() => SshPublicKey.FromBlob(Convert.FromBase64String(blob)));
}
