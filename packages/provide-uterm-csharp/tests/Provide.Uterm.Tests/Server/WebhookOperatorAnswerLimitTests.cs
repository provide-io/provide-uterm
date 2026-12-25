//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections.Concurrent;
using System.Net;
using System.Text;
using Provide.Uterm.Hub;
using Provide.Uterm.Redaction;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// How much of a webhook's answer is read, against the answer_limit section of
/// testdata/webhookanswers_golden.json.
/// </summary>
public sealed class WebhookOperatorAnswerLimitTests
{
    /// <summary>A public address, so that nothing is looked up. Nobody dials it: <see cref="Service"/> answers.</summary>
    private const string Url = "https://93.184.216.34/hook";

    private static readonly PolicyContext Context = new() { WorkerId = "w1" };

    /// <summary>Whether each webhook of this port takes the answer. It has no behavioral audit, no recording webhook and no PAM.</summary>
    private static readonly Dictionary<string, Func<Service, Task<bool>>> Askers = new()
    {
        ["identity_provider"] = async service =>
        {
            using var provider = new WebhookIdentityProvider(
                new() { WebhookIdpUrl = Url, WebhookIdpRequireSignedResponse = false }, httpClient: new HttpClient(service));
            return (await provider.AuthenticateAsync(new AuthRequest())).SubjectId == "alice";
        },
        ["authorization"] = service =>
        {
            using var provider = new WebhookAuthorizationProvider(Url, "", httpClient: new HttpClient(service));
            return Task.FromResult(provider.IsAdmin(new Principal { SubjectId = "alice", Roles = StringSet.Of("viewer") }));
        },
        ["input_policy"] = async service =>
            (await new WebhookPolicyGate(Webhook(service)).InterceptInputAsync("ls", Context)).Action == PolicyActions.Allow,
        ["fanout_policy"] = async service =>
            (await new WebhookFanoutPolicyGate(Webhook(service)).InterceptFanoutAsync("ls", Context, null)).Action == PolicyActions.Allow,
        ["output_policy"] = async service =>
            (await new WebhookOutputPolicyGate(Webhook(service)).GetRedactionRulesAsync(Context)).Count != RedactionDefaults.DefaultRules().Count,
        ["session_webhook"] = DeliveredOnceAsync,
    };

    private static OperatorWebhook Webhook(Service service) => new(Url, httpClient: new HttpClient(service));

    /// <summary>An event that was refused would be sent again before the next one.</summary>
    private static async Task<bool> DeliveredOnceAsync(Service service)
    {
        var bus = new EventBus();
        await using var manager = new WebhookManager(
            delivery: new WebhookDeliveryOptions { EventBus = bus, Transport = service, RetryDelays = [TimeSpan.Zero] });
        manager.Register("s1", Url, null, null, null);
        bus.Enqueue("s1", new() { ["type"] = "first" });
        bus.Enqueue("s1", new() { ["type"] = "second" });
        await service.AskedTwice.Task.WaitAsync(TimeSpan.FromSeconds(30));
        return service.Questions.Last().Contains("second", StringComparison.Ordinal);
    }

    private sealed class Service(string answer) : HttpMessageHandler
    {
        public ConcurrentQueue<string> Questions { get; } = new();

        public TaskCompletionSource AskedTwice { get; } = new(TaskCreationOptions.RunContinuationsAsynchronously);

        protected override HttpResponseMessage Send(HttpRequestMessage request, CancellationToken cancellationToken) =>
            SendAsync(request, cancellationToken).GetAwaiter().GetResult();

        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
        {
            Questions.Enqueue(await request.Content!.ReadAsStringAsync(cancellationToken));
            if (Questions.Count == 2) AskedTwice.SetResult();
            // A stream declares no length, so only reading it tells.
            return new HttpResponseMessage(HttpStatusCode.OK)
            {
                Content = new StreamContent(new MemoryStream(Encoding.UTF8.GetBytes(answer))),
            };
        }
    }

    [Fact]
    public async Task An_answer_of_more_than_a_mebibyte_is_no_answer()
    {
        var rows = Rows("webhookanswers_golden.json", "answer_limit", 30);
        Assert.Subset(rows.Select(row => Text(row, "webhook")!).ToHashSet(), Askers.Keys.ToHashSet());
        foreach (var row in rows)
        {
            if (!Askers.TryGetValue(Text(row, "webhook")!, out var ask)) continue;
            using var service = new Service(Text(row, "body")!.PadRight(row.GetProperty("padded_to").GetInt32()));
            Assert.Equal((row.GetRawText(), row.GetProperty("taken").GetBoolean()), (row.GetRawText(), await ask(service)));
        }
    }
}
