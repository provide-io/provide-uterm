//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections;
using Provide.Uterm.Connectors;
using Provide.Uterm.Hub;
using Provide.Uterm.Screen;

namespace Provide.Uterm.Pty;

/// <summary>A local program chosen by the server administrator. No shell or PATH lookup.</summary>
internal sealed class ProgramConfig
{
    internal string Command { get; }
    internal string[] Arguments { get; }
    internal int Cols { get; }
    internal int Rows { get; }
    internal string Mode { get; }
    internal bool Inject { get; }
    private readonly IReadOnlyDictionary<string, object?>? _switchUser;
    private readonly Dictionary<string, string> _extra = [];

    internal ProgramConfig(IReadOnlyDictionary<string, object?> config)
    {
        ConnectorConfig.RefuseUnknown(config,
            ["command", "args", "username", "password", "run_as", "run_as_uid", "run_as_gid", "env", "inject", "cols", "rows", "input_mode"],
            "unknown config keys for PTYConnector: ");
        if (config.GetValueOrDefault("command") is not string command)
            throw new ArgumentException("PTYConnector requires 'command' in connector_config");
        ValidateCommand(command);
        Command = command;
        if (config.GetValueOrDefault("username") is string { Length: > 0 } user) ValidateUsername(user);
        if (new[] { "username", "password", "run_as", "run_as_uid", "run_as_gid" }
            .Any(key => config.GetValueOrDefault(key) is not null)) _switchUser = new Dictionary<string, object?>(config);
        if (config.GetValueOrDefault("env") is { } environment)
        {
            if (environment is not IDictionary map) throw new ArgumentException("env must be a dictionary");
            if (map.Count > 1000) throw new ArgumentException("env dict has too many keys (max 1000)");
            foreach (DictionaryEntry entry in map)
            {
                if (entry.Key is not string key || entry.Value is not string value)
                    throw new ArgumentException("env keys and values must be strings");
                var name = PyText.PyRepr(key);
                if (key.Contains('=')) throw new ArgumentException($"invalid key {name}: env keys must not contain '='");
                if (key.Contains('\0')) throw new ArgumentException($"env key {name} contains null byte");
                if (value.Contains('\0')) throw new ArgumentException($"env value for {name} contains null byte");
                if (CodePoints.Count(value) > 65536) throw new ArgumentException($"env value for {name} too long (max 65536 chars)");
                _extra[key] = value;
            }
        }

        Mode = ValidateMode(ConnectorConfig.Text(config, "input_mode", InputModes.Open), "input_mode");
        Cols = ConnectorConfig.Whole(config, "cols", 80);
        Rows = ConnectorConfig.Whole(config, "rows", 24);
        Inject = ConnectorConfig.IsSet(config, "inject");
        Arguments = config.GetValueOrDefault("args") switch
        {
            null => [],
            IEnumerable<object?> items => items.Select(item => item is string text && !text.Contains('\0')
                ? text : throw new ArgumentException("arguments must be strings without null bytes")).ToArray(),
            _ => throw new ArgumentException("args must be a list of strings"),
        };
    }

    internal static void ValidateCommand(string command)
    {
        if (command.Length == 0) throw new ArgumentException("command must not be empty");
        if (command.Contains('\0')) throw new ArgumentException("command contains null byte");
        if (!command.StartsWith('/'))
            throw new ArgumentException($"command must be an absolute path (got {PyText.PyRepr(command)}); relative paths and shell lookups are not allowed");
        if (CodePoints.Count(command) > 4096) throw new ArgumentException("command path too long (max 4096 chars)");
    }

    internal static void ValidateUsername(string user)
    {
        if (user.Length == 0) throw new ArgumentException("username must not be empty");
        if (user.Contains('\0')) throw new ArgumentException("username contains null byte");
        if (CodePoints.Count(user) > 255) throw new ArgumentException("username too long (max 255 chars)");
        if (user.Any(ch => !char.IsAsciiLetterOrDigit(ch) && ch is not ('.' or '_' or '-')))
            throw new ArgumentException($"username {PyText.PyRepr(user)} contains invalid character; only A-Z, a-z, 0-9, '.', '_', '-' are allowed");
    }

    internal static string ValidateMode(string mode, string key = "mode") =>
        mode is InputModes.Hijack or InputModes.Open ? mode
            : throw new ArgumentException($"invalid {key} {PyText.PyRepr(mode)}: must be one of ['hijack', 'open']");

    internal IPtyProgram Start()
    {
        if (_switchUser?.GetValueOrDefault("password") is not null) throw new NotSupportedException("PAM sign-in is unavailable");
        if (Inject) throw new NotSupportedException("capture library injection is unavailable");
        if (!NativeUnixPty.IsSupported) throw new PlatformNotSupportedException("a local terminal requires Linux or macOS");
        try
        {
            var launch = PrepareLaunch(PtyAccount.ForProgram);
            return new NativeProgram(NativeUnixPty.Spawn(launch.File, launch.Args, Cols, Rows,
                launch.Environment, switching: _switchUser is not null));
        }
        catch (ProgramStartException error)
        {
            var why = $"cannot run {Command}: {error.Reason.ToLowerInvariant()}";
            if (error.Error == 12 || error.Error == (OperatingSystem.IsMacOS() ? 35 : 11)) throw new IOException(why, error);
            throw new ArgumentException(why, error);
        }
    }

    internal (string File, string[] Args, Dictionary<string, string> Environment) PrepareLaunch(
        Func<IReadOnlyDictionary<string, object?>, PtyAccount> resolve)
    {
        // Switched launches must never inherit the server environment.
        if (_switchUser is not null) return resolve(_switchUser).Launch(Command, Arguments, _extra);
        var environment = ChildEnvironment.OfThisProcess();
        foreach (var (key, value) in _extra) environment[key] = value;
        return (Command, Arguments, environment);
    }
}
