//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.ServerConfig;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests;

/// <summary>
/// Which values a setting takes, and as what, against testdata/configloader_golden.json,
/// a copy of the TypeScript corpus that gen_configloader_golden.py records from Python.
/// </summary>
public sealed class ServerConfigFieldValueTests
{
    [Fact]
    public void A_setting_takes_what_the_reference_takes()
    {
        var wrong = new List<string>();
        foreach (var row in Rows("configloader_golden.json", "field_values", 302))
        {
            var (section, field) = (Text(row, "section")!, Text(row, "field")!);
            var (accepted, becomes) = Read(section, field, row.GetProperty("value"));
            // The reference knows a session's kinds only once its connectors are loaded; this port always does.
            if ((section, field, row.GetProperty("value").ToString(), accepted) == ("sessions", "connector_type", "x", false)) continue;
            var same = accepted == row.GetProperty("accepted").GetBoolean()
                && (becomes is not { } read || Same(row.GetProperty("becomes"), read)
                    || (field == "directory" && read.GetString() == Path.GetFullPath(Text(row, "becomes")!, Path.GetTempPath())));
            if (!same) wrong.Add($"{section}.{field} = {row.GetProperty("value").GetRawText()}: {accepted} {becomes}, want {row.GetProperty("becomes")}");
        }

        Assert.True(wrong.Count == 0, string.Join('\n', wrong));
    }

    private static (bool Accepted, JsonElement? Becomes) Read(string section, string field, JsonElement value)
    {
        var path = Path.GetTempFileName();
        try
        {
            File.WriteAllText(path, section == "sessions"
                ? $"[[sessions]]\n{(field == "session_id" ? "" : "session_id = \"s1\"\n")}{field} = {Toml(value)}\n"
                : $"[{section}]\n{field} = {Toml(value)}\n");
            var config = ConfigLoader.Load(path);
            object? holder = section == "sessions" ? config.Sessions.Single() : config.GetType().GetProperty(Pascal(section))?.GetValue(config);
            var read = holder?.GetType().GetProperty(Pascal(field))?.GetValue(holder);
            return (true, read is null ? null : JsonSerializer.SerializeToElement(read));
        }
        catch (ArgumentException)
        {
            return (false, null);
        }
        finally
        {
            File.Delete(path);
        }
    }

    private static string Pascal(string name) => string.Concat(name.Split('_').Select(word => char.ToUpperInvariant(word[0]) + word[1..]));

    private static string Toml(JsonElement value) => value.ValueKind == JsonValueKind.Object
        ? "{" + string.Join(", ", value.EnumerateObject().Select(pair => $"{pair.Name} = {Toml(pair.Value)}")) + "}"
        : value.GetRawText();

    private static bool Same(JsonElement expected, JsonElement read) =>
        expected.ValueKind == JsonValueKind.Number && read.ValueKind == JsonValueKind.Number
            ? expected.GetDouble().Equals(read.GetDouble())
            : JsonElement.DeepEquals(expected, read);
}
