//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Hub;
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
        var hub = new TermHub(new TermHubConfig { WorkerToken = expectedToken });
        Assert.Equal(expected, hub.AdmitsWorker(WorkerBearerAuthentication.Presented(authorization)));
    }

    [Fact]
    public void WithoutAHeaderNothingIsPresented() =>
        Assert.Equal("", WorkerBearerAuthentication.Presented(null));

    [Fact]
    public void ComparisonDigestsAlwaysHaveEqualSha256Length()
    {
        Assert.Equal(32, WorkerBearerAuthentication.DigestToken("").Length);
        Assert.Equal(
            WorkerBearerAuthentication.DigestToken("x").Length,
            WorkerBearerAuthentication.DigestToken(new string('y', 4096)).Length);
    }
}
