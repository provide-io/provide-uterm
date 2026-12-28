//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using Provide.Uterm.Audit;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.ControlPlane;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests;

/// <summary>
/// What a server writes to its audit log and how it goes on with one after a restart,
/// against testdata/auditchain_golden.json, a copy of the TypeScript corpus that
/// gen_auditchain_golden.py records from Python.
/// </summary>
public sealed partial class AuditChainFileTests : IDisposable
{
    private const string Corpus = "auditchain_golden.json";

    private readonly string _directory = Directory.CreateTempSubdirectory("uterm-audit-").FullName;

    public void Dispose() => Directory.Delete(_directory, recursive: true);

    private string Log => Path.Combine(_directory, "audit.log");

    /// <summary>What a trail says of its chain, by the first word of each message, and what it records.</summary>
    private sealed class Heard
    {
        public List<string> Logged { get; } = [];

        public List<IReadOnlyDictionary<string, object?>> Actions { get; } = [];

        public AuditTrail Trail() => new() { OnAction = Actions.Add, OnLog = (level, message) => Logged.Add($"{level} {message}") };

        public object? Detail(string action, string name) => Actions.Where(a => action.Equals(a["action"]))
            .Select(a => ((IReadOnlyDictionary<string, object?>)a["detail"]!)[name]).SingleOrDefault();
    }

    // The parser has no text with half a surrogate pair, so one travels in the private use area.
    [GeneratedRegex(@"\\u(d[89a-f][0-9a-f]{2})")]
    private static partial Regex Surrogate();

    private static object? Value(string json)
    {
        var text = Surrogate().Replace(json, m => $"\\u{Convert.ToInt32(m.Groups[1].Value, 16) - 0xD800 + 0xE000:x4}");
        using var document = JsonDocument.Parse($"{{\"v\":{text}}}", new JsonDocumentOptions { MaxDepth = int.MaxValue });
        return Restored(ControlChannelCodec.JsonElementToDictionary(document.RootElement)["v"]);
    }

    private static string Restored(string text) =>
        string.Concat(text.Select(c => c is >= '\ue000' and < '\ue800' ? (char)(c - 0xE000 + 0xD800) : c));

    private static object? Restored(object? value) => value switch
    {
        string text => Restored(text),
        IDictionary<string, object?> map => map.ToDictionary(entry => Restored(entry.Key), entry => Restored(entry.Value)),
        IEnumerable<object?> list => list.Select(Restored).ToList(),
        _ => value,
    };

    [Fact]
    public void What_is_written_can_be_verified()
    {
        foreach (var row in Rows(Corpus, "written", 10))
        {
            var path = Path.Combine(_directory, Guid.NewGuid().ToString("N"));
            var chain = new AuditChainFile(path)
            {
                Now = () => row.GetProperty("ts").GetDouble(), MonotonicNs = () => row.GetProperty("mono_ns").GetInt64(),
            };
            chain.Append(
                Text(row, "action")!,
                principal: (string)Value(Text(row, "principal_json")!)!,
                detail: (Dictionary<string, object?>)Value(Text(row, "detail_json")!)!,
                tenantId: Text(row, "tenant_id"),
                sessionTenantId: Text(row, "session_tenant_id"));
            var (expected, line) = (JsonElement.Parse(Text(row, "line")!), JsonElement.Parse(File.ReadAllText(path)));
            Assert.True(JsonElement.DeepEquals(expected, line), $"{Text(row, "name")}: {line}");
            Assert.True(AuditChain.VerifyAuditLog(path, chain.Head).Ok);
        }
    }

    /// <summary>What no line can say is said as text, or not at all, and the log still verifies.</summary>
    [Fact]
    public void A_detail_that_JSON_cannot_say_does_not_break_the_log()
    {
        var chain = new AuditChainFile(Log);
        foreach (var value in new object[] { double.PositiveInfinity, this, new Dictionary<string, object?> { ["\ud800"] = 1, ["\udfff"] = 2 } })
        {
            chain.Append("a", detail: new Dictionary<string, object?> { ["v"] = value });
        }

        Assert.True(AuditChain.VerifyAuditLog(Log, chain.Head).Ok);
        Assert.Equal(
            ["""{"v":Infinity}""", "it has no JSON form", """{"v":{"\ud800":1,"\udfff":2}}"""],
            File.ReadLines(Log).Select(line => Text(JsonElement.Parse(line).GetProperty("detail"), "unrepresentable")));
    }

