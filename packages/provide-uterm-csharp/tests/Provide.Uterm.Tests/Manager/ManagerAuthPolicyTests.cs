//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Net;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json.Nodes;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Http;
using Microsoft.Extensions.Logging;
using Provide.Uterm.Manager;
using Provide.Uterm.ServerAuth;

namespace Provide.Uterm.Tests.Manager;

public sealed class ManagerAuthPolicyTests
{
    [Fact]
    public async Task Only_a_signed_policy_response_can_authorize_launch()
    {
        const string key = "manager-test-key";
        var root = Directory.CreateTempSubdirectory();
        try
        {
            var builder = WebApplication.CreateSlimBuilder();
            builder.Logging.ClearProviders();
            builder.WebHost.UseUrls("http://127.0.0.1:0");
            await using var policy = builder.Build();
            var signed = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            policy.MapPost("/{answer}", async (HttpContext context) =>
            {
                var mode = context.Request.RouteValues["answer"]?.ToString();
                using var body = new MemoryStream();
                await context.Request.Body.CopyToAsync(body);
                var sig = "sha256=" + Convert.ToHexStringLower(HMACSHA256.HashData(Encoding.UTF8.GetBytes(key), body.ToArray()));
                if (context.Request.Headers["X-Signature"] != sig)
                {
                    context.Response.StatusCode = 403;
                    return;
                }
                signed.TrySetResult();
                var payload = Encoding.UTF8.GetBytes(mode == "deny" ? """{"allow":false}""" : """{"allow":true}""");
                var now = DateTimeOffset.UtcNow.ToUnixTimeSeconds().ToString(CultureInfo.InvariantCulture);
                if (mode != "unsigned")
                {
                    context.Response.Headers["X-Uterm-Timestamp"] = now;
                    context.Response.Headers["X-Uterm-Signature"] = WebhookSigning.BuildWebhookSignature(key, payload, now);
                }
                await context.Response.Body.WriteAsync(payload);
            });
            policy.MapGet("/swarm/status", () => Results.Json(new { detail = "unavailable" }, statusCode: 503));
            await policy.StartAsync();
            using var tools = new ManagerTools(new Uri(policy.Urls.Single()));
            Assert.Equal("Failed to get swarm status", (string?)(await tools.CallAsync("swarm_status", new()))["error"]);
            var cfg = new ManagerConfig
            {
                Port = 0, SpawnConfigDir = root.FullName, LogDir = root.FullName, WorkerRlimitNofileSoft = OperatingSystem.IsWindows() ? 0 : 64,
                SpawnPolicyWebhookTimeoutS = 10, SpawnPolicyWebhookSecret = key, EgressProxyUrl = null,
            };
            cfg.Workers["idle"] = OperatingSystem.IsWindows()
                ? ManagerAuthScenarioTests.Worker("0")
                : new WorkerProgram("/bin/sh", "-c", "exit 0");
            var file = Path.Combine(root.FullName, "one.yaml");
            await File.WriteAllTextAsync(file, "worker_type: idle\nsettings: [null, 1, true, 1.5, 'hello']");
            await using var server = new ManagerServer(new AgentManager(cfg));
            await server.StartAsync();
            using var http = new HttpClient { BaseAddress = new Uri(server.BaseAddress!) };
            foreach (var mode in new[] { "unsigned", "deny", "allow" })
            {
                cfg.SpawnPolicyWebhookUrl = policy.Urls.Single() + "/" + mode;
                using var response = await http.PostAsync("/swarm/spawn?agent_id=safe&config_path=" + Uri.EscapeDataString(file), null);
                Assert.Equal(mode == "allow" ? HttpStatusCode.OK : HttpStatusCode.BadRequest, response.StatusCode);
            }
            await signed.Task.WaitAsync(TimeSpan.FromSeconds(5));
        }
        finally { root.Delete(true); }
    }

    [Fact]
    public async Task Invalid_answers_from_the_manager_are_unavailable()
    {
        await using var wire = new Coverage100.TinyHttpServer();
        using var tools = new ManagerTools(new Uri(wire.Url("/")));
        var answer = await tools.CallAsync("swarm_status", new JsonObject());
        Assert.Equal("Failed to get swarm status", (string?)answer["error"]);
    }

    [Fact]
    public async Task A_failed_launch_releases_the_log_and_shutdown_is_repeatable()
    {
        var root = Directory.CreateTempSubdirectory();
        try
        {
            var cfg = new ManagerConfig { LogDir = root.FullName };
            var missing = new WorkerProgram(Path.Combine(root.FullName, "not-a-program"));
            Assert.Throws<System.ComponentModel.Win32Exception>(() =>
                new WorkerProcess(cfg, missing, "cfg", "test", null, "", ""));
            using (File.Open(Path.Combine(root.FullName, "test.log"), FileMode.Open, FileAccess.ReadWrite, FileShare.None)) { }
            var worker = new WorkerProcess(cfg, ManagerAuthScenarioTests.Worker("0"), "cfg", "test", null, "", "");
            await worker.StopAsync();
            await worker.StopAsync();
        }
        finally { root.Delete(true); }
    }

    private sealed class FullLog : MemoryStream
    {
        public override void Write(byte[] buffer, int offset, int count) => throw new IOException("no space");
        public override void Write(ReadOnlySpan<byte> buffer) => throw new IOException("no space");
        public override ValueTask WriteAsync(ReadOnlyMemory<byte> buffer, CancellationToken cancellationToken = default) =>
            ValueTask.FromException(new IOException("no space"));
        public override Task WriteAsync(byte[] buffer, int offset, int count, CancellationToken cancellationToken) =>
            Task.FromException(new IOException("no space"));
    }

    [Fact]
    public async Task A_failed_log_does_not_block_the_child_output()
    {
        using var log = new FullLog();
        using var input = new BufferedStream(new MemoryStream(new byte[300_000]));
        await WorkerProcess.DrainAsync(input, log);
        Assert.Equal(input.Length, input.Position);
        Assert.Equal(0, log.Length);
    }
}
