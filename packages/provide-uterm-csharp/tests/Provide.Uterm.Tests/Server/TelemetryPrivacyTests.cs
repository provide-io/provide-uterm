//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Microsoft.AspNetCore.Http;
using Microsoft.AspNetCore.Routing;
using Microsoft.AspNetCore.Routing.Patterns;
using Provide.Telemetry;
using Provide.Uterm.Audit;
using Provide.Uterm.ControlPlane;
using Provide.Uterm.Manager;
using Provide.Uterm.Server;
using Provide.Uterm.ServerConfig;
using FileIoHelpers = Provide.Uterm.FileIo.FileIo;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.Server;

[Collection("UTERM_TEST_MODE")]
public sealed class TelemetryPrivacyTests
{
    private const string Canary = "synthetic_private_value";
    private const string Template = "/worker/{workerId}/hijack/{hijackId}/gui/vnc";

    private static DefaultHttpContext Request(bool matched)
    {
        var context = new DefaultHttpContext();
        context.Request.Method = matched ? "GET" : Canary;
        context.Request.Path = $"/worker/{Canary}/hijack/{Canary}/gui/vnc";
        context.Request.QueryString = new QueryString($"?token={Canary}");
        context.Request.Headers.Authorization = $"Bearer {Canary}";
        if (matched) context.SetEndpoint(new RouteEndpoint(_ => Task.CompletedTask,
            RoutePatternFactory.Parse(Template), 0, EndpointMetadataCollection.Empty, Canary));
        return context;
    }

    [Fact]
    public async Task Startup_warnings_preserve_the_configuration_name_but_omit_session_and_address()
    {
        var record = await CaptureAsync(async () =>
        {
            var cfg = UtermServerConfig.Default();
            cfg.Server.Host = "127.0.0.1";
            cfg.Auth.Mode = "header";
            cfg.Auth.HeaderModeAcknowledged = true;
            cfg.Auth.TrustedProxyIps = ["192.0.2.101"];
            cfg.Auth.WorkerBearerToken = "synthetic-worker";
            cfg.Unserved = [new("sessions.created_at", new(SettingKind.Text, SettingHandling.Warned), Canary)];
            var (server, _) = ServerFactory.CreateFromConfig(cfg);
            await server.DisposeAsync();
            var manager = new ManagerConfig { Host = Canary };
            Assert.Null(ManagerAuth.TokenFor(manager, key => key == "UTERM_MANAGER_ALLOW_UNAUTHENTICATED" ? "1" : null));
        });
        Assert.Contains("sessions.created_at", record);
        Assert.Contains("api_token_auth_disabled", record);
        Assert.Contains("auth_mode=header", record);
        Assert.DoesNotContain("192.0.2.101", record);
        Assert.DoesNotContain(Canary, record);
    }

    [Fact]
    public async Task Hub_diagnostics_keep_known_categories_and_drop_identifiers_and_untrusted_fields()
    {
        var cfg = UtermServerConfig.Default();
        cfg.Server.Host = "127.0.0.1";
        cfg.Server.Port = 0;
        cfg.Auth.Mode = "jwt";
        cfg.Auth.JwtPublicKeyPem = new string('a', 48);
        cfg.Auth.WorkerBearerToken = "synthetic-worker";
        var (server, _) = ServerFactory.CreateFromConfig(cfg);
        await using (server)
        {
            var record = await CaptureAsync(() =>
            {
                var hub = server.HubForTests;
                hub.Log("warning", $"tunnel_bad_http_frame worker_id={Canary} error={Canary}");
                hub.Log("error", $"webhook_auth_failed url=https://example.invalid/{Canary}");
                hub.Log("warning", Canary);
                hub.EmitTelemetry("rate_limit.triggered", Canary, Canary, Canary,
                    new() { ["client_id"] = Canary, ["limit_type"] = "rest_acquire", ["other"] = Canary });
                hub.EmitTelemetry("auth.denied", Canary, metadata: new() { ["status"] = 403, ["reason"] = Canary });
                hub.EmitTelemetry("hijack.expired", Canary, metadata: new() { ["hijack_type"] = "dashboard" });
                hub.EmitTelemetry("session.registered", Canary, metadata: new() { ["session_type"] = "browser" });
                hub.EmitTelemetry("session.disconnected", Canary);
                hub.EmitTelemetry(Canary, Canary, metadata: new()
                {
                    ["status"] = Canary, ["limit_type"] = Canary, ["session_type"] = Canary, ["hijack_type"] = Canary,
                });
                return Task.CompletedTask;
            });
            foreach (var expected in new[] { "tunnel_bad_http_frame", "webhook_auth_failed", "rate_limit.triggered",
                "rest_acquire", "403", "dashboard", "browser", "session.disconnected" })
                Assert.Contains(expected, record);
            Assert.DoesNotContain(Canary, record);
        }
    }

