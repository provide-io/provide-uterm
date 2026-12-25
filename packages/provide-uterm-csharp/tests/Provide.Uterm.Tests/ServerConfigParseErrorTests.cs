//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Tests;

/// <summary>
/// What a configuration that cannot be read says about itself. Its text ends up in a log,
/// so it names the place and never the value, which may be a credential.
/// </summary>
public sealed class ServerConfigParseErrorTests
{
    private const string Secret = "hunter2"; // pragma: allowlist secret

    public static TheoryData<string> Broken => new()
    {
        // On the line of the secret.
        "[auth]\nworker_bearer_token = \"hunter2",
        "[auth]\nworker_bearer_token = \"hunter2\nmode = \"jwt\"",
        "[auth]\nworker_bearer_token = hunter2",
        "[auth]\nworker_bearer_token = 'hunter2",
        "[auth]\nworker_bearer_token = \"hunter2\" x",
        "[auth]\nworker_bearer_token = \"x\" hunter2",
        "[auth]\nworker_bearer_token = \"\\q hunter2\"",
        "[auth]\nworker_bearer_token = \"hunter2\\q\"",
        "[auth]\nworker_bearer_token \"hunter2\"",
        "[auth]\nworker_bearer_token : \"hunter2\"",
        "[auth]\nworker_bearer_token = \"\"\"hunter2",
        "[auth]\nworker_bearer_token = [\"hunter2\"",
        "[auth]\nworker_bearer_token = { hunter2 }",
        "[auth]\n\"hunter2",
        "[auth]\nhunter2",
        // Before it, and after it.
        "[auth\nworker_bearer_token = \"hunter2\"",
        "[auth]\nmode = \nworker_bearer_token = \"hunter2\"",
        "[auth]\nmode = \"jwt\nworker_bearer_token = \"hunter2\"",
        "[auth]\nworker_bearer_token = \"hunter2\"\nmode = ",
        "[auth]\nworker_bearer_token = \"hunter2\"\n]",
        // Written twice.
        "[auth]\nworker_bearer_token = \"hunter2\"\nworker_bearer_token = \"hunter2\"",
        "[auth]\nworker_bearer_token = \"hunter2\"\n[auth.worker_bearer_token]\nx = 1",
        "[auth]\nworker_bearer_token = \"hunter2\"\n[auth]\nmode = \"jwt\"",
    };

    private static Exception Refusal(string toml)
    {
        var path = Path.Combine(Path.GetTempPath(), "uterm-broken-" + Guid.NewGuid().ToString("N") + ".toml");
        File.WriteAllText(path, toml);
        try
        {
            return Assert.ThrowsAny<Exception>(() => ConfigLoader.Load(path));
        }
        finally
        {
            File.Delete(path);
        }
    }

    [Theory]
    [MemberData(nameof(Broken))]
    public void A_syntax_error_names_its_place_and_no_value(string toml)
    {
        var refusal = Refusal(toml);
        // The whole exception, since a crash writes it with the one it wraps.
        Assert.DoesNotContain(Secret, refusal.ToString(), StringComparison.Ordinal);
        Assert.IsType<ArgumentException>(refusal);
        Assert.Matches(@"line \d+, column \d+", refusal.Message);
    }
}
