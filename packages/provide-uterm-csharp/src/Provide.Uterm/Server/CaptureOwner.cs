//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Buffers.Binary;
using System.Buffers.Text;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;
using System.Text.RegularExpressions;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Server;

internal sealed partial record CaptureOwner(string? Owner, string? Visibility)
{
    internal sealed record Key([property: JsonPropertyName("key_type")] string Type,
        [property: JsonPropertyName("fingerprint")] string Fingerprint);

    [GeneratedRegex(@"\Apublickey ([A-Za-z0-9@.-]{1,64}) ([A-Za-z0-9+/]{1,4096}={0,2})\z")]
    private static partial Regex PublicKey();

    [GeneratedRegex(@"\A[A-Za-z0-9][A-Za-z0-9._:@-]{0,127}\z")]
    private static partial Regex Identity();

    internal static IEnumerable<Key> Keys(string[]? lines)
    {
        foreach (var line in (lines ?? []).Take(4))
        {
            var match = PublicKey().Match(line);
            if (!match.Success) continue;
            var type = match.Groups[1].Value;
            byte[] blob;
            try { blob = Convert.FromBase64String(match.Groups[2].Value); }
            catch (FormatException) { continue; }

            if (blob.Length < 4 + type.Length || BinaryPrimitives.ReadUInt32BigEndian(blob) != type.Length
                || !blob.AsSpan(4, type.Length).SequenceEqual(Encoding.ASCII.GetBytes(type))) continue;
            yield return new(type, "SHA256:" + Convert.ToBase64String(SHA256.HashData(blob)).TrimEnd('='));
        }
    }

    internal static CaptureOwner? Parse(byte[] body, string nonce)
    {
        try
        {
            using var document = JsonDocument.Parse(body);
            var data = document.RootElement;
            string? Field(string name) => data.TryGetProperty(name, out var value) ? value.GetString() : null;
            if (Field("nonce") != nonce) return null;
            var owner = Field("owner");
            var visibility = Field("visibility");
            if (owner is not null && (owner.StartsWith("share:", StringComparison.Ordinal) || !Identity().IsMatch(owner))) return null;
            return visibility is null or "private" or "operator" ? new(owner, visibility) : null;
        }
        catch (Exception e) when (e is InvalidOperationException or JsonException) { return null; }
    }

    internal static async Task<CaptureOwner?> AskAsync(PamConfig config, EgressProxy? proxy, PamEvent login,
        string id, bool adopted, HttpClient? client = null, CancellationToken stopping = default)
    {
        if (string.IsNullOrWhiteSpace(config.CaptureOwnerHookSecret)
            || string.IsNullOrWhiteSpace(config.CaptureOwnerHookUrl)
            || config.CaptureOwnerHookTimeoutS is not (>= 0.1 and <= 5)) return null;

        var nonce = Base64Url.EncodeToString(RandomNumberGenerator.GetBytes(16));
        var body = JsonSerializer.SerializeToUtf8Bytes(new
        {
            version = 1, action = "capture_owner", nonce, session_id = id,
            login = new { username = login.Username, tty = login.Tty.Length == 0 ? null : login.Tty, pid = login.Pid, start_ticks = login.StartTicks },
            ssh_keys = Keys(login.SshAuthInfo), adopted,
        });
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(stopping);
        timeout.CancelAfter(TimeSpan.FromSeconds(config.CaptureOwnerHookTimeoutS));
        using var hook = new OperatorWebhook(config.CaptureOwnerHookUrl, config.CaptureOwnerHookSecret,
            config.CaptureOwnerHookTimeoutS, client, proxy);
        try
        {
            var answer = await hook.PostAsync(body, timeout.Token, nonce).WaitAsync(timeout.Token).ConfigureAwait(false);
            return answer is null ? null : Parse(answer, nonce);
        }
        catch (OperationCanceledException) { return null; }
    }
}
