//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Diagnostics;
using System.Globalization;
using Microsoft.AspNetCore.Http;
using Microsoft.AspNetCore.Routing;
using Provide.Telemetry;

namespace Provide.Uterm.Server;

public sealed class TelemetryMiddleware
{
    private readonly RequestDelegate _next;
    private readonly Provide.Telemetry.Logger _logger;

    public TelemetryMiddleware(RequestDelegate next)
    {
        _next = next;
        _logger = ProvideTelemetry.GetLogger("provide.uterm.server.http");
    }

    private readonly IHistogram _duration = ProvideTelemetry.Histogram("http.server.request.duration",
        [0.005, 0.01, 0.025, 0.05, 0.075, 0.1, 0.25, 0.5, 0.75, 1, 2.5, 5, 7.5, 10], unit: "s");

    // Extension methods and unmatched paths are arbitrary client input.
    internal static string Method(string method) =>
        method is "CONNECT" or "DELETE" or "GET" or "HEAD" or "OPTIONS" or "PATCH" or "POST" or "PUT" or "TRACE"
            ? method : "_OTHER";

    private static PropagationContext? BindTrace(IHeaderDictionary headers)
    {
        if (!ProvideTelemetry.ShouldAllow("context", "")) return null;
        var values = headers["traceparent"];
        if (values.Count != 1 || values[0] is not { Length: 55 } value
            || !value.StartsWith("00-", StringComparison.Ordinal)
            || value.AsSpan().ContainsAnyExcept("0123456789abcdef-")) return null;

        // Bind the SDK-validated parent in this async request only. Other headers
        // can contain user identifiers, arbitrary baggage or vendor-specific data.
        var parent = ProvideTelemetry.ExtractW3CContext(new Dictionary<string, string> { ["traceparent"] = value });
        if (parent.Traceparent.Length == 0) return null;
        Propagation.BindPropagationContext(parent);
        return parent;
    }

    public Task InvokeAsync(HttpContext context) =>
        ObserveAsync(context, ProvideTelemetry.GetTracer("provide.uterm.server"), _duration);

    internal async Task ObserveAsync(HttpContext context, ITracer tracer, IHistogram duration)
    {
        var parent = BindTrace(context.Request.Headers);
        var method = Method(context.Request.Method);
        var route = (context.GetEndpoint() as RouteEndpoint)?.RoutePattern.RawText ?? "unmatched";
        var name = $"{method} {route}";
        var labels = new Dictionary<string, object?>
        {
            ["http.request.method"] = method,
            ["http.route"] = route,
        };
        using var span = tracer.StartSpan(name);
        foreach (var field in labels) span.SetAttribute(field.Key, field.Value);
        // In 0.12 the core tracer starts a new trace even with a remote parent.
        // Keep the admitted local span ID. An installed backend owns its own span.
        using var scope = parent is not null && span is NoOpSpan && span.SpanId != "0000000000000000"
            ? Context.PushTraceContext(parent.TraceID, span.SpanId) : null;
        var started = Stopwatch.GetTimestamp();
        string? error = null;
        try
        {
            await _next(context);
        }
        catch (Exception ex)
        {
            // Exception messages and stacks can contain full URLs and request data.
            error = ex.GetType().Name;
            throw;
        }
        finally
        {
            var elapsed = Stopwatch.GetElapsedTime(started);
            var status = error is not null && !context.Response.HasStarted ? 500 : context.Response.StatusCode;
            span.SetAttribute("http.response.status_code", status);
            labels["http.response.status_code"] = status;
            if (error is not null || status is >= 500 and <= 599)
            {
                error ??= status.ToString(CultureInfo.InvariantCulture);
                labels["error.type"] = error;
                span.SetAttribute("error.type", error);
                span.SetStatus("error");
            }
            duration.Record(elapsed.TotalSeconds, labels);
            var fields = new Dictionary<string, object?>
            {
                ["method"] = method,
                ["route"] = route,
                ["status"] = status,
                ["duration_ms"] = (long)elapsed.TotalMilliseconds,
            };
            if (parent is not null)
            {
                fields["parent_span_id"] = parent.SpanID;
                fields["trace_flags"] = parent.Traceparent[53..];
            }
            _logger.Info(name, fields);
        }
    }
}
