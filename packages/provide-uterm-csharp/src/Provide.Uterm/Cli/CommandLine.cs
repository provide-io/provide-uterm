//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Text.RegularExpressions;

namespace Provide.Uterm.Cli;

/// <summary>What the value of an argument is read as.</summary>
internal enum ArgumentKind
{
    Text,
    Whole,
    Number,

    /// <summary>An option that takes no value: it is given, or it is not.</summary>
    Switch,

    /// <summary>All the words that are left, of which there may be none.</summary>
    Rest,
}

/// <summary>
/// One thing a command takes: an option if its <paramref name="Name"/> starts with two dashes,
/// a word at its place otherwise. Numbers have to lie within <paramref name="Least"/> and
/// <paramref name="Most"/>.
/// </summary>
internal sealed record Argument(
    string Name,
    string Help,
    string? Metavar = null,
    string? Short = null,
    ArgumentKind Kind = ArgumentKind.Text,
    string? Default = null,
    bool IsRequired = false,
    string[]? Choices = null,
    double Least = double.MinValue,
    double Most = double.MaxValue,
    bool Repeatable = false)
{
    internal bool IsOption => Name.StartsWith("--", StringComparison.Ordinal);

    /// <summary>What stands for the value in the help.</summary>
    internal string Shown => Choices is null ? Metavar ?? Name : $"{{{string.Join(',', Choices)}}}";

    /// <summary>How an error names it, as argparse does: with all the ways to write it.</summary>
    internal string Written => Short is null ? Name : $"{Name}/{Short}";
}

/// <summary>What somebody does who runs a command: reads what was given, writes, and says how it went.</summary>
internal delegate Task<int> CommandBody(Given given, TextWriter o, TextWriter e);

/// <summary>A command, or a group of them: then it has <paramref name="Actions"/> and does nothing itself.</summary>
internal sealed record Command(
    string Name, string Help, string Description, Argument[] Arguments, CommandBody? Body = null, Command[]? Actions = null)
{
    /// <summary>What the word is called that chooses one of the actions.</summary>
    internal string ActionName { get; init; } = "ACTION";
}

/// <summary>The command line is not one that the command takes.</summary>
internal sealed class UsageException(string message) : Exception(message);

/// <summary>What was given to a command. An option that was not given has its default, if it has one.</summary>
internal sealed class Given
{
    private readonly Dictionary<string, string> _values;

    internal Given(Command command, Dictionary<string, string> values, IReadOnlyList<string> rest)
    {
        _values = values;
        Rest = rest;
        foreach (var one in command.Arguments)
        {
            if (one.Default is { } usual) _values.TryAdd(one.Name, usual);
        }
    }

    internal IReadOnlyList<string> Rest { get; }
    internal Dictionary<string, List<string>> Repeated { get; init; } = new(StringComparer.Ordinal);

    internal bool Has(string name) => _values.ContainsKey(name);

    internal string? Text(string name) => _values.GetValueOrDefault(name);

    /// <summary>The value of an option that says something: the reference takes an empty one for none.</summary>
    internal string? Said(string name) => Text(name) is { Length: > 0 } said ? said : null;

    /// <summary>The value of an argument that always has one.</summary>
    internal string Needed(string name) => _values[name];

    internal long Whole(string name) => long.Parse(_values[name], CultureInfo.InvariantCulture);

    internal int Port(string name) => (int)Whole(name);

    internal double Number(string name) => double.Parse(_values[name], CultureInfo.InvariantCulture);
}

/// <summary>
/// Reads a command line as Python's argparse does, which the reference uses: a long option may
/// be shortened as long as it is the only one that starts so, a value may follow an equals sign,
/// and nothing after <c>--</c> is an option.
/// </summary>
internal static partial class CommandLine
{
    /// <summary>These are values, not options.</summary>
    [GeneratedRegex(@"^-\d+$|^-\d*\.\d+$", RegexOptions.CultureInvariant)]
    private static partial Regex NegativeNumber();

    [GeneratedRegex(@"^\s*[+-]?\d+(_\d+)*\s*$", RegexOptions.CultureInvariant)]
    private static partial Regex WholeNumber();

