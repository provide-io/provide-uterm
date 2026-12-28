//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Buffers.Text;
using System.Globalization;
using System.Net;
using System.Net.Sockets;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using Org.BouncyCastle.Crypto.Digests;
using Org.BouncyCastle.Crypto.Parameters;
using Org.BouncyCastle.Crypto.Signers;
using Org.BouncyCastle.Math;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.ServerAuth;

/// <summary>
/// What an SSH gateway's pass says: which gateway asks for one request, which SSH key a
/// person has proved to it, and from where. It never says who the person is or what they
/// may do. Port of <c>server/gateway_pass.py</c>; the design is in
/// <c>docs/decisions/ard-ssh-gateway-login.md</c>.
/// </summary>
internal sealed partial record GatewayPass(
    string Gateway,
    string Audience,
    long IssuedAt,
    long ExpiresAt,
    string PassId,
    string Act,
    string Fingerprint,
    string Address,
    string? SessionId)
{
    /// <summary>The scheme of the <c>Authorization</c> header that carries a pass.</summary>
    public const string Scheme = "UtermGateway";

    public const string Algorithm = "ES256";
    public const string MediaType = "uterm-gateway+jwt";

    // The doors, by the `act` that opens each.
    public const string ActKey = "key";
    public const string ActSessions = "sessions";
    public const string ActOpen = "open";

    /// <summary>How long a pass is good for that a gateway makes, and the most that any may be.</summary>
    public const int LifetimeS = 30;
    public const int MaxLifetimeS = 60;

    /// <summary>The most any clock may be off by.</summary>
    public const int MaxSkewS = 15;

    /// <summary>
    /// The most a gateway's clock may be ahead. For as long after its start a server takes
    /// no pass, so this one is short.
    /// </summary>
    public const int MaxAheadS = 3;

    /// <summary>The longest token that is read at all, in characters.</summary>
    public const int MaxChars = 4096;

    /// <summary>One of the two numbers a signature consists of, in bytes.</summary>
    private const int HalfSignature = 32;

    /// <summary>The largest number that every port reads exactly.</summary>
    private const long MaxSafeInteger = 9_007_199_254_740_991;

    private const int HttpPort = 80;
    private const int HttpsPort = 443;
    private const int MaxPort = 65535;

    private static readonly string[] Claims = ["iss", "aud", "iat", "exp", "jti", "act", "fp", "ip"];
    private static readonly string[] ClaimsOfOpen = [.. Claims, "sid"];
    private static readonly string[] Loopback = ["localhost", "127.0.0.1", "[::1]"];

    /// <summary>Whether any of the <c>Authorization</c> headers is meant to be a pass.</summary>
    public static bool IsCarriedBy(IEnumerable<string> authorization) => authorization.Any(value => SchemeOfHeader().IsMatch(value));

    /// <summary>
    /// The origin of <paramref name="url"/>, which is what a pass for that server names: lower
    /// case, without the port its scheme has anyway, an IPv6 address in its shortest form.
    /// </summary>
    /// <exception cref="FormatException">It cannot be read, or holds a password, a query or a fragment. It is not quoted.</exception>
    public static string AudienceOf(string url)
    {
        if (Url().Match(url) is not { Success: true } match) throw new FormatException("must be an http(s) URL without a user, a query or a fragment");
        var (scheme, host) = (match.Groups[1].Value.ToLowerInvariant(), match.Groups[2].Value.ToLowerInvariant());
        if (host.StartsWith('['))
        {
            host = IPAddress.TryParse(host[1..^1], out var address) && address.AddressFamily == AddressFamily.InterNetworkV6
                ? $"[{Shortest(address)}]"
                : throw new FormatException("holds an IPv6 address that is none");
        }

        var usual = scheme == "https" ? HttpsPort : HttpPort;
        var port = match.Groups[3].Success ? int.Parse(match.Groups[3].Value, CultureInfo.InvariantCulture) : usual;
        if (port is < 1 or > MaxPort) throw new FormatException("holds a port that is none");
        return port == usual ? $"{scheme}://{host}" : $"{scheme}://{host}:{port}";
    }

    /// <summary>Whether a pass may travel to <paramref name="origin"/>: over TLS, or not leave this machine.</summary>
    public static bool IsSafeOrigin(string origin) =>
        origin.StartsWith("https://", StringComparison.Ordinal)
        || Loopback.Contains(PortAtTheEnd().Replace(origin[(origin.IndexOf("://", StringComparison.Ordinal) + 3)..], ""));

    /// <summary>The value of the <c>Authorization</c> header for one request, by the gateway that has <paramref name="key"/>.</summary>
    public static string Make(
        ECPrivateKeyParameters key, string gateway, string audience, string act, string fingerprint, string address, double now, string? sessionId = null)
    {
        var claims = new Dictionary<string, object>
        {
            ["iss"] = gateway,
            ["aud"] = audience,
            ["iat"] = (long)now,
            ["exp"] = (long)now + LifetimeS,
            ["jti"] = Convert.ToHexStringLower(RandomNumberGenerator.GetBytes(16)),
            ["act"] = act,
            ["fp"] = fingerprint,
            ["ip"] = address,
        };
        if (sessionId is not null) claims["sid"] = sessionId;
        var header = new Dictionary<string, string> { ["alg"] = Algorithm, ["typ"] = MediaType };
        var signed = $"{Encode(JsonSerializer.SerializeToUtf8Bytes(header))}.{Encode(JsonSerializer.SerializeToUtf8Bytes(claims))}";
        var signer = new ECDsaSigner(new HMacDsaKCalculator(new Sha256Digest()));
        signer.Init(true, key);
        var signature = signer.GenerateSignature(SHA256.HashData(Encoding.ASCII.GetBytes(signed)));
        return $"{Scheme} {signed}.{Encode([.. signature.SelectMany(half => Padded(half))])}";
    }

    /// <summary>What the pass in <paramref name="authorization"/> says, and what proves it.</summary>
    /// <exception cref="PassRefusedException">It is none, or says something else than a pass does.</exception>
    internal static (GatewayPass Said, Func<ECPublicKeyParameters, bool> IsSignedBy) Read(string authorization)
    {
        var parts = authorization.Length <= Scheme.Length + 1 + MaxChars ? Credentials().Match(authorization) : Match.Empty;
        if (!parts.Success) throw Malformed();
        var (header, claims) = (Object(parts.Groups[1].Value), Object(parts.Groups[2].Value));
        var signature = Decode(parts.Groups[3].Value);
        if (header.Count != 2 || !IsText(header, "alg", Algorithm) || !IsText(header, "typ", MediaType)) throw new PassRefusedException("header");
        var signed = SHA256.HashData(Encoding.ASCII.GetBytes($"{parts.Groups[1].Value}.{parts.Groups[2].Value}"));
        return (FromClaims(claims), key => IsSigned(key, signed, signature));
    }

    private static bool IsText(Dictionary<string, JsonElement> of, string name, string text) =>
        of.TryGetValue(name, out var value) && value.ValueKind == JsonValueKind.String && value.GetString() == text;

    private static GatewayPass FromClaims(Dictionary<string, JsonElement> claims)
    {
        var names = IsText(claims, "act", ActOpen) ? ClaimsOfOpen : Claims;
        if (claims.Count != names.Length || !names.All(claims.ContainsKey)) throw new PassRefusedException("claims");
        var said = new GatewayPass(
            Words("iss"), Words("aud"), Time("iat"), Time("exp"), Words("jti"), Words("act"), Words("fp"), Words("ip"),
            claims.ContainsKey("sid") ? Words("sid") : null);
        return GatewayRules.IsGatewayId(said.Gateway)
            && Id().IsMatch(said.PassId)
            && said.Act is ActKey or ActSessions or ActOpen
            && FingerprintOfKey().IsMatch(said.Fingerprint)
            && IsAddress(said.Address)
            && (said.SessionId is null || Server.UtermServer.IsSessionId(said.SessionId))
                ? said
                : throw new PassRefusedException("claims");

        string Words(string name) => claims[name] is { ValueKind: JsonValueKind.String } value ? value.GetString()! : throw new PassRefusedException("claims");

        // In digits alone: a fraction, an exponent or a sign is no time.
        long Time(string name) =>
            claims[name] is { ValueKind: JsonValueKind.Number } value
            && long.TryParse(value.GetRawText(), NumberStyles.None, CultureInfo.InvariantCulture, out var at)
            && at <= MaxSafeInteger
                ? at
                : throw new PassRefusedException("claims");
    }

    /// <summary>The JSON object that <paramref name="text"/> spells. A name that comes twice, or half a character, is refused.</summary>
    private static Dictionary<string, JsonElement> Object(string text)
    {
        var json = Decode(text);
        try
        {
            using var document = JsonDocument.Parse(json, new JsonDocumentOptions { AllowDuplicateProperties = false, MaxDepth = MaxChars });
            CheckTexts(document.RootElement);
            return document.RootElement.EnumerateObject().ToDictionary(one => one.Name, one => one.Value.Clone());
        }
        catch (Exception unread) when (unread is JsonException or InvalidOperationException)
        {
            throw Malformed();
        }
    }

    /// <summary>Reads every text, for only reading one tells that it holds half a character.</summary>
    private static void CheckTexts(JsonElement value)
    {
        switch (value.ValueKind)
        {
            case JsonValueKind.String:
                _ = value.GetString();
                break;
            case JsonValueKind.Array:
                foreach (var one in value.EnumerateArray()) CheckTexts(one);
                break;
            case JsonValueKind.Object:
                foreach (var one in value.EnumerateObject())
                {
                    _ = one.Name;
                    CheckTexts(one.Value);
                }

                break;
        }
    }

    private static PassRefusedException Malformed() => new("malformed");

    private static string Encode(byte[] data) => Base64Url.EncodeToString(data);

    /// <summary>What base64url <paramref name="text"/> spells, if it is the one way to spell it.</summary>
    private static byte[] Decode(string text)
    {
        try
        {
            var data = Base64Url.DecodeFromChars(text);
            return Encode(data) == text ? data : throw Malformed();
        }
        catch (FormatException)
        {
            throw Malformed();
        }
    }

    private static byte[] Padded(BigInteger half) => Org.BouncyCastle.Utilities.BigIntegers.AsUnsignedByteArray(HalfSignature, half);

    private static bool IsSigned(ECPublicKeyParameters key, byte[] signed, byte[] signature)
    {
        if (signature.Length != 2 * HalfSignature) return false;
        var signer = new ECDsaSigner();
        signer.Init(false, key);
        return signer.VerifySignature(signed, new BigInteger(1, signature[..HalfSignature]), new BigInteger(1, signature[HalfSignature..]));
    }

    /// <summary>
    /// Whether <paramref name="text"/> is an IP address in its one short form, without a
    /// zone. An IPv4 address is written as one, never as the IPv6 address it maps to.
    /// </summary>
    private static bool IsAddress(string text) =>
        IPAddress.TryParse(text, out var address)
        && !address.IsIPv4MappedToIPv6
        && (address.AddressFamily == AddressFamily.InterNetworkV6 ? Shortest(address) : address.ToString()) == text;

    /// <summary>
    /// An IPv6 address as RFC 5952 writes it, in digits only: .NET writes some with an IPv4
    /// address at the end.
    /// </summary>
    internal static string Shortest(IPAddress address)
    {
        var bytes = address.GetAddressBytes();
        var groups = Enumerable.Range(0, 8).Select(at => (bytes[2 * at] << 8) | bytes[(2 * at) + 1]).ToArray();
        var (from, count) = (0, 1);
        for (var at = 0; at < groups.Length; at++)
        {
            var zeros = groups.Skip(at).TakeWhile(group => group == 0).Count();
            if (zeros > count) (from, count) = (at, zeros);
        }

        return count == 1
            ? Written(groups)
            : $"{Written(groups[..from])}::{Written(groups[(from + count)..])}";

        static string Written(IEnumerable<int> some) => string.Join(':', some.Select(group => group.ToString("x", CultureInfo.InvariantCulture)));
    }

    // At the start of a header, or of another one that a proxy has joined to it.
    [GeneratedRegex($@"(?:\A|,)[ \t]*{Scheme}(?:[ \t,]|\z)", RegexOptions.IgnoreCase | RegexOptions.CultureInvariant)]
    private static partial Regex SchemeOfHeader();

    [GeneratedRegex($@"\A(?i:{Scheme}) ([A-Za-z0-9_-]+)\.([A-Za-z0-9_-]+)\.([A-Za-z0-9_-]+)\z", RegexOptions.CultureInvariant)]
    private static partial Regex Credentials();

    [GeneratedRegex(@"\A[0-9a-f]{32}\z")]
    private static partial Regex Id();

    // 32 bytes in base64 without padding: the last character carries four bits.
    [GeneratedRegex(@"\ASHA256:[A-Za-z0-9+/]{42}[AEIMQUYcgkosw048]\z")]
    private static partial Regex FingerprintOfKey();

    [GeneratedRegex(@"\A([Hh][Tt][Tt][Pp][Ss]?)://(\[[0-9A-Fa-f:.]+\]|[A-Za-z0-9._-]+)(?::([0-9]{1,5}))?(/[^?#\s\\]*)?\z")]
    private static partial Regex Url();

    [GeneratedRegex(@":[0-9]+\z")]
    private static partial Regex PortAtTheEnd();
}

