//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections;
using Tomlyn.Model;

namespace Provide.Uterm.ServerConfig;

/// <summary>A setting that asks for something this server does not do.</summary>
/// <param name="Name">As an operator writes it.</param>
/// <param name="Setting">What the server does instead.</param>
/// <param name="SessionId">The session it was set on, for a setting of one.</param>
internal sealed record UnservedSetting(string Name, Setting Setting, string? SessionId);

/// <summary>
/// Holds a configuration file to <see cref="SettingTable"/>: every key is one it
/// lists, and every value the kind it says. What is wrong is said by the setting's
/// name and never by its value, half of them being credentials.
/// </summary>
internal static class SettingReader
{
    /// <summary>
    /// Check <paramref name="root"/>, and leave in it each value as its kind.
    /// Returns the settings that differ from their defaults and have no effect.
    /// </summary>
    /// <exception cref="ArgumentException">It holds a key nobody knows, or a value its key does not take.</exception>
    public static List<UnservedSetting> Read(TomlTable root)
    {
        // The larger mistake first: a section nobody knows, then a key in one, then a value.
        RefuseUnknown(root, SettingTable.TopLevel, "");
        var tables = new List<(string Section, string Path, TomlTable Table)>();
        foreach (var section in SettingTable.Sections.Keys.Where(root.ContainsKey))
        {
            tables.AddRange(TablesOf(section, root[section]).Select(entry => (section, entry.Path, entry.Table)));
        }

        foreach (var (section, path, table) in tables)
        {
            if (section != SettingTable.Sessions) RefuseUnknown(table, SettingTable.Sections[section].Settings, path + ".");
        }

        var unserved = ReadValues(root, SettingTable.TopLevel, "", "");
        foreach (var (section, path, table) in tables)
        {
            unserved.AddRange(ReadValues(table, SettingTable.Sections[section].Settings, section + ".", path + "."));
            SettingTable.Sections[section].Rule?.Invoke(table);
        }

        return unserved;
    }

    /// <summary>The tables of a section: itself, or its entries where it is a list of them.</summary>
    private static IEnumerable<(string Path, TomlTable Table)> TablesOf(string section, object? value)
    {
        if (!SettingTable.Sections[section].Many) return [(section, AsTable(section, value))];
        // [[sessions]], or sessions = [{...}], which is the same.
        if (value is not (TomlTableArray or TomlArray)) throw new ArgumentException($"{section}: Input should be a valid list");
        return ((IEnumerable)value).Cast<object?>().Select((entry, index) =>
        {
            var path = $"{section}.{index}";
            return (path, AsTable(path, entry));
        });

        TomlTable AsTable(string path, object? held) => held as TomlTable
            ?? throw new ArgumentException($"{path}: Input should be a valid dictionary or instance of {SettingTable.Sections[section].Model}");
    }

    private static void RefuseUnknown(TomlTable table, IReadOnlyDictionary<string, Setting> known, string path)
    {
        foreach (var key in table.Keys)
        {
            var isSection = path.Length == 0 && SettingTable.Sections.ContainsKey(key);
            if (!known.ContainsKey(key) && !isSection) throw new ArgumentException($"{path}{key}: Extra inputs are not permitted");
        }
    }

    private static List<UnservedSetting> ReadValues(
        TomlTable table, IReadOnlyDictionary<string, Setting> settings, string prefix, string path)
    {
        var unserved = new List<UnservedSetting>();
        foreach (var (key, setting) in settings)
        {
            if (!table.TryGetValue(key, out var written)) continue;
            var (problem, value) = setting.Kind.Read(written);
            problem ??= setting.Check?.Invoke(value!);
            // A rule of the reference's own names its setting.
            if (problem is not null) throw new ArgumentException(problem.StartsWith(prefix + key, StringComparison.Ordinal) ? problem : $"{path}{key}: {problem}");
            table[key] = value!;
            if (setting.Asks(value!))
            {
                unserved.Add(new(prefix + key, setting, table.TryGetValue("session_id", out var id) ? id as string : null));
            }
        }

        return unserved;
    }
}