    [Fact]
    public void The_log_is_only_for_its_owner_also_when_it_was_not()
    {
        File.WriteAllText(Log, "");
        if (!OperatingSystem.IsWindows()) File.SetUnixFileMode(Log, UnixFileMode.UserWrite | UnixFileMode.OtherRead);
        foreach (var path in new[] { Log, Log + "2" })
        {
            var before = DateTimeOffset.UtcNow.ToUnixTimeSeconds();
            new AuditChainFile(path).Append("a");
            if (!OperatingSystem.IsWindows()) Assert.Equal(UnixFileMode.UserRead | UnixFileMode.UserWrite, File.GetUnixFileMode(path));
            var record = JsonElement.Parse(File.ReadAllText(path));
            Assert.InRange(record.GetProperty("ts").GetDouble(), before, before + 60);
            Assert.True(record.GetProperty("mono_ns").GetInt64() > 0);
        }
    }

    [Theory]
    [InlineData("startup", 15)]
    [InlineData("torn", 18)]
    public async Task A_restart_goes_on_with_what_there_is_and_says_what_is_wrong(string section, int count)
    {
        foreach (var row in Rows(Corpus, section, count))
        {
            File.Delete(Log);
            if (Text(row, "lines") is { } lines) await File.WriteAllTextAsync(Log, lines);
            var engine = new MemoryEngine();
            var kept = row.GetProperty("head");
            if (kept.ValueKind == JsonValueKind.Array) await engine.SetAuditHeadAsync(kept[0].GetInt64(), kept[1].GetString()!);

            var heard = new Heard();
            await heard.Trail().ResumeAsync(Log, engine);
            var name = Text(row, "name");
            Assert.Equal((name, Text(row, "alarm")), (name, heard.Detail("audit.chain_integrity_alarm", "reason")));
            Assert.Equal(Text(row, "alarm") is null ? 0 : 1, heard.Logged.Count(said => said.StartsWith("error audit_chain_integrity_alarm ", StringComparison.Ordinal)));
            var ahead = row.GetProperty("ahead").GetInt64();
            var resumed = row.GetProperty("resumed_seq").GetInt64();
            Assert.Equal(
                ahead == 0 ? [] : [$"warn audit_chain_ahead_of_checkpoint checkpoint_seq={resumed - ahead} head_seq={resumed}: the last run did not shut down cleanly"],
                heard.Logged.Where(said => said.Contains("ahead_of_checkpoint", StringComparison.Ordinal)));

            var cut = row.TryGetProperty("cut", out var text) ? text.GetString() : null;
            Assert.Equal((name, cut), (name, heard.Detail("audit.torn_record_cut", "text")));
            var log = File.Exists(Log) ? await File.ReadAllTextAsync(Log) : null;
            var before = row.TryGetProperty("log", out var left) ? left.GetString() : Text(row, "lines");
            // The cut itself is the first record behind what is left.
            Assert.Equal(before, cut is null ? log : log![..before!.Length]);
            if (Text(row, "alarm") is null && log is not null) Assert.Equal(resumed + (cut is null ? 0 : 1), AuditChain.VerifyAuditLog(Log).HeadSeq ?? 0);
        }
    }

    /// <summary>A torn write cuts at most the last character: any other bytes that are no text are no part of a record.</summary>
    [Fact]
    public async Task Only_what_a_torn_write_can_leave_is_cut_off()
    {
        foreach (var row in Rows(Corpus, "torn_bytes", 7))
        {
            await File.WriteAllBytesAsync(Log, Convert.FromHexString(Text(row, "lines_hex")!));
            var engine = new MemoryEngine();
            await engine.SetAuditHeadAsync(row.GetProperty("head")[0].GetInt64(), row.GetProperty("head")[1].GetString()!);
            var heard = new Heard();
            await heard.Trail().ResumeAsync(Log, engine);
            var name = Text(row, "name");
            Assert.Equal(
                (name, Text(row, "alarm"), Text(row, "cut")),
                (name, heard.Detail("audit.chain_integrity_alarm", "reason"), heard.Detail("audit.torn_record_cut", "text")));
            // The cut itself is the first record behind what is left.
            var left = Convert.FromHexString(Text(row, "log_hex")!);
            var log = await File.ReadAllBytesAsync(Log);
            Assert.Equal(left, Text(row, "cut") is null ? log : log[..left.Length]);
            if (Text(row, "alarm") is null) Assert.Equal(row.GetProperty("resumed_seq").GetInt64() + 1, AuditChain.VerifyAuditLog(Log).HeadSeq);
        }
    }

