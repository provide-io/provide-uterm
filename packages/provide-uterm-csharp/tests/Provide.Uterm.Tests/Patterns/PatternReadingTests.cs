//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Patterns;

namespace Provide.Uterm.Tests.Patterns;

/// <summary>That a pattern is read as Python reads it. The expected answers are those of CPython 3.13.</summary>
public sealed class PatternReadingTests
{
    /// <summary>What is wrong with a pattern.</summary>
    private static readonly (string Pattern, string Said)[] Mistakes =
    [
        ("(", "missing ), unterminated subpattern at position 0"),
        ("a)", "unbalanced parenthesis at position 1"),
        ("a\\", "bad escape (end of pattern) at position 1"),
        ("[", "unterminated character set at position 0"),
        ("[a", "unterminated character set at position 0"),
        ("[a-", "unterminated character set at position 0"),
        ("[z-a]", "bad character range z-a at position 1"),
        ("[\\d-z]", "bad character range \\d-z at position 1"),
        ("[a-\\d]", "bad character range a-\\d at position 1"),
        ("[\\A]", "bad escape \\A at position 1"),
        ("[\\8]", "bad escape \\8 at position 1"),
        ("[\\400]", "octal escape value \\400 outside of range 0-0o377 at position 1"),
        ("[\\x1]", "incomplete escape \\x1 at position 1"),
        ("*a", "nothing to repeat at position 0"),
        ("^*", "nothing to repeat at position 1"),
        ("a**", "multiple repeat at position 2"),
        ("a{2}{3}", "multiple repeat at position 4"),
        ("a{3,2}", "min repeat greater than max repeat at position 2"),
        ("a{4294967295}", "the repetition number is too large"),
        ("a{1,4294967295}", "the repetition number is too large"),
        ("a{99999999999999999999}", "the repetition number is too large"),
        ("(?", "unexpected end of pattern at position 2"),
        ("(?P", "unexpected end of pattern at position 3"),
        ("(?Px", "unknown extension ?Px at position 1"),
        ("(?P<", "missing group name at position 4"),
        ("(?P<>a)", "missing group name at position 4"),
        ("(?P<n", "missing >, unterminated name at position 4"),
        ("(?P<1a>a)", "bad character in group name '1a' at position 4"),
        ("(?P<a'b>a)", "bad character in group name \"a'b\" at position 4"),
        ("(?P<a\"'\\b>a)", "bad character in group name 'a\"\\'\\\\b' at position 4"),
        ("(?P<n>a)(?P<n>b)", "redefinition of group name 'n' as group 2; was group 1 at position 12"),
        ("(?P=n)", "unknown group name 'n' at position 4"),
        ("(?P<n>(?P=n))", "cannot refer to an open group at position 10"),
        ("(\\1)", "cannot refer to an open group at position 1"),
        ("\\1", "invalid group reference 1 at position 1"),
        ("\\377(a)\\2", "invalid group reference 2 at position 8"),
        ("\\400", "octal escape value \\400 outside of range 0-0o377 at position 0"),
        ("\\q", "bad escape \\q at position 0"),
        ("\\x1", "incomplete escape \\x1 at position 0"),
        ("\\u12", "incomplete escape \\u12 at position 0"),
        ("\\U00110000", "bad escape \\U00110000 at position 0"),
        ("\\U0001", "incomplete escape \\U0001 at position 0"),
        ("(?#", "missing ), unterminated comment at position 0"),
        ("(?#a", "missing ), unterminated comment at position 0"),
        ("(?<", "unexpected end of pattern at position 3"),
        ("(?<a", "unknown extension ?<a at position 1"),
        ("(?=a", "missing ), unterminated subpattern at position 0"),
        ("(?<=a*)", "look-behind requires fixed-width pattern"),
        ("(?<!a|bc)", "look-behind requires fixed-width pattern"),
        ("(?<=(a)\\1)", "cannot refer to group defined in the same lookbehind subpattern at position 9"),
        ("(a)(?<=(b)(?(2)b))", "cannot refer to group defined in the same lookbehind subpattern at position 15"),
        ("(?<=(?(1)a)(b))", "cannot refer to an open group at position 9"),
        ("(a)(?<=\\1*)", "look-behind requires fixed-width pattern"),
        ("(?(", "missing group name at position 3"),
        ("(?()a)", "missing group name at position 3"),
        ("(?(0)a)", "bad group number at position 3"),
        ("(?(1)a)", "invalid group reference 1 at position 3"),
        ("(?(99999999999)a)", "invalid group reference 99999999999 at position 3"),
        ("(?(n)a)", "unknown group name 'n' at position 3"),
        ("(?(+)a)", "bad character in group name '+' at position 3"),
        ("(a)(?(1)a|b|c)", "conditional backref with more than two branches at position 11"),
        ("(a)(?(1)a", "missing ), unterminated subpattern at position 3"),
        ("a(?i)", "global flags not at the start of the expression at position 1"),
        ("(?i", "missing -, : or ) at position 3"),
        ("(?i1)", "missing -, : or ) at position 3"),
        ("(?iz)", "unknown flag at position 3"),
        ("(?L)a", "bad inline flags: cannot use 'L' flag with a str pattern at position 3"),
        ("(?au)", "bad inline flags: flags 'a', 'u' and 'L' are incompatible at position 4"),
        ("(?a)(?u)b", "ASCII and UNICODE flags are incompatible"),
        ("(?-", "missing flag at position 3"),
        ("(?-)", "missing flag at position 3"),
        ("(?-z:a)", "unknown flag at position 3"),
        ("(?-i", "missing : at position 4"),
        ("(?-iz:a)", "unknown flag at position 4"),
        ("(?-i;a)", "missing : at position 4"),
        ("(?-a:b)", "bad inline flags: cannot turn off flags 'a', 'u' and 'L' at position 4"),
        ("(?i-i:a)", "bad inline flags: flag turned on and off at position 5"),
        ("(?z)", "unknown extension ?z at position 1"),
        ("(?\\d)", "unknown extension ?\\d at position 1"),
        ("a\nb(", "missing ), unterminated subpattern at position 3 (line 2, column 2)"),
        ("(a\n", "missing ), unterminated subpattern at position 0 (line 1, column 1)"),
        ("\n\n)", "unbalanced parenthesis at position 2 (line 3, column 1)"),
        ("(?i:a", "missing ), unterminated subpattern at position 0"),
        ("(?>a", "missing ), unterminated subpattern at position 0"),
        ("(?i\\d)", "missing -, : or ) at position 3"),
        ("(?P<\u00e91>a)(?P=\u00e92)", "unknown group name '\u00e92' at position 13"),
    ];