/// <summary>
/// A pass that opens nothing. <see cref="Exception.Message"/> says why, for the log and the
/// audit trail and never for whoever sent it.
/// </summary>
/// <param name="reason">Why, in a word.</param>
/// <param name="said">What the pass says, once the signature has proved who made it; before that nothing in it is evidence.</param>
internal sealed class PassRefusedException(string reason, GatewayPass? said = null) : Exception(reason)
{
    /// <summary>The gateway has asked too often in this second.</summary>
    public const string Rate = "rate";

    /// <summary>The pass may have been used before the server started; the gateway's next one is good.</summary>
    public const string BeforeStart = "before_start";

    public GatewayPass? Said { get; } = said;

    /// <summary>What the request is answered with.</summary>
    public int Status => Message switch
    {
        Rate => 429,
        BeforeStart => 503,
        _ => 401,
    };
}

/// <summary>
/// The ids of the passes that were used, each until its pass has expired. It never drops
/// one that is still good: when it is full, there is no room for another.
/// </summary>
internal sealed class UsedPasses(int limit = UsedPasses.Max)
{
    /// <summary>Used passes that are remembered at once.</summary>
    public const int Max = 100_000;

    private readonly HashSet<string> _ids = new(StringComparer.Ordinal);
    private readonly PriorityQueue<string, double> _expiry = new();

