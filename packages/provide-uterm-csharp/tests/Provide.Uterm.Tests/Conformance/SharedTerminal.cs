//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//


using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using Provide.Uterm.Colors;
using Provide.Uterm.DeckMux;
using Provide.Uterm.Filters;
using Provide.Uterm.Sanitizer;
using Provide.Uterm.Shell;
using Provide.Uterm.Tunnel;

namespace Provide.Uterm.Tests.Conformance;

internal static class CorpusRows
{
    internal static string Root
    {
        get
        {
            for (var dir = new DirectoryInfo(AppContext.BaseDirectory); dir != null; dir = dir.Parent)
                if (File.Exists(Path.Combine(dir.FullName, "Provide.Uterm.sln"))
                    || File.Exists(Path.Combine(dir.FullName, "src", "Provide.Uterm", "Provide.Uterm.csproj")))
                    return dir.FullName;
            throw new DirectoryNotFoundException("C# project root");
        }
    }
    internal static string Shared => Path.GetFullPath(Path.Combine(Root, "..", "provide-uterm-ts", "testdata"));

    public static JsonElement Load(string file)
    {
        using var source = JsonDocument.Parse(File.ReadAllText(Path.Combine(Shared, file)));
        return source.RootElement.Clone();
    }

    public static JsonElement.ArrayEnumerator Rows(this JsonElement json, string key)
    {
        var rows = json.GetProperty(key);
        Assert.True(rows.GetArrayLength() > 0, key);
        return rows.EnumerateArray();
    }

    public static int N(this JsonElement row, string key) => row.GetProperty(key).GetInt32();
    public static string S(this JsonElement row, string key) => row.GetProperty(key).GetString()!;
    public static bool B(this JsonElement row, string key) => row.GetProperty(key).GetBoolean();
    public static byte[] Bytes(this JsonElement row, string key) => [.. row.GetProperty(key).EnumerateArray().Select(v => v.GetByte())];
    public static void Same(this JsonElement row, string key, object? actual)
    {
        var expected = JsonNode.Parse(row.GetProperty(key).GetRawText());
        var result = JsonSerializer.SerializeToNode(actual);
        Assert.True(JsonNode.DeepEquals(expected, result), $"Mismatch in {key}, expected {expected}, got {result}");
    }
}

public sealed class SharedTerminal
{
    [Fact]
    public void Filters()
    {
        var data = CorpusRows.Load("filters_golden.json");
        foreach (var group in new[] { "escape", "iac" })
            foreach (var row in data.Rows(group))
            {
                using var bytes = new MemoryStream(Convert.FromHexString(row.S("stream")));
                if (group == "escape") InputFilters.ConsumeEscape(bytes);
                else InputFilters.ConsumeIac(bytes);
                Assert.Equal(row.N("consumed"), bytes.Position);
                Assert.Equal(row.S("remaining"), Convert.ToHexStringLower(bytes.ToArray().AsSpan((int)bytes.Position)));
            }
    }

    [Fact]
    public void CleanKeys()
    {
        var data = CorpusRows.Load("sanitizer_golden.json");
        foreach (var r in data.Rows("unescape")) Assert.Equal(r.S("out"), KeystrokeSanitizer.UnescapeKeys(r.S("raw")));
        foreach (var r in data.Rows("prepare")) Assert.Equal(r.S("out"), KeystrokeSanitizer.PrepareKeystrokes(r.S("raw"), r.N("max_bytes")));
        foreach (var r in data.Rows("sanitize")) Assert.Equal(r.S("out"), KeystrokeSanitizer.SanitizeKeystrokes(r.S("keys"), r.N("max_bytes")));
    }

    [Fact]
    public void Colors()
    {
        var data = CorpusRows.Load("colors_golden.json");
        foreach (var row in data.Rows("rgb"))
        {
            var (r, g, b) = (row.N("r"), row.N("g"), row.N("b"));
            Assert.Equal(row.N("to16"), Rgb.RgbTo16Index(r, g, b));
            Assert.Equal(row.N("to256"), Rgb.RgbTo256(r, g, b));
        }
        foreach (var r in data.Rows("sgr"))
        {
            Assert.Equal(r.S("mode16"), Sgr.RewriteParams(r.S("params"), ColorMode.Mode16));
            Assert.Equal(r.S("mode256"), Sgr.RewriteParams(r.S("params"), ColorMode.Mode256));
        }
        foreach (var r in data.Rows("text"))
        {
            Assert.Equal(r.S("passthrough"), ColorModes.ApplyColorMode(r.S("text"), ColorMode.Passthrough));
            foreach (var mode in new[] { "16", "256" })
            {
                Assert.Equal(r.S("to" + mode), ColorModes.ApplyColorMode(r.S("text"), mode));
                Assert.Equal(r.S("bytes" + mode), Convert.ToHexStringLower(ColorModes.ApplyColorModeBytes(Encoding.Latin1.GetBytes(r.S("text")), mode)));
            }
        }
    }

