//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Diagnostics;
using System.Text.RegularExpressions;
using Provide.Uterm.Annotation;
using Provide.Uterm.Redaction;
using Provide.Uterm.Server;

namespace Provide.Uterm.Tests;

/// <summary>However often a secret seems to begin in a text, the text is read a few times only.</summary>
public sealed class LinearTimeTests
{
    private const string Begin = "-----BEGIN EC PRIVATE KEY-----"; // pragma: allowlist secret
    private const string End = "-----END EC PRIVATE KEY-----";
    private static readonly StreamRedactor Redactor = new(RedactionDefaults.DefaultRules());
    private static readonly PatternDetector Detector = new();

    private static TimeSpan Takes(Action<string> read, string text)
    {
        var watch = Stopwatch.StartNew();
        read(text);
        return watch.Elapsed;
    }

    /// <summary>
    /// Four times the text would take sixteen times as long, if every start read all the
    /// rest. A machine that is busy with something else is given more tries.
    /// </summary>
    private static void AssertLinear(Action<string> read, string begin, string again, int chars)
    {
        // Build both samples once so the timer measures the reader alone.
        var briefly = begin + Repeated(again, chars);
        var longer = begin + Repeated(again, 4 * chars);
        read(briefly);
        var (shortest, longest) = (TimeSpan.MaxValue, TimeSpan.MaxValue);
        for (var tries = 0; tries < 20; tries++)
        {
            shortest = Min(shortest, Takes(read, briefly));
            longest = Min(longest, Takes(read, longer));
            if (tries >= 2 && longest < 8 * shortest && longest < TimeSpan.FromSeconds(2)) return;
        }

        Assert.Fail($"{again}: {shortest} for {briefly.Length} characters, {longest} for {longer.Length}");
    }

    private static TimeSpan Min(TimeSpan one, TimeSpan other) => one < other ? one : other;

    private static string Repeated(string text, int chars) => string.Concat(Enumerable.Repeat(text, chars / text.Length));

    [Theory]
    [InlineData("eyJ-")]
    [InlineData("eyJ-a.")]
    [InlineData("eyJ-eyJ-eyJ-.eyJ-")]
    [InlineData(Begin + "\n")]
    [InlineData("-----BEGIN ")]
    [InlineData("authorization: bearer ")]
    [InlineData("authorization:  ")]
    [InlineData("password=")]
    [InlineData("pwd:' ")]
    [InlineData("api_key=a-")]
    [InlineData("token=a-")]
    [InlineData("xoxb-1-1-")] // pragma: allowlist secret
    [InlineData("xoxb-1-")]
    [InlineData("ghp_a")]
    [InlineData("aws_secret_access_key = ")]
    public void Redacting_takes_as_long_as_the_text_is(string again) =>
        AssertLinear(text => Redactor.Redact(text), "", again, 100_000);

    [Theory]
    [InlineData("", "eyJ")]
    [InlineData("", "eyJ-")]
    [InlineData("", "eyJa.eyJ")]
    [InlineData("-----BEGIN", " ")]
    [InlineData("-----BEGIN ", "PRIVATE KEY")]
    [InlineData("", "-----BEGIN RSA PRIVATE KEY-----")] // pragma: allowlist secret
    [InlineData("", "curl ")]
    [InlineData("", "wget ")]
    [InlineData("", "://a:")]
    [InlineData("", "ssh a")]
    [InlineData("", "gh")]
    [InlineData("", "Bearer ")]
    [InlineData("", " --user")]
    [InlineData("", "authorization ")]
    public void Annotating_and_masking_take_as_long_as_the_text_is(string begin, string again) => AssertLinear(
        text =>
        {
            Detector.Scan("read", text);
            Detector.Scan("send", text);
            SecretMasking.Mask(text);
        },
        begin,
        again,
        50_000);

