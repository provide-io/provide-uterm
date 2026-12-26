//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.Http.Headers;
using System.Net.Sockets;
using System.Text;
using System.Text.Json;
using Provide.Uterm.Server;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

/// <summary>How long the body of a request may be, testdata/jsonnesting_golden.json § lengths.</summary>
public sealed class RequestBodyLimitTests
{
    private const string Corpus = "jsonnesting_golden.json";

    private static Task<C100Server> StartAsync() => C100Server.StartAsync(new()
    {
        Configure = config => config.Sessions[^1] = new SessionDefinition { SessionId = "s1", ConnectorType = "shell", AutoStart = false, Owner = "admin" },
    });

    /// <summary>A body whose length nobody knows beforehand.</summary>
    private sealed class Chunks(byte[] body) : HttpContent
    {
        protected override Task SerializeToStreamAsync(Stream stream, System.Net.TransportContext? context) => stream.WriteAsync(body).AsTask();

        protected override bool TryComputeLength(out long length)
        {
            length = 0;
            return false;
        }
    }

    [Fact]
    public async Task A_body_that_is_too_long_is_refused_before_anything_else_is_looked_at()
    {
        Assert.Equal(RequestBodyLimit.MaxBodyBytes, Golden(Corpus, "max_body_bytes").GetInt32());
        await using var server = await StartAsync();
        foreach (var row in Rows(Corpus, "lengths", 28).Where(row => Text(row, "app") == "server"))
        {
            var (before, after, declared) = (Text(row, "before")!, Text(row, "after")!, row.GetProperty("declared").GetBoolean());
            var body = Encoding.UTF8.GetBytes(before + new string('a', row.GetProperty("bytes").GetInt32() - before.Length - after.Length) + after);
            using HttpContent content = declared ? new ByteArrayContent(body) : new Chunks(body);
            content.Headers.ContentType = new MediaTypeHeaderValue("application/json");
            using var http = server.Http(row.GetProperty("who").ValueKind == JsonValueKind.Null ? null : server.AdminToken);
            using var request = new HttpRequestMessage(new HttpMethod(Text(row, "method")!), Text(row, "path")) { Content = content };
            using var answer = await http.SendAsync(request);
            var asked = $"{Text(row, "who")} {Text(row, "method")} {Text(row, "path")} {body.Length} {declared}";
            Assert.Equal((asked, row.GetProperty("status").GetInt32()), (asked, (int)answer.StatusCode));
            if (row.TryGetProperty("answer", out var expected))
            {
                Assert.True(JsonElement.DeepEquals(expected, await C100Server.ReadJsonAsync(answer)));
            }
        }
    }

    /// <summary>The answer is there to be read as soon as the length is known, and the connection ends.</summary>
    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task Whoever_says_that_more_comes_is_not_waited_for(bool leaves)
    {
        await using var server = await StartAsync();
        var url = new Uri(server.BaseUrl);
        using var client = new TcpClient(url.Host, url.Port);
        var stream = client.GetStream();
        await stream.WriteAsync(Encoding.ASCII.GetBytes(
            $"POST /api/connect HTTP/1.1\r\nHost: {url.Authority}\r\nContent-Length: {RequestBodyLimit.MaxBodyBytes + 1}\r\n\r\n{{"));
        var buffer = new byte[4096];
        var got = "";
        while (!got.EndsWith('}'))
        {
            var read = await stream.ReadAsync(buffer).AsTask().WaitAsync(TimeSpan.FromSeconds(10));
            Assert.NotEqual(0, read);
            got += Encoding.UTF8.GetString(buffer, 0, read);
        }

        Assert.StartsWith("HTTP/1.1 413 ", got, StringComparison.Ordinal);
        Assert.Contains("Connection: close", got, StringComparison.OrdinalIgnoreCase);
        if (leaves) client.Client.Shutdown(SocketShutdown.Send);
        try
        {
            Assert.Equal(0, await stream.ReadAsync(buffer).AsTask().WaitAsync(TimeSpan.FromSeconds(10)));
        }
        catch (IOException error) when (leaves && error.InnerException is SocketException { SocketErrorCode: SocketError.ConnectionReset })
        {
            // The web server may reset a connection whose request was broken off. The answer has been read by then.
        }
    }
}
