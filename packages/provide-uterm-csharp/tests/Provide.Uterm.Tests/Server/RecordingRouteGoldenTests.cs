//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.Http.Headers;
using System.Text.Json;
using Provide.Uterm.Recording;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// The routes of a recording against testdata/serverrecording_golden.json, a copy of the
/// TypeScript corpus that gen_serverrecording_golden.py records from Python.
/// </summary>
public sealed class RecordingRouteGoldenTests
{
    private const string Corpus = "serverrecording_golden.json";

    [Fact]
    public async Task A_recording_is_read_as_from_the_reference()
    {
        var directory = Directory.CreateTempSubdirectory("uterm-rec-golden-");
        try
        {
            // The reference measures the exact UTF-8 bytes of LF-terminated records.
            var lines = Golden(Corpus, "fixture").EnumerateArray().Select(line => line.GetString()!);
            await File.WriteAllTextAsync(Path.Combine(directory.FullName, "recorded.jsonl"), string.Join("\n", lines) + "\n");
            await using var s = await C100Server.StartAsync(new()
            {
                Configure = config =>
                {
                    config.Recording.Directory = directory.FullName;
                    config.Sessions =
                    [
                        new SessionDefinition { SessionId = "recorded", ConnectorType = "shell", AutoStart = false, RecordingEnabled = true },
                        new SessionDefinition { SessionId = "unrecorded", ConnectorType = "shell", AutoStart = false, RecordingEnabled = false },
                    ];
                },
                Deps = (config, hub) => C100Server.Default(config, hub, recording: new LocalFileStore(directory.FullName)),
            });
            var tokens = new Dictionary<string, string?>
            {
                ["token"] = s.AdminToken,
                ["viewer"] = s.Token("viewer", "viewer"),
                ["no_recording"] = s.TokenWith("admin", null, ["admin"], scopes: "session.read"),
                ["none"] = null,
            };
            var wrong = new List<string>();
            // The file itself is served by ASP.NET Core, and what may name a session is for the test of the routes.
            foreach (var probe in Rows(Corpus, "probes", 72).Where(one =>
                Text(one, "id") is var id && !new[] { "download", "malformed_id", "unicode_id" }.Any(what => id!.Contains(what, StringComparison.Ordinal))))
            {
                using var http = new HttpClient { BaseAddress = new Uri(s.BaseUrl) };
                if (tokens[Text(probe, "auth")!] is { } token) http.DefaultRequestHeaders.Authorization = new AuthenticationHeaderValue("Bearer", token);
                var (status, body) = await SendAsync(http, Text(probe, "method")!, Text(probe, "path")!);
                if (status != probe.GetProperty("status").GetInt32() || !IsSame(probe.GetProperty("body"), body))
                {
                    wrong.Add($"{Text(probe, "id")}: {status} {body}, not {probe.GetProperty("status")} {probe.GetProperty("body")}");
                }
            }

            Assert.True(wrong.Count == 0, string.Join('\n', wrong));
        }
        finally
        {
            directory.Delete(recursive: true);
        }
    }

    /// <summary>The same but for what differs from run to run, and for what a list of errors says of the framework.</summary>
    private static bool IsSame(JsonElement expected, JsonElement actual)
    {
        if (expected.ValueKind != JsonValueKind.Object) return JsonElement.DeepEquals(expected, actual);
        return expected.EnumerateObject().All(field =>
            actual.TryGetProperty(field.Name, out var found)
            && (field.Value.ValueKind == JsonValueKind.Array
                || (field.Value.ValueKind == JsonValueKind.String && field.Value.GetString() == "<volatile>")
                || JsonElement.DeepEquals(field.Value, found)));
    }
}
