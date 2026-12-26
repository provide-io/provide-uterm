//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Cli;
using Provide.Uterm.Conformance;

namespace Provide.Uterm.Tests.Cli;

/// <summary>
/// How a command line is read. The expected values are what Python's argparse makes of the same
/// arguments and the same words, but for the hint about a value that starts with a dash.
/// </summary>
public sealed class CommandLineTests
{
    private static readonly Command Serve = new(
        "serve", "serve it", "Serve something to somebody.",
        [
            new("HOST", "whom to ask"),
            new("PORT", "where to ask", Kind: ArgumentKind.Whole, Least: 1, Most: 65535),
            new("--port", "where to listen", "PORT", "-p", ArgumentKind.Whole, "8", Least: 0, Most: 65535),
            new("--server", "the server", "URL", "-s", IsRequired: true),
            new("--color", "how colourful", Choices: ["none", "all"], Default: "none"),
            new("--wait", "how long", "SECONDS", Kind: ArgumentKind.Number, Default: "1.5"),
            new("--wait-action", "and then", "WHAT"),
            new("--quiet", "say nothing", Kind: ArgumentKind.Switch),
        ]);

    private static readonly Command Run = new(
        "run", "run it", "", [new("CMD", "what to run", Kind: ArgumentKind.Rest), new("--name", "its name", "NAME"), new("--in-place", "here", Kind: ArgumentKind.Switch)]);

    private static readonly Command All = new(
        "tool", "", "A tool.", [], Actions: [Serve, new("nested", "more of it", "", [], Actions: [Run])]) { ActionName = "COMMAND" };

    private static Given Of(Command command, params string[] args) => CommandLine.Read(command, args)!;

    private static string Refused(Command command, params string[] args) =>
        Assert.Throws<UsageException>(() => CommandLine.Read(command, args)).Message;

    [Fact]
    public void Words_go_to_their_places_and_options_to_their_names()
    {
        var given = Of(Serve, "-p", "9", "h", "--server=http://a/?b=c d", "23", "--quiet");
        Assert.Equal(("h", 23, 9, "http://a/?b=c d"), (given.Needed("HOST"), given.Port("PORT"), given.Port("--port"), given.Said("--server")));
        Assert.True(given.Has("--quiet"));
        Assert.Equal(("none", 1.5), (given.Text("--color"), given.Number("--wait")));
        Assert.Null(given.Text("--wait-action"));
        Assert.False(given.Has("--wait-action"));
    }

    [Theory]
    [InlineData(new[] { "-p9" }, 9)]
    [InlineData(new[] { "-p=9" }, 9)]
    [InlineData(new[] { "--po", "9" }, 9)]
    [InlineData(new[] { "--po=9" }, 9)]
    [InlineData(new[] { "--port", "7", "--port", "1_0" }, 10)]
    [InlineData(new[] { "--port", " +9 " }, 9)]
    public void An_option_can_be_written_in_several_ways(string[] how, int port) =>
        Assert.Equal(port, Of(Serve, [.. how, "h", "1", "-s", "x"]).Port("--port"));

    [Fact]
    public void An_exact_name_is_no_abbreviation_of_a_longer_one()
    {
        Assert.Equal(2.5, Of(Serve, "h", "1", "-s", "x", "--wait", "2.5").Number("--wait"));
        Assert.Equal("ambiguous option: --wa could match --wait, --wait-action", Refused(Serve, "h", "1", "-s", "x", "--wa", "2"));
    }

    [Theory]
    [InlineData("-")]
    [InlineData("-5")]
    [InlineData("-.5")]
    [InlineData("-a b")]
    public void What_only_looks_a_little_like_an_option_is_a_value(string value)
    {
        Assert.Equal(value, Of(Run, "--name", value).Text("--name"));
        Assert.Equal([value], Of(Run, value).Rest);
    }

    [Theory]
    [InlineData("-abc")]
    [InlineData("--abc")]
    [InlineData("--")]
    [InlineData("--in-place")]
    [InlineData("-h")]
    public void What_looks_like_an_option_is_no_value_unless_it_follows_an_equals_sign(string value)
    {
        Assert.Equal(
            "argument --name: expected one argument (use --name=VALUE for a value starting with '-')", Refused(Run, "--name", value));
        Assert.Equal(value, Of(Run, "--name=" + value).Text("--name"));
        Assert.StartsWith("argument --name: expected one argument", Refused(Run, "--name"), StringComparison.Ordinal);
    }

    [Fact]
    public void The_words_that_are_left_stand_together()
    {
        Assert.Empty(Of(Run).Rest);
        Assert.Equal(["a", "b"], Of(Run, "--name", "n", "a", "b", "--in-place").Rest);
        Assert.Equal(["a", "-d", "--name", "--"], Of(Run, "--in-place", "--", "a", "-d", "--name", "--").Rest);
        Assert.Equal("unrecognized arguments: b", Refused(Run, "a", "--in-place", "b"));
        Assert.Equal("unrecognized arguments: -d", Refused(Run, "a", "-d"));
    }

