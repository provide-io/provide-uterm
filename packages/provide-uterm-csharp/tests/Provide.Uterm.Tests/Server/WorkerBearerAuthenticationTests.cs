//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Server;

namespace Provide.Uterm.Tests.Server;

public sealed class WorkerBearerAuthenticationTests
{
    [Theory]
    [InlineData("Bearer secret", "secret", true)]
    [InlineData("Bearer wrong", "secret", false)]
    [InlineData("Bearer prefix-secret", "secret", false)]
    [InlineData("Bearer secret-suffix", "secret", false)]
    [InlineData("Basic secret", "secret", false)]
    [InlineData("bearer secret", "secret", false)]
    [InlineData("Bearer", "secret", false)]
    [InlineData("Bearer   secret  ", "secret", true)]
    [InlineData("Bearer sëcret", "sëcret", true)]
    [InlineData("Bearer sécret", "sëcret", false)]
    public void ValidatesReferenceBearerGrammar(string authorization, string expectedToken, bool expected)
    {
        Assert.Equal(expected, WorkerBearerAuthentication.IsAuthorized(authorization, expectedToken));
    }

    [Fact]
    public void AHubWithoutATokenHasNoWorkerGate() =>
        Assert.True(WorkerBearerAuthentication.IsAuthorized("anything", null));

    [Theory]
    [InlineData("")]
    [InlineData(" \t")]
    public void ABlankConfiguredTokenIsNobodys(string expectedToken)
    {
        Assert.False(WorkerBearerAuthentication.IsAuthorized("Bearer " + expectedToken, expectedToken));
        Assert.False(WorkerBearerAuthentication.IsAuthorized(null, expectedToken));
    }

    [Fact]
    public void ComparisonDigestsAlwaysHaveEqualSha256Length()
    {
        Assert.Equal(32, WorkerBearerAuthentication.DigestToken("").Length);
        Assert.Equal(
            WorkerBearerAuthentication.DigestToken("x").Length,
            WorkerBearerAuthentication.DigestToken(new string('y', 4096)).Length);
    }
}
