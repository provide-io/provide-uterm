//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using Provide.Uterm.Client;
using Provide.Uterm.Screen;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests;

/// <summary>
/// Which ids the client puts into a path, against testdata/hijackclient_golden.json, a
/// copy of the TypeScript corpus that gen_hijackclient_golden.py records from Python.
/// </summary>
public sealed class HijackClientGoldenTests
{
    private sealed class Paths : HttpMessageHandler
    {
        public List<string> Asked { get; } = [];

        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
        {
            Asked.Add(request.RequestUri!.AbsolutePath);
            return Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent("{}") });
        }
    }

    [Fact]
    public async Task An_id_is_one_segment_of_a_path_or_refused()
    {
        foreach (var row in Rows("hijackclient_golden.json", "ids", 26))
        {
            var id = Text(row, "id")!;
            var paths = new Paths();
            using var http = new HttpClient(paths);
            var client = new HijackClient("http://uterm.test", httpClient: http);
            var refused = await Record.ExceptionAsync(() => client.AcquireAsync(id));
            if (row.GetProperty("ok").GetBoolean())
            {
                Assert.Null(refused);
                Assert.Equal([$"/worker/{Text(row, "value")}/hijack/acquire"], paths.Asked);
            }
            else
            {
                Assert.Equal(Text(row, "error"), Assert.IsType<ArgumentException>(refused).Message);
                Assert.Empty(paths.Asked);
            }
        }
    }

    /// <summary>What a refusal quotes, from testdata/ptyguards_golden.json, the copy of another corpus.</summary>
    [Fact]
    public void Text_is_quoted_as_the_reference_quotes_it()
    {
        foreach (var row in Rows("ptyguards_golden.json", "reprs", 15))
        {
            Assert.Equal(Text(row, "repr"), PyText.PyRepr(Text(row, "value")!));
        }
    }
}
