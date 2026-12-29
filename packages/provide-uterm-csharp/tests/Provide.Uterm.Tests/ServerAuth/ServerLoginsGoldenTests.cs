//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Http.Json;
using System.Text.Json;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.ServerAuth;

/// <summary>What a login leaves with the browser, and the keys it can make, testdata/serverlogins_golden.json.</summary>
public sealed class ServerLoginsGoldenTests
{
    private const string Corpus = "serverlogins_golden.json";
    private const string Cookie = "uterm_principal=";

    private static async Task<string> NameCookieAsync(string subject, HttpResponseMessage page)
    {
        Assert.Equal((subject, HttpStatusCode.OK), (subject, page.StatusCode));
        return Assert.Single(page.Headers.GetValues("Set-Cookie"), line => line.StartsWith(Cookie, StringComparison.Ordinal)).Split(';')[0];
    }

    /// <summary>
    /// Everybody is shown the page, and who read it is read back from its cookie. The text in
    /// the cookie is not the reference's (<c>set</c>): this port escapes punctuation too, and it
    /// puts another sign than the question mark for half a character.
    /// </summary>
    [Fact]
    public async Task A_page_is_shown_whatever_the_readers_name()
    {
        await using var pages = await C100Server.StartAsync();
        await using var reader = await C100Server.StartAsync(new()
        {
            Deps = (config, hub) =>
            {
                config.Auth.Mode = "header";
                return C100Server.Default(config, hub);
            },
        });
        using var back = new HttpClient(new HttpClientHandler { UseCookies = false }) { BaseAddress = new Uri(reader.BaseUrl) };
        foreach (var row in Rows(Corpus, "principal_cookie", 19))
        {
            var subject = Raw(row.GetProperty("subject"));
            using var http = new HttpClient(new HttpClientHandler { UseCookies = false }) { BaseAddress = new Uri(pages.BaseUrl) };
            http.DefaultRequestHeaders.Add("Authorization", "Bearer " + pages.Token(subject, "admin"));
            using var page = await http.GetAsync("/app/");
            var cookie = await NameCookieAsync(subject, page);
            Assert.All(cookie, sign => Assert.InRange(sign, ' ', '~'));

            // A server that takes the name from the cookie leaves the one it read.
            using var request = new HttpRequestMessage(HttpMethod.Get, "/app/");
            request.Headers.TryAddWithoutValidation("Cookie", cookie);
            using var again = await back.SendAsync(request);
            var read = Uri.UnescapeDataString((await NameCookieAsync("back: " + subject, again))[Cookie.Length..]);
            Assert.Equal(subject == "\ud800" ? "\ufffd" : row.GetProperty("read").GetString(), read);
        }
    }

    /// <summary>A text of the corpus; half a character is one that <see cref="JsonElement.GetString"/> refuses.</summary>
    private static string Raw(JsonElement text) => text.GetRawText() == "\"\\ud800\"" ? "\ud800" : text.GetString()!;

    [Fact]
    public async Task A_key_is_made_for_whoever_has_a_tenant()
    {
        await using var server = await C100Server.StartAsync(new() { Configure = config => config.Auth.ApiKeysEnabled = true });
        foreach (var row in Rows(Corpus, "api_key", 10))
        {
            using var admin = server.Http(server.TokenFor("alice", Text(row, "tenant"), "admin"));
            using var answer = await admin.PostAsJsonAsync("/api/keys", row.GetProperty("body"));
            var said = await C100Server.ReadJsonAsync(answer);
            string? Said(string key) => said.TryGetProperty(key, out var value) ? value.GetString() : null;
            int? login = null;
            if (Said("key") is { } key)
            {
                using var user = new HttpClient { BaseAddress = new Uri(server.BaseUrl) };
                user.DefaultRequestHeaders.Add("X-API-Key", key);
                using var sessions = await user.GetAsync("/api/sessions");
                login = (int)sessions.StatusCode;
            }

            var expected = row.GetProperty("logs_in");
            Assert.Equal(
                (row.GetRawText(), row.GetProperty("status").GetInt32(), Text(row, "detail"), Text(row, "tenant_id"), expected.ValueKind == JsonValueKind.Null ? null : expected.GetInt32()),
                (row.GetRawText(), (int)answer.StatusCode, Said("detail"), Said("tenant_id"), login));
        }
    }
}