    /// <summary>A disk that fails when it is told to.</summary>
    private sealed class FailingFile(string path, Queue<string> failures) : FileStream(path, FileMode.OpenOrCreate, FileAccess.Write, FileShare.ReadWrite, 0)
    {
        private void MayFail(string operation)
        {
            if (failures.TryPeek(out var next) && next == operation) throw new IOException("no space: " + failures.Dequeue());
        }

        public override void Write(ReadOnlySpan<byte> buffer)
        {
            if (failures.TryPeek(out var next) && next == "write") base.Write(buffer[..10]);
            MayFail("write");
            base.Write(buffer);
        }

        public override void Flush(bool flushToDisk)
        {
            base.Flush(flushToDisk);
            MayFail("sync");
        }

        public override void SetLength(long value)
        {
            MayFail("cut");
            base.SetLength(value);
        }
    }

    /// <summary>
    /// A record that was not written whole is taken back, and while that fails nothing
    /// is written: behind half a line no record could be read.
    /// </summary>
    [Fact]
    public void A_disk_that_fails_leaves_only_whole_records()
    {
        var failures = new Queue<string>();
        var chain = new AuditChainFile(Log) { Open = path => new FailingFile(path, failures) };
        chain.Append("first");
        var whole = File.ReadAllText(Log);

        foreach (var failure in new[] { "write", "sync" })
        {
            failures.Enqueue(failure);
            Assert.Equal("no space: " + failure, Assert.Throws<IOException>(() => chain.Append("lost")).Message);
            Assert.Equal((whole, 1), (File.ReadAllText(Log), chain.Head.Seq));
        }

        foreach (var failure in new[] { "write", "cut", "cut" }) failures.Enqueue(failure);
        Assert.Equal("no space: cut", Assert.Throws<IOException>(() => chain.Append("lost")).Message);
        Assert.Equal("no space: cut", Assert.Throws<IOException>(() => chain.Append("refused")).Message);
        Assert.Equal(whole.Length + 10, File.ReadAllText(Log).Length);

        chain.Append("second");
        chain.Append("third");
        Assert.True(AuditChain.VerifyAuditLog(Log, chain.Head).Ok);
        Assert.Equal(["first", "second", "third"], File.ReadLines(Log).Select(line => Text(JsonElement.Parse(line), "action")));
    }

    [Fact]
    public async Task Records_written_at_once_are_one_chain()
    {
        var chain = new AuditChainFile(Log);
        await Task.WhenAll(Enumerable.Range(0, 8).Select(who => Task.Run(() =>
        {
            for (var i = 0; i < 5; i++) chain.Append("a", principal: $"p{who}");
        })));
        Assert.Equal((true, 40L), (AuditChain.VerifyAuditLog(Log, chain.Head).Ok, chain.Head.Seq));
    }

    /// <summary>What begins like the next record is left alone if it can be no part of one.</summary>
    [Theory]
    [InlineData("""{"seq":1,"ts":1.0,"detail":{"a":["}\"]"]}""", true)]
    [InlineData("""{"seq":1,"ts":1.0,"detail":{"a":["}\"]"]}}""", false)]
    [InlineData("""{"seq":1,"ts":NaN}""", false)]
    [InlineData("""{"seq":2,"ts":""", false)]
    [InlineData("", false)]
    public void Only_a_part_of_the_next_record_is_cut_off(string line, bool cut)
    {
        File.WriteAllText(Log, line);
        Assert.Equal(cut ? line : null, AuditChainFile.CutTornRecord(Log, null) is { } torn ? Encoding.UTF8.GetString(torn) : null);
        Assert.Equal(cut ? "" : line, File.ReadAllText(Log));

        var deep = """{"seq":1,"ts":1.0,"detail":""" + new string('[', AuditChain.MaxRecordDepth);
        File.WriteAllText(Log, deep);
        Assert.Null(AuditChainFile.CutTornRecord(Log, null));
    }

