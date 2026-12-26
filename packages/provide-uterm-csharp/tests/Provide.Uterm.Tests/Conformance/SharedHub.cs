//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//


using System.Text.Json;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Frames;
using Provide.Uterm.Hub;

namespace Provide.Uterm.Tests.Conformance;

public sealed class SharedHub
{
    private static HijackSession? Session(JsonElement row) =>
        row.GetProperty("session_expires_at").Deserialize<double?>() is { } expiry
            ? new HijackSession { Owner = "test", HijackId = "h", LeaseExpiresAt = expiry } : null;

    [Fact]
    public void Leases()
    {
        var data = CorpusRows.Load("hub_models_golden.json");
        var now = data.GetProperty("now").GetDouble();
        foreach (var r in data.Rows("leases"))
        {
            var lease = new HijackLease
            {
                Ws = r.B("ws_present") ? "ws" : null, Session = Session(r),
                WsExpiresAt = r.GetProperty("ws_expires_at").Deserialize<double?>(),
            };
            Assert.Equal(r.B("is_idle"), lease.IsIdle);
            Assert.Equal(r.B("is_active"), lease.IsActive(now));
            Assert.Equal(r.B("is_dashboard_active"), lease.IsDashboardActive(now));
            Assert.Equal(r.B("is_rest_active"), lease.IsRestActive(now));
            Assert.Equal((r.B("rest_expired"), r.B("dash_expired")), lease.Expire(now));
            Assert.Equal(r.B("is_idle_after"), lease.IsIdle);
            r.Same("ws_after", lease.Ws);
            r.Same("ws_expires_at_after", lease.WsExpiresAt);
        }
    }

    [Fact]
    public void Limits()
    {
        var h = new TermHub();
        foreach (var r in CorpusRows.Load("hub_lease_golden.json").Rows("clamps"))
        {
            Assert.Equal(r.N("clamped"), HijackLeaseManager.ClampDashboardLease(r.N("requested")));
            h.Lease.DashboardHijackLeaseS = r.N("requested");
            Assert.Equal(r.N("via_setter"), h.Lease.DashboardHijackLeaseS);
        }
    }

    [Fact]
    public void Policy()
    {
        var policy = new Provide.Uterm.Policy.StrictPolicyEngine();
        var data = CorpusRows.Load("bridge_golden.json");
        foreach (var r in data.Rows("policy"))
            Assert.Equal(r.S("error"), policy.CanPerform(r.S("op"), r.S("role"), r.B("lease_owned"), r.B("session_active")));
        foreach (var r in data.Rows("inject"))
        {
            Assert.Equal(r.S("error"), policy.CanInject("one", r.S("lease_id"), r.S("role")));
            Assert.Equal(r.S("error_other_session"), policy.CanInject("two", r.S("lease_id"), r.S("role")));
        }
    }

    [Fact]
    public void Store()
    {
        var data = CorpusRows.Load("hub_store_golden.json");
        var clock = new ManualClock();
        clock.SetMonotonic(data.GetProperty("now").GetDouble());
        var h = new TermHub(new() { Clock = clock });
        foreach (var r in data.Rows("clamps")) Assert.Equal(r.N("clamped"), StateStore.ClampLease(r.N("lease_s")));
        foreach (var r in data.Rows("hijack"))
        {
            var state = new WorkerTermState
            {
                HijackOwner = r.B("has_owner") ? "ws" : null, HijackSession = Session(r),
                HijackOwnerExpiresAt = r.GetProperty("owner_expires_at").Deserialize<double?>(),
            };
            Assert.Equal(r.B("is_hijacked"), h.IsHijacked(state));
            Assert.Equal(r.B("is_dashboard_hijack_active"), h.IsDashboardHijackActive(state));
            Assert.Equal(r.B("has_valid_rest_lease"), h.HasValidRestLease(state));
        }
        var buffers = new StateStore(h.Registry, new object(), clock, data.N("max_buffer_chars"));
        foreach (var r in data.Rows("buffers"))
        {
            var ws = new object();
            buffers.BufferAndGetCommand(ws, r.S("prior"));
            var (command, ok) = buffers.BufferAndGetCommand(ws, r.S("data"));
            Assert.Equal(r.S("command"), ok ? command : null);
        }
    }

