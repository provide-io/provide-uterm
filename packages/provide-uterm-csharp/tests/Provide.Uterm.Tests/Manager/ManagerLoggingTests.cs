// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

using System.Text.Json;
using Provide.Uterm.Manager;

namespace Provide.Uterm.Tests.Manager;

public sealed class ManagerLoggingTests
{
    [Fact]
    public async Task Standalone_levels_are_validated_before_listening()
    {
        const string name = "manager_log_levels.json";
        var directory = new DirectoryInfo(AppContext.BaseDirectory);
        while (!File.Exists(Path.Combine(directory.FullName, "spec", name)))
            directory = directory.Parent ?? throw new FileNotFoundException(name);
        using var fixture = JsonDocument.Parse(await File.ReadAllTextAsync(Path.Combine(directory.FullName, "spec", name)));
        foreach (var row in fixture.RootElement.GetProperty("invalid_log_levels").EnumerateArray())
        {
            using var errors = new StringWriter();
            string[] args = row.GetString() is string value
                ? ["--once", "--port", "0", "--log-level", value]
                : ["--once", "--port", "0", "--log-level"];
            Assert.Equal(2, await ManagerProgram.RunAsync(args, _ => null, errors));
            Assert.Contains("--log-level", errors.ToString());
        }
        foreach (var row in fixture.RootElement.GetProperty("log_levels").EnumerateArray())
        {
            var value = row.GetProperty("value").GetString()!;
            string? selected = null;
            Assert.Equal(0, await ManagerProgram.RunAsync(["--once", "--port", "0", "--log-level", value],
                _ => null, TextWriter.Null, level => selected = level));
            Assert.Equal(row.GetProperty("level").GetString(), selected);
        }
    }
}