    [Fact]
    public async Task Audit_append_diagnostics_omit_action_and_path_while_audit_records_keep_context()
    {
        using var fixture = await ReadSpecAsync("hosted_diagnostics.json");
        var marker = fixture.RootElement.GetProperty("marker").GetString()!;
        var message = fixture.RootElement.GetProperty("error_detail").GetString()!;
        var action = $"session.{marker}";
        var detail = new Dictionary<string, object?> { ["note"] = message };
        var actions = new List<IReadOnlyDictionary<string, object?>>();
        var trail = new AuditTrail { OnAction = actions.Add };
        var root = Directory.CreateTempSubdirectory();
        try
        {
            var directory = Path.Combine(root.FullName, marker);
            var path = Path.Combine(directory, "audit.log");
            await trail.ResumeAsync(path, new MemoryEngine());
            var diagnostic = await CaptureAsync(() =>
            {
                trail.Record(action, principal: marker, detail: detail);
                return Task.CompletedTask;
            });
            var attributed = Assert.Single(actions);
            Assert.Equal(action, attributed["action"]);
            Assert.Equal(marker, attributed["principal"]);
            Assert.Equal(message, Assert.IsAssignableFrom<IReadOnlyDictionary<string, object?>>(attributed["detail"])["note"]);

            Directory.CreateDirectory(directory);
            trail.Record(action, principal: marker, detail: detail);
            Assert.True(AuditChain.VerifyAuditLog(path).Ok);
            var saved = System.Text.Json.JsonElement.Parse(await File.ReadAllTextAsync(path));
            Assert.Equal(action, saved.GetProperty("action").GetString());
            Assert.Equal(marker, saved.GetProperty("principal").GetString());
            Assert.Equal(message, saved.GetProperty("detail").GetProperty("note").GetString());

            Assert.Contains("audit_chain_append_failed", diagnostic);
            Assert.Contains(nameof(DirectoryNotFoundException), diagnostic);
            Assert.DoesNotContain(marker, diagnostic);
            Assert.DoesNotContain(message, diagnostic);
        }
        finally { root.Delete(true); }
    }

    [Fact]
    public async Task Private_file_warning_omits_path_and_exception_text()
    {
        if (OperatingSystem.IsWindows()) return;
        var directory = Directory.CreateTempSubdirectory();
        var path = Path.Combine(directory.FullName, Canary);
        var original = FileIoHelpers.ApplyUnixFileMode;
        try
        {
            await File.WriteAllTextAsync(path, "");
            File.SetUnixFileMode(path, UnixFileMode.UserRead | UnixFileMode.OtherRead);
            FileIoHelpers.ApplyUnixFileMode = (_, _) => throw new UnauthorizedAccessException(Canary);
            var record = await CaptureAsync(() =>
            {
                FileIoHelpers.KeepToOwner(path);
                return Task.CompletedTask;
            });
            Assert.Contains("others_may_use_private_file", record);
            Assert.Contains(nameof(UnauthorizedAccessException), record);
            Assert.DoesNotContain(Canary, record);
        }
        finally
        {
            FileIoHelpers.ApplyUnixFileMode = original;
            directory.Delete(true);
        }
    }