    public int Count
    {
        get
        {
            lock (_ids) return _ids.Count;
        }
    }

    /// <summary>Take note of <paramref name="passId"/>; the reason if it cannot be used.</summary>
    public string? Use(string passId, double until, double now)
    {
        lock (_ids)
        {
            while (_expiry.TryPeek(out var over, out var at) && at <= now)
            {
                _expiry.Dequeue();
                _ids.Remove(over);
            }

            if (_ids.Contains(passId)) return "used";
            if (_ids.Count >= limit) return "full";
            _ids.Add(passId);
            _expiry.Enqueue(passId, until);
            return null;
        }
    }
}

/// <summary>Judges the passes of the configured gateways for one server.</summary>
/// <param name="gateways">Their public keys, by their ids.</param>
/// <param name="audience">What a pass for this server names.</param>
/// <param name="clockSkewS">What clocks may be off by, as configured.</param>
/// <param name="startedAt">When this server began.</param>
/// <param name="allow">
/// Asked, once a pass has proved good, whether its gateway may have another lookup now. That
/// is before the pass counts as used, so that no gateway can fill the table for the others.
/// </param>
/// <param name="used">The passes that were used.</param>
internal sealed class PassVerifier(
    IReadOnlyDictionary<string, ECPublicKeyParameters> gateways, string audience, int clockSkewS, double startedAt, Func<string, bool> allow, UsedPasses used)
{
    private readonly int _skew = Math.Clamp(clockSkewS, 0, GatewayPass.MaxSkewS);
    private readonly int _ahead = Math.Clamp(clockSkewS, 0, GatewayPass.MaxAheadS);

    /// <summary>The pass in <paramref name="authorization"/>, if it opens the door <paramref name="act"/> now.</summary>
    /// <param name="authorization">Every <c>Authorization</c> header of the request.</param>
    /// <param name="hasOtherCredentials">Whether the request carries a cookie or an API key also.</param>
    /// <param name="act">The door.</param>
    /// <param name="sessionId">The session that the request asks for.</param>
    /// <param name="now">The time, in seconds since 1970.</param>
    /// <exception cref="PassRefusedException">It opens nothing.</exception>
    public GatewayPass Verify(IReadOnlyList<string> authorization, bool hasOtherCredentials, string act, string? sessionId, double now)
    {
        if (authorization.Count != 1 || hasOtherCredentials) throw new PassRefusedException("credentials");
        var (said, isSignedBy) = GatewayPass.Read(authorization[0]);
        if (!gateways.TryGetValue(said.Gateway, out var key)) throw new PassRefusedException("gateway");
        if (!isSignedBy(key)) throw new PassRefusedException("signature");
        var until = said.ExpiresAt + _skew;
        var refused = Problem(said, act, sessionId, now, until)
            ?? (allow(said.Gateway) ? used.Use(said.PassId, until, now) : PassRefusedException.Rate);
        return refused is null ? said : throw new PassRefusedException(refused, said);
    }

    private string? Problem(GatewayPass said, string act, string? sessionId, double now, long until)
    {
        if (said.Audience != audience) return "audience";
        if (said.ExpiresAt - said.IssuedAt is <= 0 or > GatewayPass.MaxLifetimeS) return "lifetime";
        if (said.IssuedAt > now + _ahead) return "not_yet";
        if (now >= until) return "expired";

        // Any from before this may have been used already, by the clock that is furthest
        // ahead, and the table of used ones begins empty.
        if (said.IssuedAt < startedAt + _ahead) return PassRefusedException.BeforeStart;
        if (said.Act != act) return "door";
        return said.SessionId == sessionId ? null : "session";
    }
}