    [Fact]
    public void Looking_for_a_password_prompt_takes_as_long_as_the_screen_is()
    {
        // The newline scan is fast enough for a short screen to stay in cache
        // while a long one spills out. Rotate through equal working sets and
        // compare per-screen times. Allocate every string before timing.
        static string[] Screens(int count, int length) =>
            Enumerable.Range(0, count).Select(_ => Repeated("password ", length) + "!").ToArray();

        static TimeSpan Measure(string[] screens)
        {
            var watch = Stopwatch.StartNew();
            foreach (var screen in screens) Assert.False(SessionRecorder.AsksForPassword(screen));
            return watch.Elapsed / screens.Length;
        }

        var small = Screens(16, 400_000);
        var large = Screens(4, 1_600_000);
        Measure(small);
        Measure(large);
        var ratios = new double[9];
        for (var i = 0; i < ratios.Length; i++)
        {
            var first = Measure(i % 2 == 0 ? small : large);
            var second = Measure(i % 2 == 0 ? large : small);
            var (brief, longer) = i % 2 == 0 ? (first, second) : (second, first);
            Assert.True(longer < TimeSpan.FromSeconds(2));
            ratios[i] = longer / brief;
        }

        Array.Sort(ratios);
        var median = ratios[ratios.Length / 2];
        Assert.True(median < 8, $"Four times the screen took {median:F2} times as long");
    }

    [Fact]
    public void The_longest_run_after_many_starts_is_read_a_few_times_only()
    {
        var text = Repeated("eyJ-", 160_000) + ".eyJ" + new string('a', 160_000) + "!";
        Assert.InRange(Takes(all => Redactor.Redact(all), text), TimeSpan.Zero, TimeSpan.FromSeconds(4));
    }

    [Theory]
    [InlineData("a " + Begin, "a [PRIVATE_KEY_REDACTED]")]
    [InlineData(Begin + End + " b", "[PRIVATE_KEY_REDACTED] b")]
    [InlineData(Begin + "\nMHc\n" + Begin + "\nMHc\n" + End + " b", "[PRIVATE_KEY_REDACTED] b")]
    [InlineData("MHcCAQEE\n" + End, "MHcCAQEE\n" + End)]
    [InlineData("eyJ-eyJa.eyJb.c", "[JWT_REDACTED]")]
    public void What_is_redacted(string clear, string redacted) => Assert.Equal(redacted, Redactor.Redact(clear));

    [Theory]
    [InlineData("eyJ - . a _", @"\beyJ[A-Za-z0-9_-]+\.eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\b", "[JWT_REDACTED]", true)]
    [InlineData("eyJ - . a _", @"eyJ[A-Za-z0-9_-]+\.eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]*", "[SECRET]", false)]
    [InlineData("-----BEGIN ----- \t RSA PRIVATE KEY a \n", @"(-----BEGIN[ \t]+[A-Z ]*PRIVATE KEY-----)[^-]+", "$1[SECRET]", false)]
    public void Everything_is_found_that_every_start_would_find(string words, string everyStart, string becomes, bool isRedacted)
    {
        var random = new Random(1);
        var parts = words.Split(' ').Append(" ").ToArray();
        for (var row = 0; row < 20_000; row++)
        {
            var text = string.Concat(random.GetItems(parts, random.Next(32)));
            Assert.Equal(Regex.Replace(text, everyStart, becomes), isRedacted ? Redactor.Redact(text) : SecretMasking.Mask(text));
        }
    }

    [Theory]
    [InlineData("curl")]
    [InlineData("wget")]
    public void A_line_without_an_address_says_nothing_of_the_next(string program)
    {
        var annotation = Assert.Single(
            Detector.Scan("send", $"man {program} {program}\n{program} -s http://a.example https://b.example/x", 1).Annotations);
        Assert.Equal($"{program} HTTP request detected: {program} -s http://a.example https://", annotation.Description);
        Assert.Empty(Detector.Scan("send", $"https://a.example {program} x\nhttps://b.example", 1).Annotations);
    }

    [Theory]
    [InlineData("Password:\n \n", true)]
    [InlineData("PASSPHRASE for: x:  ", true)]
    [InlineData("pas\u017fword:\u001c", true)]
    [InlineData("password", false)]
    [InlineData("password: hunter2", false)] // pragma: allowlist secret
    [InlineData("password\nname:", false)]
    [InlineData("password:\n$ ", false)]
    [InlineData("name:", false)]
    [InlineData("", false)]
    public void What_asks_for_a_password(string screen, bool asks) => Assert.Equal(asks, SessionRecorder.AsksForPassword(screen));
}
