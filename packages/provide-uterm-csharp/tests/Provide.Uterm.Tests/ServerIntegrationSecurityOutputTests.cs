//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.Recording;
using Provide.Uterm.Server;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests;

/// <summary>
/// What each way to read a session shows, against testdata/security_output_golden.json,
/// a copy of the TypeScript corpus gen_security_output_golden.py records from Python.
/// </summary>
public sealed class ServerIntegrationSecurityOutputTests
{
    private const string Corpus = "security_output_golden.json";

    [Fact]
    public async Task Every_way_to_read_a_recording_shows_what_was_just_recorded()
    {
        var directory = Directory.CreateTempSubdirectory("uterm-rec-reads-");
        try
        {
            using var store = new LocalFileStore(directory.FullName);
            await using var s = await C100Server.StartAsync(new C100Server.Options
            {
                Configure = cfg =>
                {
                    cfg.Recording.Directory = directory.FullName;
                    var demo = cfg.Sessions.Single(session => session.SessionId == C100Server.Session);
                    demo.RecordingEnabled = true;
                    demo.ConnectorType = "ssh"; // which this server does not start, so nothing else is recorded
                },
                Deps = (cfg, hub) => C100Server.Default(cfg, hub, recording: store),
            });
            using var http = s.Http(s.AdminToken);
            var (annotated, _) = await SendAsync(http, "POST", "/api/sessions/demo/annotate", """{"label":"note"}""");
            Assert.Equal(200, annotated);

            foreach (var row in Rows(Corpus, "recording_reads", 2))
            {
                var read = Text(row, "read")!;
                var url = "/api/sessions/demo/recording/" + read;
                var shown = read == "download"
                    ? (await http.GetStringAsync(url)).TrimEnd('\n').Split('\n').Select(l => JsonDocument.Parse(l).RootElement)
                    : (await SendAsync(http, "GET", url)).Body.EnumerateArray();

                // The recorder writes the "note" of the corpus; this server records an annotation.
                Assert.Equal(
                    (read, string.Join(',', row.GetProperty("events").EnumerateArray().Select(e => e.GetString()))),
                    (read, string.Join(',', shown.Select(e => Text(e, "event") is "annotation" ? "note" : Text(e, "event")))));
            }
        }
        finally
        {
            directory.Delete(recursive: true);
        }
    }
}
