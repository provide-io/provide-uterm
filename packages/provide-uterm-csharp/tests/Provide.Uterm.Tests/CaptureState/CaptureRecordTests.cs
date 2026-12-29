//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using Provide.Uterm.CaptureState;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.CaptureState;

/// <summary>The files of captured sessions, as the reference writes and reads them.</summary>
public sealed class CaptureRecordTests
{
    private const string Corpus = "capturestate/capture_record_golden.json";
    private const string Id = "pam-suokki-capture-4242-777";

    private static byte[] Bytes(JsonElement data) => Encoding.UTF8.GetBytes(data.GetRawText());

    private static string Refusal(byte[] content, string kind) =>
        Assert.Throws<RecordException>(() => CaptureRecord.Parse(content, Id, kind)).Message;

    [Theory]
    [InlineData("live")]
    [InlineData("previous")]
    public void A_file_is_read_and_written_as_the_reference_does(string kind)
    {
        var file = Golden(Corpus, "records").GetProperty(kind);
        var record = CaptureRecord.Parse(Bytes(file), Id, kind);
        Assert.Equal(["older", "old"], record.Scrollback);
        Assert.Empty(record.IgnoredKeys);
        Assert.True(JsonNode.DeepEquals(JsonNode.Parse(file.GetRawText()), JsonNode.Parse(record.ToJson())));
        Assert.Empty(JsonNode.Parse(record.ToJson(withScrollback: false))!["scrollback"]!.AsArray());
    }

    [Fact]
    public void What_no_server_would_have_written_is_refused_in_the_words_of_the_reference()
    {
        foreach (var row in Rows(Corpus, "refusals", 56))
        {
            Assert.Equal((Text(row, "name"), Text(row, "error")), (Text(row, "name"), Refusal(Bytes(row.GetProperty("data")), Text(row, "kind")!)));
        }

        foreach (var row in Rows(Corpus, "bad_files", 6))
        {
            Assert.Equal((Text(row, "name"), Text(row, "error")), (Text(row, "name"), Refusal(row.GetProperty("content_b64").GetBytesFromBase64(), "live")));
        }

        // Half a character, a creation time that is none.
        var live = Golden(Corpus, "records").GetProperty("live").GetRawText();
        Assert.Equal("bad recording instance", Refusal(Encoding.UTF8.GetBytes(live.Replace("\"0123456789abcdef0123456789abcdef\"", "\"\\ud800\"", StringComparison.Ordinal)), "live"));
    }

    [Fact]
    public void A_file_of_an_older_or_a_newer_server_is_read()
    {
        foreach (var row in Rows(Corpus, "accepted", 4))
        {
            var record = CaptureRecord.Parse(Bytes(row.GetProperty("data")), Id, "live");
            var expected = JsonNode.Parse(row.GetProperty("session").GetRawText())!;
            var read = JsonNode.Parse(record.ToJson())!["session"]!;
            Assert.True(JsonNode.DeepEquals(expected, read), $"{Text(row, "name")}: {read}");
            Assert.Equal(row.GetProperty("ignored_keys").EnumerateArray().Select(key => key.GetString()), record.IgnoredKeys);
        }
    }

    [Fact]
    public void Only_the_id_of_a_captured_login_names_one()
    {
        Assert.Equal((4242, 777), CaptureRecord.LoginOf(Id));
        Assert.Equal(("suokki", "a-capture-1-2"), (CaptureRecord.PamUser(Id), CaptureRecord.PamUser("pam-a-capture-1-2-capture-3-4")));
        foreach (var other in new[]
        {
            "pam-suokki-4242", "pam-suokki-capture-4242-777\n", "pam-ä-capture-1-2", "pam--capture-1-",
            "pam-a-capture-9223372036854775808-1", "pam-a-capture-1-9223372036854775808", $"pam-{new string('a', 185)}-capture-1-2",
        })
        {
            Assert.Null(CaptureRecord.LoginOf(other));
        }

        Assert.NotNull(CaptureRecord.LoginOf($"pam-{new string('a', 184)}-capture-1-2"));
        Assert.Null(CaptureRecord.PamUser("s1"));
        var unnamed = new CaptureRecord { Definition = new() { SessionId = "s1" }, RecordingInstance = "i" };
        Assert.Equal("not a PAM capture session: s1", Assert.Throws<RecordException>(() => unnamed.ToJson()).Message);
    }
}
