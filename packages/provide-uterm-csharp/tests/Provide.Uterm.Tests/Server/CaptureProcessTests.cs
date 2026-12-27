//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using Provide.Uterm.Platform;
using Provide.Uterm.Server;

namespace Provide.Uterm.Tests.Server;

public sealed class CaptureProcessTests
{
    [Fact]
    public void Reading_login_identity_tolerates_parentheses_and_a_process_disappearing()
    {
        var dir = Directory.CreateTempSubdirectory("proc-");
        try
        {
            var tree = new LinuxProcessTree(dir.FullName);
            var folder = Directory.CreateDirectory(Path.Combine(dir.FullName, "27"));
            var path = Path.Combine(folder.FullName, "stat");
            const string prefix = "27 (a (b) c) S 15 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 ";
            File.WriteAllText(path, prefix + "21345678901 21 22");
            Assert.Equal(21345678901L, tree.StartTicks(27));
            foreach (var bad in new[] { "27", "27 (a) S 15", prefix + "-1", prefix + "invalid" })
            {
                File.WriteAllText(path, bad);
                Assert.Null(tree.StartTicks(27));
            }
            File.Delete(path);
            Assert.Null(tree.StartTicks(27));
            Assert.Null(tree.StartTicks(-1));
        }
        finally { dir.Delete(true); }
    }

    [Fact]
    public void Only_a_bounded_chain_of_parent_processes_can_identify_a_login()
    {
        var dir = Directory.CreateTempSubdirectory("proc-");
        try
        {
            var tree = new LinuxProcessTree(dir.FullName);
            void Parent(int pid, string text)
            {
                var folder = Directory.CreateDirectory(Path.Combine(dir.FullName, pid.ToString(System.Globalization.CultureInfo.InvariantCulture)));
                File.WriteAllText(Path.Combine(folder.FullName, "status"), "Name: child\n" + text + "\n");
            }
            Assert.True(tree.BelongsTo(27, 27));
            Assert.False(tree.BelongsTo(0, 0));
            Assert.False(tree.BelongsTo(999, 27));
            Parent(42, "PPid:\t36");
            Parent(36, "PPid:\t27");
            Assert.True(tree.BelongsTo(42, 27));
            foreach (var invalid in new[] { "PPid: 42", "PPid: 0", "PPid: unknown", "Pid: 27" })
            {
                Parent(36, invalid);
                Assert.False(tree.BelongsTo(42, 27));
            }
        }
        finally { dir.Delete(true); }
    }

    [Fact]
    public void Enumeration_recognises_only_numeric_login_records_and_refuses_links()
    {
        if (OperatingSystem.IsWindows()) return;
        var dir = Directory.CreateTempSubdirectory("pam-");
        try
        {
            const string json = """{"event":"open","username":"ada","pid":27}""";
            var file = Path.Combine(dir.FullName, "uterm-cap-27.login");
            File.WriteAllText(file, json);
            File.SetUnixFileMode(file, (UnixFileMode)384);
            File.WriteAllText(Path.Combine(dir.FullName, "uterm-cap-other.login"), json);
            File.CreateSymbolicLink(Path.Combine(dir.FullName, "uterm-cap-28.login"), file);
            var warnings = new List<string>();
            var rows = CaptureAdopt.LoginFiles(dir.FullName, warnings.Add).ToArray();
            Assert.Equal(["pam_capture_adopt_skipped pid=28 reason=record_unreadable"], warnings);
            Assert.Equal([27, 28], rows.Select(row => row.Item1));
            Assert.Equal(UnixFiles.User == 0, rows[0].Item2 is not null);
            Assert.Null(rows[1].Item2);
            using var allowed = new MemoryStream(Encoding.UTF8.GetBytes(json));
            Assert.Equal("ada", PamEvent.Read(allowed)!.Username);
            using var tooMuch = new MemoryStream(Encoding.UTF8.GetBytes(json.PadRight(PamEvent.MaxBytes + 1)));
            Assert.Null(PamEvent.Read(tooMuch));
        }
        finally { dir.Delete(true); }
    }
}