    [Fact]
    public async Task Kestrel_preserves_the_route_and_parent_without_logging_the_worker_or_query()
    {
        const string parent = "2222222222222222";
        var record = await CaptureAsync(async () =>
        {
            await using var server = await C100Server.StartAsync();
            using var http = new HttpClient(new SocketsHttpHandler { ActivityHeadersPropagator = null })
            {
                BaseAddress = new Uri(server.BaseUrl),
            };
            http.DefaultRequestHeaders.Add("traceparent", $"00-{new string('b', 32)}-{parent}-01");
            http.DefaultRequestHeaders.Add("baggage", $"session_id={Canary}");
            using var response = await http.GetAsync($"/ws/worker/{Canary}/term?token={Canary}");
            Assert.Equal(400, (int)response.StatusCode);
        });
        Assert.Contains("/ws/worker/{workerId}/term", record);
        Assert.Contains(parent, record);
        Assert.DoesNotContain(Canary, record);
    }

    private static async Task<System.Text.Json.JsonDocument> ReadSpecAsync(string name)
    {
        var directory = new DirectoryInfo(AppContext.BaseDirectory);
        while (!File.Exists(Path.Combine(directory.FullName, "spec", name)))
            directory = directory.Parent ?? throw new FileNotFoundException($"Missing test fixture {name}");
        return System.Text.Json.JsonDocument.Parse(await File.ReadAllTextAsync(
            Path.Combine(directory.FullName, "spec", name)));
    }