    /// <summary>Where a pattern is found in a text.</summary>
    private static readonly (string Pattern, string Flags, string Text, string Places)[] Finds =
    [
        ("^a", "", "ba\na", ""),
        ("^a", "m", "ba\na", "3-4"),
        ("\\Aa", "m", "a\na", "0-1"),
        ("a$", "", "a\na\n", "2-3"),
        ("a$", "m", "a\na\n", "0-1 2-3"),
        ("a\\Z", "", "a\na\n", ""),
        ("a\\Z", "", "a\na", "2-3"),
        (".", "", "a\nb", "0-1 2-3"),
        (".", "s", "a\nb", "0-1 1-2 2-3"),
        ("[^b]", "", "ab\n", "0-1 2-3"),
        ("[^bc]", "", "abc\n", "0-1 3-4"),
        ("[]a]", "", "a]b", "0-1 1-2"),
        ("[^]a]", "", "a]b", "2-3"),
        ("[a-]", "", "a-b", "0-1 1-2"),
        ("[\\w-]", "", "a- ", "0-1 1-2"),
        ("a{,2}", "", "aaa", "0-2 2-3 3-3"),
        ("a{,2}b", "", "a{,2}b aab", "5-6 7-10"),
        ("a{2,}", "", "a aa aaa", "2-4 5-8"),
        ("a{", "", "a{", "0-2"),
        ("a{}", "", "a{}", "0-3"),
        ("a{1,x}", "", "a{1,x}", "0-6"),
        ("a{2}", "", "aaaaa", "0-2 2-4"),
        ("a+?b", "", "aab", "0-3"),
        ("a??b", "", "ab", "0-2"),
        ("a++b", "", "aab", "0-3"),
        ("a++a", "", "aaa", ""),
        ("(?>a+)a", "", "aaa", ""),
        ("(?>ab|a)c", "", "abc ac", "0-3 4-6"),
        ("(ab)++c", "", "ababc", "0-5"),
        ("(?>x{1,3})?x", "", "xxx", "0-1 1-2 2-3"),
        ("(?:x{1,3}+){,2}x", "", "xxx", "0-1 1-2 2-3"),
        ("(?:(?>ab?)|c)*b", "", "cab", "2-3"),
        ("a{,4000000000}", "", "aa", "0-2 2-2"),
        ("\\d+", "", "12\u0663 x", "0-3"),
        ("\\d+", "a", "12\u0663 x", "0-2"),
        ("\\D+", "", "12\u0663 x", "3-5"),
        ("\\D+", "a", "12\u0663 x", "2-5"),
        ("\\w+", "", "a\u00b2_\u203f b\u0301", "0-3 5-6"),
        ("\\w+", "a", "a\u00e9_", "0-1 2-3"),
        ("\\W+", "", "a\u203f\u0301 _\ufe4d", "1-4 5-6"),
        ("\\W+", "a", "a\u00e9_ ", "1-2 3-4"),
        ("\\s+", "", "a \u001c\u0085\u2003\u200bb", "1-5"),
        ("\\s+", "a", "a \u001c\u0009\u0085b", "1-2 3-4"),
        ("\\S+", "", "a \u001c\u0085\u2003\u200bb", "0-1 5-7"),
        ("\\S+", "a", "a \u001c\u0009\u0085b", "0-1 2-3 4-6"),
        ("[^\\W\\d]+", "", "a1\u203fb", "0-1 3-4"),
        ("[\\W\\d]+", "", "a1\u203fb ", "1-3 4-5"),
        ("[^\\S\\n]+", "", "a \n b", "1-2 3-4"),
        ("\\bfoo\\b", "", "foo food foo", "0-3 9-12"),
        ("\\bfoo\\b", "", "\u00e9foo foo\u200d", "5-8"),
        ("\\bfoo\\b", "a", "\u00e9foo foo", "1-4 5-8"),
        ("\\Boo\\b", "", "foo oo", "1-3"),
        ("\\Boo\\b", "a", "foo oo", "1-3"),
        ("(?P<n>a)(?P=n)", "", "aab", "0-2"),
        ("(a)(b)?(?(2)c|d)", "", "abc ad ac", "0-3 4-6"),
        ("(a)?(?(1)b)c", "", "abc c", "0-3 4-5"),
        ("(?P<n>a)?(?(n)b|c)", "", "ab c", "0-2 3-4"),
        ("(a)\\1", "", "aa", "0-2"),
        ("(a|b)\\1", "i", "aA bB ab", "0-2 3-5"),
        ("(?i)ab", "", "AB ab", "0-2 3-5"),
        ("(?i:a)b", "", "Ab AB", "0-2"),
        ("(?-i:a)b", "i", "aB AB", "0-2"),
        ("(?s:.)a.", "", "\na\n", ""),
        ("(?m:^)a", "", "a\na", "0-1 2-3"),
        ("(?i-m:^)a", "m", "a\nA", "0-1"),
        ("(?x) a b # c", "", "ab a b", "0-2"),
        ("(?x: a\\ b )c d", "", "a bc d", "0-6"),
        ("a # x\n b\u0009[ #]", "x", "ab  ab#", "0-3 4-7"),
        ("(?x) a |b c", "", "a bc", "0-1 2-4"),
        ("(?-x: a) b", "x", "ab  ab", "3-6"),
        ("(?#c)a(?#d)", "", "a", "0-1"),
        ("(?=a)\\w", "", "ba", "1-2"),
        ("(?!a)\\w", "", "ba", "0-1"),
        ("(?<=a)b", "", "ab b", "1-2"),
        ("(?<!a)b", "", "ab b", "3-4"),
        ("(?!)", "", "a", ""),
        (@"(a)(?<=(?>a)\b(?=[bc]))[bc]", "", "ab", ""),
        (@"(a)(?<=(?(1)a|b))c", "", "ac", "0-2"),
        (@"(?<=(?>a)[bc])z", "", "abz", "2-3"),
        (@"(?<=\ba)b", "", "ab", "1-2"),
        ("(a)(?<=\\1)b", "", "ab", "0-2"),
        ("ab|ac", "", "ab ac ad", "0-2 3-5"),
        ("a|b|[cd]", "", "abcde", "0-1 1-2 2-3 3-4"),
        ("a|a", "", "aa", "0-1 1-2"),
        ("a|[^b]", "", "abc", "0-1 2-3"),
        ("ab|cd|", "", "abcd", "0-2 2-4 4-4"),
        ("(?:)", "", "a", "0-0 1-1"),
        ("(?:a|b)", "", "ab", "0-1 1-2"),
        ("(?:ab)?c", "", "abc c", "0-3 4-5"),
        ("(?:ab){2}", "", "ababab", "0-4"),
        ("(?:a?){2}b", "", "aab", "0-3"),
        ("\\x41\\u0042\\U00000043\\103\\0", "", "ABCC\u0000", "0-5"),
        ("\\07", "", "\u0007", "0-1"),
        ("[\\101\\x42\\n]+", "", "AB\n", "0-3"),
        ("\\a\\f\\v\\r\\t\\n", "", "\u0007\u000c\u000b\u000d\u0009\n", "0-6"),
        ("[\\b]", "", "\u0008", "0-1"),
        ("\\.\\-\\\u00e9", "", ".-\u00e9", "0-3"),
        ("\\\\", "", "\\", "0-1"),
        ("\ud83d\ude00+", "", "\ud83d\ude00\ud83d\ude00", "0-4"),
        ("[\ud83d\ude00x]+", "", "x\ud83d\ude00y", "0-3"),
        ("[\ud83d\ude00]", "", "\ud83d\ude00", "0-2"),
        ("[a\ud83d\ude00-\ud83d\ude02]+", "", "a\ud83d\ude01\ud83d\ude03", "0-3"),
        ("[^\ud83d\ude00]+", "", "a\ud83d\ude00b", "0-1 3-4"),
        ("[^x\ud83d\ude00-\ud83d\ude02]", "", "ax\ud83d\ude00b", "0-1 4-5"),
        ("[\ud83d\ude00-\ud83d\ude02]", "", "\ud83d\ude01", "0-2"),
        ("[\uffff-\ud801\udc01]", "", "\ud800\udc00\ud801\udc01\ud801\udc02", "0-2 2-4"),
        ("\\U0001f600", "", "\ud83d\ude00", "0-2"),
        ("[^\ud83d\ude00-\ud83d\ude01]", "", "\ud83d\ude00b", "2-3"),
        ("(?:a|b)*c", "", "abac", "0-4"),
        ("[a-z]+@[a-z.]+", "i", "Me@There.Org", "0-12"),
        ("^\\w+@\\w+:.*\\$ $", "m", "x\nme@host:~$ ", "2-13"),
        ("(?u:\\w)", "", "\u00e9", "0-1"),
        ("(?a:\\w)\\w", "", "\u00e9a\u00e9", "1-3"),
    ];

