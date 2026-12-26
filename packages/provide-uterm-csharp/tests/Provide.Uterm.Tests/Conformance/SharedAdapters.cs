//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Detection;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Tests.Conformance;

public sealed class SharedAdapters
{
    [Fact]
    public void Mcp_socket_requires_an_operator()
    {
        // mcpauth supplies resolved roles, whereas JWT claims are normalized first.
        var auth = new LocalIdentityProvider(new AuthConfig());
        foreach (var row in CorpusRows.Load("serverauth_golden.json").Rows("roles"))
        {
            var roles = row.GetProperty("input");
            if (roles.ValueKind != JsonValueKind.Array) continue;
            var known = auth.RolesFromClaimList(roles.EnumerateArray()
                .Where(item => item.ValueKind == JsonValueKind.String).Select(item => item.GetString()!));
            row.Same("resolved", known.Sorted());
        }
        foreach (var row in CorpusRows.Load("mcpauth_golden.json").Rows("principals"))
        {
            var roles = new StringSet(row.GetProperty("roles").Deserialize<string[]>()!);
            Assert.Equal(row.GetProperty("meets").B("operator"), UtermServer.MayOpenMcp(roles));
        }
    }

    [Fact]
    public void Field_conversions()
    {
        foreach (var row in CorpusRows.Load("extractor_golden.json").Rows("convert"))
        {
            var actual = PromptFields.Read(row.S("value"), row.S("type"));
            if (!row.B("ok")) Assert.Null(actual);
            else if (row.TryGetProperty("is_infinite", out var positive))
                Assert.Equal(positive.GetBoolean() ? double.PositiveInfinity : double.NegativeInfinity, actual);
            else if (row.TryGetProperty("is_nan", out _)) Assert.Equal(double.NaN, actual);
            else row.Same("value_out", actual);
        }
    }

    [Fact]
    public void Extracted_fields()
    {
        var data = CorpusRows.Load("extractor_golden.json");
        foreach (var row in data.Rows("single"))
        {
            var config = ControlChannelCodec.JsonElementToObject(row.GetProperty("config"));
            var actual = PromptFields.Extract(row.S("screen"), config, false);
            if (row.GetProperty("result").GetRawText().Contains("__float__", StringComparison.Ordinal))
                Assert.Equal(double.PositiveInfinity, actual!["distance"]);
            else row.Same("result", actual);
        }
        foreach (var (row, plain) in data.Rows("extract").Zip(data.Rows("unvalidated")))
        {
            var config = ControlChannelCodec.JsonElementToObject(row.GetProperty("config"));
            Assert.Equal(plain.S("name"), row.S("name"));
            row.Same("result", PromptFields.Extract(row.S("screen"), config));
            plain.Same("result", PromptFields.Extract(row.S("screen"), config, false));
        }
    }
}