    [Fact]
    public void Names()
    {
        var data = CorpusRows.Load("deckmux_names_golden.json");
        foreach (var row in data.Rows("names"))
        {
            Assert.Equal(row.S("name"), IdentityNames.GenerateName(row.S("connection_id")));
            Assert.Equal(row.S("color"), IdentityNames.GenerateColor(row.S("connection_id")));
            Assert.Equal(row.S("initials"), IdentityNames.GenerateInitials(row.S("name")));
        }
        foreach (var row in data.Rows("initials")) Assert.Equal(row.S("initials"), IdentityNames.GenerateInitials(row.S("display")));
    }

    [Fact]
    public void Editing()
    {
        foreach (var row in CorpusRows.Load("line_editor_golden.json").Rows("cases"))
        {
            var output = new StringBuilder();
            var editor = new LineEditor.LineEditor(row.N("max_length"), row.B("password_mode"), s => output.Append(s));
            foreach (var step in row.Rows("steps"))
            {
                output.Clear();
                var (line, done) = editor.ProcessChar(step.S("char").Single());
                Assert.Equal(step.S("line"), done ? line : null);
                Assert.Equal(step.S("buffer"), editor.Buffer());
                Assert.Equal(step.S("emitted"), output.ToString());
            }
        }
    }

    [Fact]
    public void Tokens()
    {
        var data = CorpusRows.Load("tokenhash_golden.json");
        foreach (var row in data.Rows("store_digests"))
            Assert.Equal(row.S("hex"), TunnelTokens.HashToken(row.S("input")));
        foreach (var row in data.Rows("digests"))
            if (row.S("input").Length > 0) Assert.Equal(row.S("hex"), TunnelTokens.HashToken(row.S("input")));
        foreach (var row in data.Rows("verifications"))
            Assert.Equal(row.B("result"), TunnelTokens.VerifyToken(row.S("plain"), row.S("stored")));
    }

    [Fact]
    public void Shell()
    {
        var data = CorpusRows.Load("shelloutput_golden.json");
        Assert.Equal(data.S("prompt"), ShellOutput.Prompt);
        Assert.Equal(data.S("clear_screen"), ShellOutput.ClearScreen);
        foreach (var row in data.Rows("messages"))
        {
            var text = row.S("text");
            Assert.Equal(row.S("heading"), ShellOutput.Heading(text));
            Assert.Equal(row.S("error"), ShellOutput.ErrorMsg(text));
            Assert.Equal(row.S("success"), ShellOutput.SuccessMsg(text));
            Assert.Equal(row.S("info"), ShellOutput.InfoMsg(text));
        }
        foreach (var r in data.Rows("kv")) Assert.Equal(r.S("line"), ShellOutput.FmtKv(r.S("key"), r.S("value"), r.N("width")));
        foreach (var r in data.Rows("tables")) Assert.Equal(r.S("table"), ShellOutput.FmtTable(
            r.GetProperty("rows").Deserialize<string[][]>()!, r.GetProperty("headers").Deserialize<string[]>()));
    }

    [Fact]
    public void Versions()
    {
        var data = CorpusRows.Load("contracts_golden.json");
        Assert.Equal(data.N("current_protocol_version"), Bridge.ProtocolContracts.CurrentProtocolVersion);
        foreach (var r in data.Rows("negotiations"))
        {
            var (version, ok) = Bridge.ProtocolContracts.NegotiateProtocolVersion(r.N("client_min"), r.N("client_max"));
            Assert.Equal(r.GetProperty("selected").Deserialize<int?>(), ok ? version : null);
        }
    }

    [Fact]
    public void Negotiate()
    {
        var data = CorpusRows.Load("channels_golden.json");
        foreach (var row in data.Rows("negotiate"))
        {
            var channels = Channels.Negotiated.Create(row.GetProperty("supported").Deserialize<Dictionary<string, int>>()!);
            var hello = new Channels.Hello { Channels = row.GetProperty("requested").Deserialize<Dictionary<string, int>>()! };
            row.Same("ack", channels.HandleHello(hello));
            row.Same("granted", channels.Granted());
            row.Same("exported", channels.ExportGrants());
        }
        foreach (var row in data.Rows("parse")) row.Same("channels", Channels.Negotiated.ParseChannelHello(row.S("raw"))?.Channels);
    }

    [Fact]
    public void EmbeddedTelnet()
    {
        var data = CorpusRows.Load("embedtypes_golden.json");
        var client = new Provide.Uterm.Embed.DefaultTelnetPolicy();
        foreach (var row in data.Rows("options"))
            Assert.Equal(row.Bytes("reply"), client.OnOption((byte)row.N("command"), (byte)row.N("option")).ToArray());
        foreach (var row in data.Rows("subnegotiations"))
            Assert.Equal(row.Bytes("reply"), client.OnSubnegotiation((byte)row.N("option"), row.Bytes("body")).ToArray());
    }
}