    [Fact]
    public void A_mistake_is_told_as_in_the_reference()
    {
        foreach (var (pattern, said) in Mistakes)
        {
            var error = Record.Exception(() => PatternParser.Parse(pattern));
            Assert.Equal((pattern, said), (pattern, Assert.IsType<InvalidPatternException>(error).Said));
        }
    }

    [Fact]
    public void Sets_are_the_same_if_their_characters_are()
    {
        Part Set(string pattern) => PatternParser.Parse(pattern).Parts.Parts[0];
        Assert.Single(new HashSet<Part> { Set("[a-c1]"), Set("[a-c1]") });
        Assert.NotEqual(Set("[a-c1]"), Set("[^a-c1]"));
        Assert.NotEqual(Set("[a-c1]"), Set("[1a-c]"));
    }

    [Fact]
    public void A_character_cannot_be_named()
    {
        // This platform does not know the names, and a pattern that asks for one must not search for something else.
        Assert.Throws<InvalidPatternException>(() => PatternParser.Parse("\\N{EM DASH}"));
    }

    [Fact]
    public void A_pattern_finds_what_it_finds_in_the_reference()
    {
        foreach (var (pattern, flags, text, places) in Finds)
        {
            var found = BoundedPattern.Compile(pattern, 256, FlagsOf(flags)).Matches(text)
                .Select(match => $"{match.Index}-{match.Index + match.Length}");
            Assert.Equal((pattern, text, places), (pattern, text, string.Join(' ', found)));
        }
    }

    [Fact]
    public void Half_a_character_is_one_of_its_own() =>
        Assert.Equal(1, BoundedPattern.Compile("^\ud83d$", 2 + 1).Match("\ud83d").Length);

    internal static PatternFlags FlagsOf(string letters) => letters.Aggregate(PatternFlags.None, (flags, letter) => flags | letter switch
    {
        'i' => PatternFlags.IgnoreCase,
        'm' => PatternFlags.Multiline,
        's' => PatternFlags.DotAll,
        'x' => PatternFlags.Verbose,
        _ => PatternFlags.Ascii,
    });
}