    /// <summary>
    /// The command that is asked for, its whole name, and what is given to it. A group is found
    /// when no action of it is asked for that there is.
    /// </summary>
    internal static (Command Command, string Name, string[] Args) Find(Command root, string[] args)
    {
        var (command, name) = (root, root.Name);
        while (args.Length > 0 && command.Actions?.FirstOrDefault(one => one.Name == args[0]) is { } next)
        {
            (command, name, args) = (next, $"{name} {next.Name}", args[1..]);
        }

        return (command, name, args);
    }

    /// <summary>What is given to <paramref name="command"/>; null when its help is asked for.</summary>
    internal static Given? Read(Command command, string[] args)
    {
        if (command.Actions is not { } actions) return new Reading(command).All(args);
        if (args.Length == 0) throw new UsageException($"the following arguments are required: {command.ActionName}");
        if (IsHelp(args[0])) return null;
        throw new UsageException(args[0].StartsWith('-')
            ? $"unrecognized arguments: {args[0]}"
            : $"argument {command.ActionName}: invalid choice: '{args[0]}' (choose from {string.Join(", ", actions.Select(one => one.Name))})");
    }

    private static bool IsHelp(string arg) => arg == "-h" || (arg.Length > 2 && "--help".StartsWith(arg, StringComparison.Ordinal));

    /// <summary>The state of reading what one command was given.</summary>
    private sealed class Reading(Command command)
    {
        private readonly Dictionary<string, string> _values = new(StringComparer.Ordinal);
        private readonly List<string> _unknown = [];
        private readonly List<string> _rest = [];
        private readonly Dictionary<string, List<string>> _repeated = new(StringComparer.Ordinal);
        private readonly Queue<Argument> _words = new(command.Arguments.Where(one => !one.IsOption));
        private bool _isRestOver;

        internal Given? All(string[] args)
        {
            for (var at = 0; at < args.Length; at++)
            {
                var arg = args[at];
                if (arg == "--")
                {
                    foreach (var word in args[(at + 1)..]) Word(word);
                    break;
                }

                if (!TryOption(arg, out var option, out var value))
                {
                    Word(arg);
                    continue;
                }

                // The words that are left stand together: later ones belong to nothing.
                _isRestOver = _rest.Count > 0;
                if (option is null)
                {
                    if (IsHelp(arg)) return null;
                    _unknown.Add(arg);
                }
                else if (option.Kind == ArgumentKind.Switch)
                {
                    if (value is not null) throw new UsageException($"argument {option.Written}: ignored explicit argument '{value}'");
                    _values[option.Name] = "true";
                }
                else
                {
                    if (value is null)
                    {
                        // A token starts with a dash one time in 64: say how to pass it on, and not what it is.
                        if (at + 1 == args.Length || args[at + 1] == "--" || TryOption(args[at + 1], out _, out _))
                            throw new UsageException($"argument {option.Written}: expected one argument (use {option.Name}=VALUE for a value starting with '-')");
                        value = args[++at];
                    }

                    _values[option.Name] = Checked(option, value);
                    if (option.Repeatable)
                    {
                        if (!_repeated.TryGetValue(option.Name, out var all)) _repeated[option.Name] = all = [];
                        all.Add(_values[option.Name]);
                    }
                }
            }

            var missing = _words.Where(one => one.Kind != ArgumentKind.Rest)
                .Concat(command.Arguments.Where(one => one.IsRequired && (one.Kind == ArgumentKind.Rest ? _rest.Count == 0 : !_values.ContainsKey(one.Name)))).Select(one => one.Written).ToList();
            if (missing.Count > 0) throw new UsageException($"the following arguments are required: {string.Join(", ", missing)}");
            return _unknown.Count > 0
                ? throw new UsageException($"unrecognized arguments: {string.Join(' ', _unknown)}")
                : new Given(command, _values, _rest) { Repeated = _repeated };
        }

        private void Word(string word)
        {
            if (!_words.TryPeek(out var next) || (next.Kind == ArgumentKind.Rest && _isRestOver)) _unknown.Add(word);
            else if (next.Kind == ArgumentKind.Rest) _rest.Add(word);
            else _values[_words.Dequeue().Name] = Checked(next, word);
        }

