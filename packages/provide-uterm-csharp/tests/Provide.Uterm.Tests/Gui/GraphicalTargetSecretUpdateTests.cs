//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.Http.Json;
using System.Text.Json;
using System.Text.Json.Nodes;
using Provide.Uterm.Server;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.Gui;

/// <summary>
/// An update of a graphical target names every secret that is set, testdata/graphicaltargets_golden.json
/// § updates: no answer shows them, so whoever sends back what they were shown does not know of them.
/// </summary>
public sealed class GraphicalTargetSecretUpdateTests
{
    private static JsonObject With(JsonElement target, JsonElement fields)
    {
        var body = JsonNode.Parse(target.GetRawText())!.AsObject();
        foreach (var field in fields.EnumerateObject()) body[field.Name] = JsonNode.Parse(field.Value.GetRawText());
        return body;
    }

    [Fact]
    public async Task An_update_names_every_secret_that_is_set()
    {
        await using var server = await C100Server.StartAsync();
        using var http = server.Http(server.TokenFor("u1", "acme", "operator"));
        var updates = SecurityCorpus.Golden("graphicaltargets_golden.json", "updates");
        Assert.True(GraphicalTargetScope.TryForTenant("acme", out var scope));
        var target = updates.GetProperty("target");
        var cases = updates.GetProperty("cases").EnumerateArray().ToList();
        Assert.Equal(16, cases.Count);
        foreach (var row in cases)
        {
            using var made = await http.PostAsJsonAsync("/api/graphical-targets", With(target, row.GetProperty("created")));
            var id = (await C100Server.ReadJsonAsync(made)).GetProperty("target_id").GetString()!;
            using var answer = await http.PutAsJsonAsync($"/api/graphical-targets/{id}", With(target, row.GetProperty("body")));
            Assert.Equal((row.GetRawText(), row.GetProperty("status").GetInt32()), (row.GetRawText(), (int)answer.StatusCode));
            var said = await C100Server.ReadJsonAsync(answer);
            JsonElement? detail = said.TryGetProperty("detail", out var why) ? why : null;
            Assert.Equal(JsonSerializer.Serialize(row.GetProperty("detail")), detail is null ? "null" : JsonSerializer.Serialize(detail));
            var held = (await server.Deps.GraphicalTargets.GetAsync(scope, id))!;
            var stored = row.GetProperty("stored");
            Assert.Equal(
                [stored.GetProperty("secret").GetString(), stored.GetProperty("ca_secret_ref").GetString(), stored.GetProperty("client_cert_secret_ref").GetString(), stored.GetProperty("client_key_secret_ref").GetString()],
                new[] { held.Secret, held.CaSecretRef, held.ClientCertSecretRef, held.ClientKeySecretRef });
        }
    }
}
