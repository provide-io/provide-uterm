//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Http.Json;
using System.Text.Json;
using Provide.Uterm.Tests.Coverage100;
using Xunit;

namespace Provide.Uterm.Tests.Server;

/// <summary>What quick connect and a profile's connect make of what they are asked, and what they answer.</summary>
public sealed class QuickConnectAnswerTests
{
    /// <summary>
    /// The connect page goes where <c>url</c> says, and reads the session from the
    /// answer itself: the reference answers with the status, not with one inside.
    /// </summary>
    private static async Task<JsonElement> SessionOf(HttpClient http, HttpResponseMessage response)
    {
        Assert.Equal(HttpStatusCode.OK, response.StatusCode);
        var answer = await C100Server.ReadJsonAsync(response);
        var id = answer.GetProperty("session_id").GetString();
        Assert.StartsWith("connect-", id, StringComparison.Ordinal);
        Assert.Equal("/app/session/" + id, answer.GetProperty("url").GetString());
        var status = await http.GetFromJsonAsync<JsonElement>("/api/sessions/" + id);
        foreach (var field in status.EnumerateObject())
        {
            Assert.True(JsonElement.DeepEquals(field.Value, answer.GetProperty(field.Name)), field.Name);
        }

        Assert.Equal("private", status.GetProperty("visibility").GetString());
        Assert.Equal("admin", status.GetProperty("owner").GetString());
        Assert.True(status.GetProperty("connected").GetBoolean());
        return status;
    }

    [Fact]
    public async Task Quick_connect_takes_the_settings_of_the_form()
    {
        await using var s = await C100Server.StartAsync();
        using var http = s.Http(s.AdminToken);
        var plain = await SessionOf(http, await http.PostAsync("/api/connect", C100Server.Json(new { connector_type = "shell" })));
        Assert.Equal("open", plain.GetProperty("input_mode").GetString());
        Assert.False(plain.GetProperty("recording_enabled").GetBoolean());

        var asked = await SessionOf(http, await http.PostAsync("/api/connect", C100Server.Json(new
        {
            connector_type = "shell", display_name = "Mine", input_mode = "hijack", tags = new[] { "a" }, recording_enabled = true,
        })));
        Assert.Equal("Mine", asked.GetProperty("display_name").GetString());
        Assert.Equal("hijack", asked.GetProperty("input_mode").GetString());
        Assert.Equal("""["a"]""", asked.GetProperty("tags").GetRawText());
        Assert.True(asked.GetProperty("recording_enabled").GetBoolean());

        var refused = await http.PostAsync("/api/connect", C100Server.Json(new { connector_type = "shell", input_mode = "shared" }));
        Assert.Equal(HttpStatusCode.UnprocessableEntity, refused.StatusCode);
    }

    [Fact]
    public async Task A_profile_connects_with_its_own_settings()
    {
        await using var s = await C100Server.StartAsync();
        using var http = s.Http(s.AdminToken);
        var profile = await C100Server.ReadJsonAsync(await http.PostAsync("/api/profiles", C100Server.Json(new
        {
            name = "Box", connector_type = "shell", input_mode = "hijack", tags = new[] { "b" },
            recording_enabled = true, visibility = "shared",
        })));
        var id = profile.GetProperty("profile_id").GetString();
        var status = await SessionOf(http, await http.PostAsync($"/api/profiles/{id}/connect", C100Server.Json(new { })));
        Assert.Equal("Box", status.GetProperty("display_name").GetString());
        Assert.Equal("hijack", status.GetProperty("input_mode").GetString());
        Assert.Equal("""["b"]""", status.GetProperty("tags").GetRawText());
        Assert.True(status.GetProperty("recording_enabled").GetBoolean());
    }
}