    [Fact]
    public void MayType()
    {
        var h = new TermHub();
        var ws = new object();
        foreach (var r in CorpusRows.Load("hub_presence_golden.json").Rows("input"))
        {
            var st = new WorkerTermState { InputMode = r.S("input_mode"), HijackOwnerExpiresAt = double.MaxValue };
            if (r.S("role") is { } role) st.Browsers[ws] = role;
            if (r.B("is_owner")) st.HijackOwner = ws;
            Assert.Equal(r.B("allowed"), h.CanSendInput(st, ws));
        }
    }

    [Fact]
    public void Rate()
    {
        foreach (var r in CorpusRows.Load("ratelimit_golden.json").Rows("buckets"))
        {
            var clock = new ManualClock();
            var bucket = new TokenBucket(r.GetProperty("rate").GetDouble(), r.GetProperty("burst").Deserialize<double?>(), clock);
            var verdicts = new List<bool>();
            foreach (var step in r.Rows("script"))
            {
                clock.SetMonotonic(clock.Monotonic() + step[0].GetDouble());
                for (var i = 0; i < step[1].GetInt32(); i++) verdicts.Add(bucket.Allow());
            }
            r.Same("verdicts", verdicts);
        }
    }

    [Fact]
    public void Wire()
    {
        foreach (var (file, rows, raw) in new[]
        {
            ("hub_frames_golden.json", "frames", "input"),
            ("hub_router_golden.json", "browser_frames", "term"),
        })
            foreach (var r in CorpusRows.Load(file).Rows(rows))
            {
                var message = (Dictionary<string, object?>)FrameCodec.JsonToObject(r.GetProperty("message"))!;
                var encoded = message.GetValueOrDefault("type") as string == raw
                    ? ControlChannelCodec.EncodeTerminalData(message.GetValueOrDefault("data") as string ?? "")
                    : ControlChannelCodec.EncodeControlFrame(message);
                Assert.Equal(r.S("encoded"), encoded);
            }
    }

    [Fact]
    public void Frames()
    {
        var frames = CorpusRows.Load("frames_golden.json");
        foreach (var r in frames.Rows("error")) r.Same("frame", JsonSerializer.Deserialize<JsonElement>(
            FrameCodec.EncodeFrame(FrameBuilders.MakeErrorFrame(r.S("message")))));
        foreach (var r in frames.Rows("term")) r.Same("frame", JsonSerializer.Deserialize<JsonElement>(
            FrameCodec.EncodeFrame(FrameBuilders.MakeTermFrame(r.S("data"), r.GetProperty("ts").GetDouble()))));
        foreach (var r in CorpusRows.Load("hubframes_golden.json").Rows("frames"))
        {
            var frame = r.GetProperty("frame");
            if (frame.S("type") is "hello" or "not_hello" or "custom") continue;
            var parsed = FrameCodec.DecodeFrame(frame.GetRawText());
            Assert.Equal(frame.S("type"), JsonSerializer.Deserialize<JsonElement>(FrameCodec.EncodeFrame(parsed)).S("type"));
        }
    }

    [Fact]
    public async Task Checkpoints()
    {
        foreach (var r in CorpusRows.Load("hijackable_golden.json").Rows("steps"))
        {
            var gate = new Bridge.Hijackable();
            gate.SetHijacked(r.B("hijacked"));
            var requests = r.GetProperty("requests").Deserialize<int[]>()!;
            if (requests.Length == 0) gate.RequestStep();
            else foreach (var n in requests) gate.RequestStep(n);
            for (var i = 0; i < r.N("tokens"); i++) await gate.AwaitIfHijacked().WaitAsync(TimeSpan.FromSeconds(2));
            var next = gate.AwaitIfHijacked();
            Assert.Equal(!r.B("hijacked"), next.IsCompleted);
            gate.SetHijacked(false);
            await next;
        }
    }
}
