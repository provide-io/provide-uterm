//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//


using Provide.Uterm.Tests.Conformance;
using System.Text.RegularExpressions;

namespace Provide.Uterm.Tests;

/// <summary>A new reference file needs either a replay or a specific reason it does not apply.</summary>
public sealed class SharedCorpusParityInventory
{
    private const string Worker = "Cloudflare Worker or Durable Object only";
    private static readonly Dictionary<string, string> Exclusions = new(StringComparer.Ordinal)
    {
        ["apidispatch"] = Worker, ["cfattach"] = Worker, ["cfconfig"] = Worker, ["cfflow"] = Worker,
        ["cfframes"] = Worker, ["cfguards"] = Worker, ["cfjwtclaims"] = Worker, ["cfjwtverify"] = Worker,
        ["cfkept"] = Worker, ["cfpatterns"] = Worker, ["cfregistry"] = Worker, ["cfresumetoken"] = Worker,
        ["cfshell"] = Worker, ["cfsse"] = Worker, ["cfstore"] = Worker, ["cfwebhookcrypto"] = Worker,
        ["sessionauth"] = Worker, ["sessionfetch"] = Worker, ["sessionio"] = Worker, ["sessionlifecycle"] = Worker,
        ["socketregistry"] = Worker, ["workerroutes"] = Worker, ["wssend"] = Worker,
        ["capture"] = "TerminalCapture is the Python transport's rolling character log. TransportSession exposes AddWatch and emulator snapshots instead.",
        ["chaos"] = "Python's fault-injecting ChaosTransport wrapper. C# uses scripted transports within individual tests.",
        ["detection"] = "Python BufferManager eviction and input-type guessing. Detector accepts caller-supplied snapshots and explicit patterns, tested by detector.",
        ["flow"] = "Python FlowEngine executes named declarative scripts. The C# detector evaluates one snapshot at a time.",
        ["io"] = "Python send_keys adds terminators according to input type. TransportSession.SendAsync sends the supplied string verbatim.",
        ["mcpsessiontools"] = "Session, fan-out and GUI tools of the Python MCP adapter. C# exposes six lease tools, enumerated by mcpwire.",
        ["pydifflib"] = "CPython SequenceMatcher similarity and autojunk. C# has no difflib compatibility helper.",
        ["pyround"] = "CPython round(value, ndigits) decimal rounding. C# palette rounding uses integral Math.Round.",
        ["pystats"] = "CPython statistics.variance with exact intermediate ratios for typing jitter. C# records no typing statistics.",
        ["router_behavioral"] = "Python behavioral keystroke policy, timestamp ring and typing metrics. C# gates input by roles, leases and approval requests.",
        ["saver"] = "Python ScreenSaver writes prompt-labelled text files. C# stores session events and replay logs, tested by recording and replay.",
        ["timeseries"] = "Python TimeseriesManager reads arbitrary JSONL tails and trims game epochs. C# manager serves its own in-memory sample history.",
        ["routebinding"] = "FastAPI handler binding. ASP.NET Core uses its own route registration, exercised by routeaccess.",
        ["sshtransport"] = "Python asyncssh stream and process adapters. The C# gateway uses its own transport.",
        ["telnetserver"] = "Python library listener greeting. Gateway negotiations are replayed by IacNegotiatorTests.",
    };

    [Fact]
    public void Every_shared_corpus_is_named_by_a_test_or_has_a_reason()
    {
        const string suffix = "_golden.json";
        var corpus = Directory.EnumerateFiles(CorpusRows.Shared, "*" + suffix)
            .Select(path => Path.GetFileName(path)[..^suffix.Length]).ToHashSet(StringComparer.Ordinal);
        Assert.True(corpus.Count >= 200);
        var named = new HashSet<string>(StringComparer.Ordinal);
        var matches = new Regex(@"\b([a-z0-9_]+)_golden(?:\.json)?""", RegexOptions.NonBacktracking);
        foreach (var path in Directory.EnumerateFiles(Path.Combine(CorpusRows.Root, "tests"), "*.cs", SearchOption.AllDirectories))
        {
            if (Path.GetFileName(path) == "SharedCorpusTests.cs" || path.Split(Path.DirectorySeparatorChar).Any(p => p is "obj" or "bin")) continue;
            foreach (var line in File.ReadLines(path))
            {
                if (line.TrimStart().StartsWith("//", StringComparison.Ordinal)) continue;
                foreach (Match match in matches.Matches(line)) named.Add(match.Groups[1].Value);
            }
        }
        var missing = corpus.Except(named).Except(Exclusions.Keys).Order(StringComparer.Ordinal);
        Assert.True(!missing.Any(), "No replay or reason for " + string.Join(", ", missing));
        Assert.Empty(Exclusions.Keys.Except(corpus));
        Assert.Empty(Exclusions.Keys.Intersect(named));
        Assert.All(Exclusions.Values, reason => Assert.False(string.IsNullOrWhiteSpace(reason)));
    }
}