        /// <summary>Whether this is written like an option; which one it is, unless there is no such option.</summary>
        private bool TryOption(string arg, out Argument? option, out string? value)
        {
            (option, value) = (null, null);
            if (arg.Length < 2 || arg[0] != '-') return false;
            var known = command.Arguments.Where(one => one.IsOption).ToList();
            var isLong = arg.StartsWith("--", StringComparison.Ordinal);
            var equals = arg.IndexOf('=', StringComparison.Ordinal);
            var name = equals < 0 ? arg : arg[..equals];
            if (isLong)
            {
                option = known.FirstOrDefault(one => one.Name == name);
                if (option is null)
                {
                    var starting = known.Select(one => one.Name).Append("--help").Where(one => one.StartsWith(name, StringComparison.Ordinal)).ToList();
                    if (starting.Count > 1) throw new UsageException($"ambiguous option: {name} could match {string.Join(", ", starting)}");
                    option = known.FirstOrDefault(one => starting.Contains(one.Name));
                    if (starting is ["--help"]) return true;
                }

                if (equals >= 0 && option is not null) value = arg[(equals + 1)..];
            }
            else
            {
                option = known.FirstOrDefault(one => one.Short == arg[..2]);
                if (option is not null && arg.Length > 2) value = arg[2] == '=' ? arg[3..] : arg[2..];
                if (arg == "-h") return true;
            }

            return option is not null || (!NegativeNumber().IsMatch(arg) && !arg.Contains(' ', StringComparison.Ordinal));
        }

        private static string Checked(Argument one, string value)
        {
            if (one.Choices is { } choices && !choices.Contains(value))
                throw new UsageException($"argument {one.Written}: invalid choice: '{value}' (choose from {string.Join(", ", choices)})");
            if (one.Kind is not (ArgumentKind.Whole or ArgumentKind.Number)) return value;
            var isWhole = one.Kind == ArgumentKind.Whole;
            if ((isWhole && !WholeNumber().IsMatch(value))
                || !double.TryParse(value.Replace("_", "", StringComparison.Ordinal), NumberStyles.Float, CultureInfo.InvariantCulture, out var number)
                || double.IsNaN(number))
                throw new UsageException($"argument {one.Written}: invalid {(isWhole ? "int" : "float")} value: '{value}'");
            if (number < one.Least || number > one.Most)
                throw new UsageException($"argument {one.Written}: must be from {one.Least} to {one.Most}, got {value.Trim()}");
            return isWhole ? ((long)number).ToString(CultureInfo.InvariantCulture) : number.ToString("R", CultureInfo.InvariantCulture);
        }
    }

    // --- what is shown ---

    /// <summary>How to call it, in one line.</summary>
    internal static string Usage(Command command, string name)
    {
        var parts = new List<string> { $"usage: {name}", "[-h]" };
        foreach (var one in command.Arguments.Where(one => one.IsOption))
        {
            var written = one.Kind == ArgumentKind.Switch ? one.Name : $"{one.Name} {one.Shown}";
            parts.Add(one.IsRequired ? written : $"[{written}]");
        }

        parts.AddRange(command.Arguments.Where(one => !one.IsOption).Select(one => one.Kind != ArgumentKind.Rest ? one.Name : one.IsRequired ? $"{one.Name} ..." : $"[{one.Name} ...]"));
        if (command.Actions is not null) parts.Add($"{command.ActionName} ...");
        return string.Join(' ', parts);
    }

    /// <summary>All there is to say about one command, and nothing about another.</summary>
    internal static string HelpOf(Command command, string name)
    {
        var words = command.Arguments.Where(one => !one.IsOption).Select(one => (one.Name, one.Help)).ToList();
        words.AddRange((command.Actions ?? []).Select(one => (one.Name, one.Help)));
        var options = command.Arguments.Where(one => one.IsOption).Select(one =>
        {
            var value = one.Kind == ArgumentKind.Switch ? "" : " " + one.Shown;
            return (one.Short is null ? one.Name + value : $"{one.Name}{value}, {one.Short}{value}", one.Help);
        }).Prepend(("-h, --help", "show this help message and exit"));
        var text = new List<string> { Usage(command, name), "" };
        if (command.Description.Length > 0) text.AddRange([command.Description, ""]);
        if (words.Count > 0) text.AddRange([command.Actions is null ? "positional arguments:" : "commands:", .. words.SelectMany(Line), ""]);
        text.AddRange(["options:", .. options.SelectMany(Line)]);
        return string.Join('\n', text);
    }

    private const int HelpAt = 24;

    private static IEnumerable<string> Line((string Name, string Help) one) => one.Name.Length + 4 <= HelpAt
        ? [$"  {one.Name.PadRight(HelpAt - 2)}{one.Help}"]
        : [$"  {one.Name}", new string(' ', HelpAt) + one.Help];
}