    [Fact]
    public async Task A_single_valid_traceparent_flows_only_within_its_request()
    {
        using var rows = await ReadSpecAsync("telemetry_trace.json");
        Assert.Equal(25, rows.RootElement.GetArrayLength());
        foreach (var row in rows.RootElement.EnumerateArray())
        {
            var headers = row.GetProperty("headers").EnumerateArray().Select(value => value.GetString()!).ToArray();
            var accepted = row.GetProperty("accepted").GetBoolean();
            var expected = accepted ? headers.Single() : "";
            var context = Request(true);
            context.Request.Headers["traceparent"] = headers;
            context.Request.Headers["tracestate"] = "private=" + Canary;
            context.Request.Headers["baggage"] = "private=" + Canary;
            var before = Context.GetPropagationContext().Traceparent;
            var middleware = new TelemetryMiddleware(async _ =>
            {
                await Task.Yield();
                var bound = Context.GetPropagationContext();
                Assert.Equal(expected, bound.Traceparent);
                Assert.Empty(bound.Tracestate);
                Assert.Empty(bound.Baggage);
                if (!accepted) return;
                var local = ProvideTelemetry.GetTraceContext();
                Assert.Equal(expected[3..35], local.TraceId);
                Assert.Equal(expected[36..52], bound.SpanID);
                Assert.NotEqual(bound.SpanID, local.SpanId);
            });
            var record = await CaptureAsync(() => middleware.InvokeAsync(context));
            Assert.DoesNotContain(Canary, record);
            Assert.Equal(accepted, record.Contains("parent_span_id", StringComparison.Ordinal));
            Assert.Equal(accepted, record.Contains("trace_flags", StringComparison.Ordinal));
            if (accepted) Assert.Contains(expected[36..52], record);
            Assert.Equal(before, Context.GetPropagationContext().Traceparent);
        }
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task Http_logs_use_only_the_route_template_or_a_fixed_fallback(bool matched)
    {
        var context = Request(matched);
        var middleware = new TelemetryMiddleware(ctx =>
        {
            ctx.Response.StatusCode = matched ? 204 : 404;
            return Task.CompletedTask;
        });
        var record = await CaptureAsync(() => middleware.InvokeAsync(context));
        Assert.DoesNotContain(Canary, record);
        Assert.Contains(matched ? Template : "_OTHER", record);
        Assert.Contains(matched ? "204" : "404", record);
    }

    [Fact]
    public async Task Worker_config_errors_keep_the_path_private()
    {
        using var fixture = await ReadSpecAsync("manager_diagnostics.json");
        var marker = fixture.RootElement.GetProperty("marker").GetString()!;
        var root = Directory.CreateTempSubdirectory();
        try
        {
            var path = Path.Combine(root.FullName, marker + ".yaml");
            await File.WriteAllTextAsync(path, new string('x', 1024 * 1024 + 1));
            var config = new ManagerConfig { Port = 0, SpawnConfigDir = root.FullName };
            await using var server = new ManagerServer(new AgentManager(config)) { Getenv = _ => null };
            await server.StartAsync();
            using var http = new HttpClient { BaseAddress = new Uri(server.BaseAddress!) };
            var record = await CaptureAsync(async () =>
            {
                using var response = await http.PostAsync("/swarm/spawn?config_path=" + Uri.EscapeDataString(path), null);
                Assert.Equal(400, (int)response.StatusCode);
            });
            Assert.Contains("agent_spawn_failed", record);
            Assert.Contains(nameof(InvalidDataException), record);
            Assert.DoesNotContain(marker, record);
        }
        finally { root.Delete(recursive: true); }
    }

    [Fact]
    public async Task Manager_faults_log_the_exception_type_without_a_path_or_exception_message()
    {
        using var fixture = await ReadSpecAsync("manager_diagnostics.json");
        var marker = fixture.RootElement.GetProperty("marker").GetString()!;
        var path = fixture.RootElement.GetProperty("path").GetString()!;
        await using var server = new ManagerServer(new AgentManager(new ManagerConfig { Port = 0 })) { Getenv = _ => null };
        var send = server.WriteResponse;
        server.WriteResponse = (context, code, body) => code == 500
            ? send(context, code, body) : throw new IOException(marker);
        await server.StartAsync();
        using var http = new HttpClient { BaseAddress = new Uri(server.BaseAddress!) };
        var record = await CaptureAsync(async () =>
        {
            using var response = await http.GetAsync(path);
            Assert.Equal(500, (int)response.StatusCode);
        });
        Assert.Contains("manager_request_failed", record);
        Assert.Contains(nameof(IOException), record);
        Assert.DoesNotContain(marker, record);
    }

    [Theory]
    [InlineData(ConsentLevel.Full, true)]
    [InlineData(ConsentLevel.Functional, false)]
    [InlineData(ConsentLevel.None, false)]
    public async Task Request_traces_respect_consent_and_never_bind_user_baggage(ConsentLevel level, bool accepted)
    {
        var trace = new string('a', 32);
        const string parent = "1111111111111111";
        var request = Request(true);
        request.Request.Headers["traceparent"] = $"00-{trace}-{parent}-01";
        request.Request.Headers["baggage"] = $"session_id={Canary}";
        request.Request.Headers["tracestate"] = $"caller={Canary}";
        var entered = ProvideTelemetry.GetTraceContext();
        var middleware = new TelemetryMiddleware(_ =>
        {
            var current = ProvideTelemetry.GetTraceContext();
            Assert.Equal(accepted, current.TraceId == trace);
            Assert.NotEqual(parent, current.SpanId);
            Assert.DoesNotContain(Canary, Context.GetPropagationContext().Baggage);
            Assert.DoesNotContain(Canary, Context.GetPropagationContext().Tracestate);
            return Task.CompletedTask;
        });
        var previous = ProvideTelemetry.GetConsentLevel();
        try
        {
            ProvideTelemetry.SetConsentLevel(level);
            var record = await CaptureAsync(() => middleware.InvokeAsync(request));
            Assert.Equal(accepted, record.Contains(Template, StringComparison.Ordinal));
            Assert.DoesNotContain(Canary, record);
            Assert.Equal(level, ProvideTelemetry.GetConsentLevel());
            Assert.Equal(entered, ProvideTelemetry.GetTraceContext());
        }
        finally { ProvideTelemetry.SetConsentLevel(previous); }
    }

    [Theory]
    [InlineData(ConsentLevel.None, 1.0)]
    [InlineData(ConsentLevel.Full, 0.0)]
    public async Task The_host_can_suppress_all_three_signals(ConsentLevel level, double rate)
    {
        var middleware = new TelemetryMiddleware(_ => Task.CompletedTask);
        _ = ProvideTelemetry.GetTracer();
        var previous = ProvideTelemetry.GetConsentLevel();
        var policies = new[] { "logs", "metrics", "traces" }.ToDictionary(name => name, ProvideTelemetry.GetSamplingPolicy);
        try
        {
            ProvideTelemetry.SetConsentLevel(level);
            foreach (var name in policies.Keys) ProvideTelemetry.SetSamplingPolicy(name, new() { DefaultRate = rate });
            var before = ProvideTelemetry.GetHealthSnapshot();
            var record = await CaptureAsync(() => middleware.InvokeAsync(Request(true)));
            var after = ProvideTelemetry.GetHealthSnapshot();
            Assert.Empty(record);
            Assert.True(after.LogsDropped > before.LogsDropped);
            Assert.True(after.MetricsDropped > before.MetricsDropped);
            Assert.True(after.TracesDropped > before.TracesDropped);
            Assert.Equal(before.LogsEmitted, after.LogsEmitted);
            Assert.Equal(before.MetricsEmitted, after.MetricsEmitted);
            Assert.Equal(before.TracesEmitted, after.TracesEmitted);
            foreach (var name in policies.Keys) Assert.Equal(rate, ProvideTelemetry.GetSamplingPolicy(name).DefaultRate);
        }
        finally
        {
            foreach (var pair in policies) ProvideTelemetry.SetSamplingPolicy(pair.Key, pair.Value);
            ProvideTelemetry.SetConsentLevel(previous);
        }
    }

    [Theory]
    [InlineData(204, false)]
    [InlineData(503, false)]
    [InlineData(500, true)]
    public async Task One_server_span_and_one_duration_share_bounded_fields(int status, bool failed)
    {
        var sink = new Signals();
        var cause = new IOException(Canary);
        var middleware = new TelemetryMiddleware(ctx =>
        {
            if (failed) throw cause;
            ctx.Response.StatusCode = status;
            return Task.CompletedTask;
        });
        var observed = await Record.ExceptionAsync(() => middleware.ObserveAsync(Request(true), sink, sink));
        if (failed) Assert.Same(cause, observed);
        else Assert.Null(observed);
        Assert.Equal("GET " + Template, sink.Name);
        Assert.Equal(1, sink.Count);
        Assert.True(sink.Sum >= 0);
        Assert.True(sink.Disposed);
        Assert.Equal("GET", sink.Fields["http.request.method"]);
        Assert.Equal(Template, sink.Fields["http.route"]);
        Assert.Equal(status, sink.Fields["http.response.status_code"]);
        Assert.Equal(sink.Fields, sink.Labels);
        Assert.Equal(status >= 500, sink.Error);
        if (status >= 500) Assert.Equal(failed ? nameof(IOException) : "503", sink.Fields["error.type"]);
        Assert.DoesNotContain(Canary, System.Text.Json.JsonSerializer.Serialize(sink.Fields));
    }

    private sealed class Signals : ITracer, ISpan, IHistogram
    {
        public string TraceId => "";
        public string SpanId => "";
        public string Name { get; private set; } = "";
        public bool Error { get; private set; }
        public bool Disposed { get; private set; }
        public Dictionary<string, object?> Fields { get; } = [];
        public Dictionary<string, object?> Labels { get; private set; } = [];
        public long Count { get; private set; }
        public double Sum { get; private set; }
        public ISpan StartSpan(string name)
        {
            Name = name;
            return this;
        }
        public void SetAttribute(string key, object? value) => Fields[key] = value;
        public void SetStatus(string status, string? description = null)
        {
            Assert.Null(description);
            Error = status == "error";
        }
        public void RecordException(Exception ex) => Assert.Fail("raw exception reached telemetry");
        public void Record(double value, IReadOnlyDictionary<string, object?>? attributes = null)
        {
            Count++;
            Sum += value;
            Labels = new(attributes!);
        }
        public void Dispose() => Disposed = true;
    }

    private static async Task<string> CaptureAsync(Func<Task> action)
    {
        var previous = Console.Error;
        var protocol = Console.Out;
        using var output = new StringWriter();
        using var stdout = new StringWriter();
        Console.SetError(output);
        Console.SetOut(stdout);
        try { await action(); }
        finally
        {
            Console.SetError(previous);
            Console.SetOut(protocol);
        }
        Assert.Empty(stdout.ToString());
        return output.ToString();
    }
}
