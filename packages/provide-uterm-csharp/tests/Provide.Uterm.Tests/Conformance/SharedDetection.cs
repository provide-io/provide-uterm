//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Detection;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;

namespace Provide.Uterm.Tests.Conformance;

public sealed class SharedDetection
{
    [Fact]
    public void Exclusions()
    {
        foreach (var row in CorpusRows.Load("detector_golden.json").Rows("negative"))
        {
            var detector = new Detector();
            foreach (var pattern in row.Rows("patterns"))
                detector.AddPattern(ControlChannelCodec.JsonElementToDictionary(pattern));
            var result = detector.Detect(new Dictionary<string, object?> { ["screen"] = row.S("screen") });
            Assert.Equal(row.B("matched"), result != null);
            Assert.Equal(row.S("prompt_id"), result?.PromptId);
        }
    }

    [Fact]
    public void Engine_rules()
    {
        var data = CorpusRows.Load("engine_golden.json");
        var detector = new Detector();
        foreach (var prompt in data.GetProperty("rules").Rows("prompts"))
            detector.AddPattern(ControlChannelCodec.JsonElementToDictionary(prompt));
        foreach (var row in data.Rows("sync"))
        {
            var actual = detector.Detect(new Dictionary<string, object?> { ["screen"] = row.S("screen") });
            var expected = row.GetProperty("detection");
            if (expected.ValueKind == JsonValueKind.Null) Assert.Null(actual);
            else
            {
                Assert.Equal(expected.S("prompt_id"), actual?.PromptId);
                Assert.Equal(expected.S("input_type"), actual?.InputType);
                expected.Same("kv_data", actual!.KvData);
            }
        }
    }

    [Fact]
    public void Bind_posture()
    {
        foreach (var row in CorpusRows.Load("posture_golden.json").Rows("postures"))
        {
            var host = row.GetProperty("overrides").TryGetProperty("server__host", out var key)
                ? key.GetString()! : "127.0.0.1";
            Assert.Equal(row.GetProperty("result").B("is_loopback"), StartupAuth.IsLoopback(host));
        }
    }

    [Fact]
    public void Tail_regions()
    {
        foreach (var row in CorpusRows.Load("detector_golden.json").Rows("region"))
            Assert.Equal((row.S("region"), row.B("cursor_in_region")),
                Detector.Region(row.S("screen"), row.N("cursor_y"), row.N("tail_lines")));
    }

    [Fact]
    public void Pattern_modes()
    {
        foreach (var row in CorpusRows.Load("rules_golden.json").Rows("regex_modes"))
            Assert.Equal(row.S("regex"), Detector.RuleRegex(row.S("pattern"), row.S("mode")));
        foreach (var row in CorpusRows.Load("pyescape_golden.json").Rows("escape"))
            Assert.Equal(row.S("escaped"), Detector.RuleRegex(row.S("value"), "contains"));
    }
}