    [Theory]
    [InlineData("the following arguments are required: HOST, PORT, --server/-s")]
    [InlineData("the following arguments are required: PORT", "h", "-s", "x")]
    [InlineData("argument PORT: invalid int value: 'x'", "h", "x")]
    [InlineData("argument PORT: must be from 1 to 65535, got 0", "h", "0")]
    [InlineData("argument --port/-p: must be from 0 to 65535, got 65536", "-p", "65536")]
    [InlineData("argument --port/-p: invalid int value: '1.5'", "--port", "1.5")]
    [InlineData("argument --wait: invalid float value: 'soon'", "--wait", "soon")]
    [InlineData("argument --wait: invalid float value: 'nan'", "--wait", "nan")]
    [InlineData("argument --color: invalid choice: 'NONE' (choose from none, all)", "--color", "NONE")]
    [InlineData("argument --quiet: ignored explicit argument 'no'", "--quiet=no")]
    [InlineData("unrecognized arguments: --what=1 -x two", "h", "1", "-s", "x", "--what=1", "-x", "two")]
    public void What_it_does_not_take_is_refused(string why, params string[] args) => Assert.Equal(why, Refused(Serve, args));

    [Fact]
    public void A_command_is_found_by_its_name_and_that_of_its_action()
    {
        var (command, name, args) = CommandLine.Find(All, ["nested", "run", "x"]);
        Assert.Same(Run, command);
        Assert.Equal(("tool nested run", "x"), (name, Assert.Single(args)));

        (command, name, args) = CommandLine.Find(All, []);
        Assert.Equal("the following arguments are required: COMMAND", Refused(command, args));
        (command, name, args) = CommandLine.Find(All, ["nested", "runs"]);
        Assert.Equal("tool nested", name);
        Assert.Equal("argument ACTION: invalid choice: 'runs' (choose from run)", Refused(command, args));
        Assert.Equal("unrecognized arguments: --run", Refused(command, "--run"));
    }

    [Theory]
    [InlineData("-h")]
    [InlineData("--help")]
    [InlineData("--he")]
    public void Help_comes_before_anything_that_is_missing(string asked)
    {
        Assert.Null(CommandLine.Read(Serve, ["h", asked]));
        Assert.Null(CommandLine.Read(All, [asked]));
        // What a program that is run is asked is not asked here.
        Assert.Equal(["ls", asked], Of(Run, "--", "ls", asked).Rest);
    }

    [Fact]
    public void Help_shows_the_options_of_one_command()
    {
        Assert.Equal(
            """
            usage: tool serve [-h] [--port PORT] --server URL [--color {none,all}] [--wait SECONDS] [--wait-action WHAT] [--quiet] HOST PORT

            Serve something to somebody.

            positional arguments:
              HOST                  whom to ask
              PORT                  where to ask

            options:
              -h, --help            show this help message and exit
              --port PORT, -p PORT  where to listen
              --server URL, -s URL  the server
              --color {none,all}    how colourful
              --wait SECONDS        how long
              --wait-action WHAT    and then
              --quiet               say nothing
            """.ReplaceLineEndings("\n"),
            CommandLine.HelpOf(Serve, "tool serve"));
        Assert.Equal(
            """
            usage: tool nested [-h] ACTION ...

            commands:
              run                   run it

            options:
              -h, --help            show this help message and exit
            """.ReplaceLineEndings("\n"),
            CommandLine.HelpOf(All.Actions![1], "tool nested"));
        Assert.Contains("\n  --a-rather-long-name NAME\n                        help\n", CommandLine.HelpOf(new("x", "", "", [new("--a-rather-long-name", "help", "NAME"), new("CMD", "", Kind: ArgumentKind.Rest)]), "x") + "\n", StringComparison.Ordinal);
        Assert.StartsWith("usage: tool nested run [-h] [--name NAME] [--in-place] [CMD ...]\n", CommandLine.HelpOf(Run, "tool nested run"), StringComparison.Ordinal);
    }

    [Fact]
    public async Task The_live_driver_wants_a_value_for_each_of_its_options()
    {
        Assert.Equal(new() { ["token"] = "-a", ["base-url"] = "u=v" }, DriverFlags.Read(["--token=-a", "--base-url", "u=v"]));
        foreach (var (args, why) in new[]
                 {
                     (new[] { "client", "--token", "-tok_9x" }, "error: argument --token: expected one argument"),
                     (["client", "--token"], "error: argument --token: expected one argument"),
                     (["client", "token"], "error: unrecognized argument token"),
                 })
        {
            using var e = new StringWriter();
            Assert.Equal(LiveDriver.UsageExitCode, await LiveDriver.ExecuteAsync(args, new StringWriter(), e));
            Assert.StartsWith(why, e.ToString(), StringComparison.Ordinal);
        }
    }
}