    /// <summary>An action goes on when it cannot be audited, and the log says so.</summary>
    [Fact]
    public async Task A_log_that_cannot_be_written_stops_nobody()
    {
        var heard = new Heard();
        var trail = heard.Trail();
        trail.Record("before");
        await trail.KeepHeadAsync();
        Assert.Empty(heard.Logged);

        await trail.ResumeAsync(Path.Combine(_directory, "nowhere", "audit.log"), new MemoryEngine());
        trail.Record("session.create", principal: "ada", sessionId: "s1", sourceIp: "203.0.113.7");
        Assert.Equal("error audit_chain_append_failed error=DirectoryNotFoundException", Assert.Single(heard.Logged));
        Assert.Equal(["before", "session.create"], heard.Actions.Select(action => action["action"]));
        Assert.Equal(("ada", "s1", "203.0.113.7"), (heard.Actions[1]["principal"], heard.Actions[1]["session_id"], heard.Actions[1]["source_ip"]));
    }

    /// <summary>
    /// A server keeps the head of its chain while it runs, so that a restart knows a log
    /// that was cut off, and once more when it ends, so that the next one does not think
    /// it crashed.
    /// </summary>
    [Fact]
    public async Task A_server_keeps_the_head_of_its_chain_and_checks_it_when_it_starts()
    {
        var engine = new MemoryEngine();
        async Task<Heard> RunAsync(Func<AuditTrail, Task> work)
        {
            var heard = new Heard();
            var trail = heard.Trail();
            await using var server = await C100Server.StartAsync(new C100Server.Options
            {
                Configure = cfg =>
                {
                    cfg.Audit = new AuditConfig { ChainEnabled = true, ChainFile = Log };
                    cfg.ControlPlane.ReapIntervalS = 1;
                },
                Deps = (cfg, hub) => C100Server.Default(cfg, hub, audit: trail, controlPlane: engine),
            });
            await work(trail);
            return heard;
        }

        var first = await RunAsync(async trail =>
        {
            trail.Record("one");
            using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(10));
            while ((await engine.GetAuditHeadAsync())!.Seq < 1) await Task.Delay(20, limit.Token);
            trail.Record("two");
        });
        Assert.Empty(first.Logged);
        Assert.Equal(2, (await engine.GetAuditHeadAsync())!.Seq);
        Assert.Empty((await RunAsync(_ => Task.CompletedTask)).Logged);

        await File.WriteAllLinesAsync(Log, (await File.ReadAllLinesAsync(Log))[..1]);
        var last = await RunAsync(_ => Task.CompletedTask);
        Assert.Equal("head mismatch — log truncated or rolled back", last.Detail("audit.chain_integrity_alarm", "reason"));
    }

    /// <summary>A control plane that fails is no reason to stop either.</summary>
    [Fact]
    public async Task A_head_that_cannot_be_kept_is_logged()
    {
        var engine = new SqliteEngine(Path.Combine(_directory, "db"));
        await engine.OpenAsync();
        await engine.MigrateAsync();
        var heard = new Heard();
        var trail = heard.Trail();
        await trail.ResumeAsync(Log, engine);
        await engine.CloseAsync();
        await trail.KeepHeadAsync();
        Assert.Equal("error audit_head_checkpoint_error error=SqliteConnectionException", Assert.Single(heard.Logged));
    }

    /// <summary>
    /// Another program that reads the log keeps everybody from mending it, root too, whom
    /// the mode of a file does not stop.
    /// </summary>
    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task A_log_that_cannot_be_mended_raises_the_alarm_and_stops_nobody(bool inUse)
    {
        if (!inUse && (OperatingSystem.IsWindows() || Environment.UserName == "root")) return;
        await File.WriteAllTextAsync(Log, """{"seq":1,"ts":1.0,"mono""");
        using var reader = inUse ? File.OpenRead(Log) : null;
        if (!inUse) File.SetUnixFileMode(Log, UnixFileMode.UserRead);
        var heard = new Heard();
        await heard.Trail().ResumeAsync(Log, new MemoryEngine());
        Assert.Equal(["warn audit_chain_not_mended", "error audit_chain_integrity_alarm"], heard.Logged.Select(said => said[..said.LastIndexOf(said.Contains("reason=") ? " reason=" : " error=", StringComparison.Ordinal)]));
        Assert.Contains(heard.Logged[0], new[]
        {
            "warn audit_chain_not_mended error=IOException",
            "warn audit_chain_not_mended error=UnauthorizedAccessException",
        });
    }
}
