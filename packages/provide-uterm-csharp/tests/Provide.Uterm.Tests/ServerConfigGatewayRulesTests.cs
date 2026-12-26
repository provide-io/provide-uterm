//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.ServerConfig;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests;

/// <summary>The names and keys that <c>auth.gateways</c> takes, as the reference recorded them.</summary>
public sealed class ServerConfigGatewayRulesTests
{
    private const string Corpus = "gatewaypass_golden.json";

    [Fact]
    public void A_gateway_is_named_as_the_reference_allows()
    {
        foreach (var row in Rows(Corpus, "gateway_ids", 15))
        {
            var id = Text(row, "id")!;
            Assert.Equal((id, row.GetProperty("valid").GetBoolean()), (id, GatewayRules.IsGatewayId(id)));
        }
    }

    [Fact]
    public void A_gateway_has_a_P256_key()
    {
        foreach (var row in Rows(Corpus, "public_keys", 10))
        {
            var refused = Record.Exception(() => GatewayRules.LoadKey(Text(row, "pem")!));
            Assert.Equal((Text(row, "name"), Text(row, "error")), (Text(row, "name"), refused?.Message));
        }
    }
}
