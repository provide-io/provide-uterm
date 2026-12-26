//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Diagnostics;
using System.Globalization;
using System.Net;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using Provide.Uterm.ServerAuth;
using YamlDotNet.Core;
using YamlDotNet.Core.Events;

namespace Provide.Uterm.Manager;

/// <summary>A configuration can select a registered worker. It supplies no executable or command text.</summary>
internal static class WorkerConfig
{
    private static string Canonical(string path, int depth = 0)
    {
        if (depth > 40) throw new IOException();
        var absolute = Path.GetFullPath(path);
        var root = Path.GetPathRoot(absolute)!;
        var current = root;
        foreach (var part in absolute[root.Length..].Split(Path.DirectorySeparatorChar, StringSplitOptions.RemoveEmptyEntries))
        {
            var next = Path.Combine(current, part);
            FileSystemInfo entry = Directory.Exists(next) ? new DirectoryInfo(next) : new FileInfo(next);
            current = entry.LinkTarget == null ? next : entry.ResolveLinkTarget(true)?.FullName ?? throw new IOException();
            if (current != next) return ResolveRemainder(current, absolute, next, depth);
        }
        return current;
    }

    private static string ResolveRemainder(string resolved, string path, string link, int depth)
    {
        // Recheck parent components in the target of the link, too.
        var target = Path.Join(resolved, path[link.Length..]);
        if (target == path) throw new IOException();
        return Canonical(target, depth + 1);
    }

    internal static (string Path, string? Error) Check(string path, string directory)
    {
        if (string.IsNullOrWhiteSpace(directory))
            return ("", "config dir is not configured; refusing to spawn from an unrestricted path");
        try
        {
            var real = Canonical(path);
            if (Path.GetExtension(real).ToLowerInvariant() is not (".yaml" or ".yml"))
                return ("", "config_path must be a .yaml or .yml file");
            var relative = Path.GetRelativePath(Canonical(directory), real);
            if (!Path.IsPathRooted(relative) && relative is not (".." or ".") && !relative.StartsWith(".." + Path.DirectorySeparatorChar, StringComparison.Ordinal))
                return (real, null);
        }
        catch (Exception error) when (error is IOException or ArgumentException or UnauthorizedAccessException) { }
        return ("", "config_path is outside the spawn config dir");
    }

    // Use the event reader only. No YAML tags, aliases or object construction.
    internal static JsonObject Read(string path)
    {
        const int limit = 1024 * 1024;
        using var file = File.OpenRead(path);
        if (!file.CanSeek || file.Length > limit) throw new InvalidDataException();
        var bytes = new byte[checked((int)file.Length)];
        file.ReadExactly(bytes);
        var parser = new Parser(new StringReader(new UTF8Encoding(false, true).GetString(bytes)));
        parser.Consume<StreamStart>();
        parser.Consume<DocumentStart>();
        int left = 65536;
        var root = Value(0) as JsonObject ?? throw new InvalidDataException();
        parser.Consume<DocumentEnd>();
        parser.Consume<StreamEnd>();
        return root;

        JsonNode? Value(int depth)
        {
            if (depth > 48 || --left < 0 || parser.Current is not NodeEvent node || !node.Anchor.IsEmpty || !node.Tag.IsEmpty)
                throw new InvalidDataException();
            if (parser.TryConsume<MappingStart>(out _))
            {
                var map = new JsonObject();
                while (!parser.TryConsume<MappingEnd>(out _))
                {
                    var key = parser.Consume<Scalar>();
                    if (!key.Tag.IsEmpty || !key.Anchor.IsEmpty || key.Value == "<<" || map.ContainsKey(key.Value)) throw new InvalidDataException();
                    map.Add(key.Value, Value(depth + 1));
                }
                return map;
            }
            if (parser.TryConsume<SequenceStart>(out _))
            {
                var list = new JsonArray();
                while (!parser.TryConsume<SequenceEnd>(out _)) list.Add(Value(depth + 1));
                return list;
            }
            var scalar = parser.Consume<Scalar>();
            var text = scalar.Value;
            if (scalar.Style != ScalarStyle.Plain) return text;
            if (text.ToLowerInvariant() is "null" or "~" or "") return null;
            if (text.ToLowerInvariant() is "true" or "yes" or "on") return true;
            if (text.ToLowerInvariant() is "false" or "no" or "off") return false;
            if (long.TryParse(text, NumberStyles.Integer, CultureInfo.InvariantCulture, out var number)) return number;
            if (double.TryParse(text, NumberStyles.Float, CultureInfo.InvariantCulture, out var value) && double.IsFinite(value)) return value;
            return text;
        }
    }
}

internal sealed class WorkerProcess
{
    private readonly Process _process;
    private readonly Task _output;
    internal int Pid => _process.Id;
    internal int? ExitCode => _process.HasExited ? _process.ExitCode : null;

    private static readonly HashSet<string> Passed =
        ["PATH", "HOME", "USER", "LOGNAME", "SHELL", "LANG", "LC_ALL", "LC_CTYPE", "LC_MESSAGES", "TMPDIR", "TMP", "TEMP",
         "PYTHONPATH", "PYTHONHOME", "VIRTUAL_ENV", "SYSTEMROOT", "SYSTEMDRIVE", "COMSPEC", "WINDIR", "APPDATA", "LOCALAPPDATA", "USERPROFILE"];

    internal static void Scope(IDictionary<string, string?> env, string id, ManagerConfig cfg, string? secret)
    {
        foreach (var key in env.Keys.ToArray())
            if (!Passed.Contains(key) && !key.StartsWith(cfg.WorkerEnvPrefix, StringComparison.Ordinal)) env.Remove(key);
        env.Remove(cfg.AuthWorkerTokenEnvVar);
        if (!string.IsNullOrWhiteSpace(secret)) env[cfg.AuthTokenEnvVar] = ManagerAuth.Derive(secret.Trim(), id);
    }

    internal WorkerProcess(ManagerConfig cfg, WorkerProgram worker, string config, string id, string? secret, string style, string name)
    {
        if (!Path.IsPathFullyQualified(worker.Executable)) throw new InvalidOperationException("A worker needs an absolute path.");
        var info = new ProcessStartInfo { UseShellExecute = false, RedirectStandardOutput = true, RedirectStandardError = true, RedirectStandardInput = true };
        Scope(info.Environment, id, cfg, secret);
        if (style.Length > 0) info.Environment[cfg.WorkerEnvPrefix + "NAME_STYLE"] = style;
        if (name.Length > 0) info.Environment[cfg.WorkerEnvPrefix + "NAME_BASE"] = name;

        var soft = cfg.WorkerRlimitNofileSoft;
        var hard = cfg.WorkerRlimitNofileHard;
        if (soft == 0) soft = hard;
        if (hard == 0) hard = soft;
        var limits = new List<string>();
        if (soft > 0) limits.Add($"{{ ulimit -S -n {soft} || :; }} 2>/dev/null && ulimit -H -n {hard} && ulimit -S -n {soft}");
        if (cfg.WorkerRlimitAsMb > 0) limits.Add($"ulimit -v {cfg.WorkerRlimitAsMb * 1024L}");
        if (cfg.WorkerRlimitCpuS > 0) limits.Add($"ulimit -t {cfg.WorkerRlimitCpuS}");
        if (limits.Count == 0) info.FileName = worker.Executable;
        else
        {
            if (OperatingSystem.IsWindows()) throw new PlatformNotSupportedException("Unix worker limits require Unix");
            info.FileName = "/bin/sh";
            info.ArgumentList.Add("-c");
            info.ArgumentList.Add(string.Join(" && ", limits) + " && exec \"$@\"");
            info.ArgumentList.Add("sh");
            info.ArgumentList.Add(worker.Executable);
        }
        foreach (var arg in worker.Arguments) info.ArgumentList.Add(arg);
        info.ArgumentList.Add(config);
        info.ArgumentList.Add(id);
        var path = Path.Combine(cfg.LogDir, id + ".log");
        if (File.Exists(path) && new FileInfo(path).Length > 10 * 1024 * 1024) File.Move(path, path + ".prev", true);
        var log = FileIo.FileIo.SecureOpenAppend(path);
        try { _process = Process.Start(info) ?? throw new IOException(); }
        catch { log.Dispose(); throw; }
        _process.StandardInput.Close();
        _output = DrainAsync(_process, log);
    }

    private static async Task DrainAsync(Process process, Stream log)
    {
        using (log)
        using (var output = Stream.Synchronized(log))
        {
            async Task Drain(Stream input)
            {
                try { await input.CopyToAsync(output).ConfigureAwait(false); }
                catch (IOException) { await input.CopyToAsync(Stream.Null).ConfigureAwait(false); }
            }
            await Task.WhenAll(Drain(process.StandardOutput.BaseStream), Drain(process.StandardError.BaseStream)).ConfigureAwait(false);
        }
    }

    internal async Task StopAsync()
    {
        try
        {
            if (!_process.HasExited) _process.Kill(entireProcessTree: true);
            await _process.WaitForExitAsync().WaitAsync(TimeSpan.FromSeconds(4)).ConfigureAwait(false);
            await _output.WaitAsync(TimeSpan.FromSeconds(1)).ConfigureAwait(false);
        }
        catch (Exception error) when (error is InvalidOperationException or TimeoutException or IOException) { }
        finally { _process.Dispose(); }
    }
}

public sealed partial class AgentManager
{
    private async Task<bool> AllowedAsync(string id, string path, JsonObject raw)
    {
        if (_cfg.SpawnPolicyWebhookUrl.Length == 0) return true;
        using var handler = new SocketsHttpHandler { AllowAutoRedirect = false, UseCookies = false, UseProxy = false };
        if (!string.IsNullOrEmpty(_cfg.EgressProxyUrl))
        {
            handler.UseProxy = true;
            handler.Proxy = new WebProxy(_cfg.EgressProxyUrl);
        }
        using var client = new HttpClient(handler) { Timeout = TimeSpan.FromSeconds(_cfg.SpawnPolicyWebhookTimeoutS), MaxResponseContentBufferSize = 1 << 20 };
        var body = JsonSerializer.SerializeToUtf8Bytes(new { agent_id = id, config_path = path, raw_config = raw });
        using var request = new HttpRequestMessage(HttpMethod.Post, _cfg.SpawnPolicyWebhookUrl) { Content = new ByteArrayContent(body) };
        request.Content.Headers.ContentType = new("application/json");
        var secret = _cfg.SpawnPolicyWebhookSecret;
        if (secret.Length > 0)
            request.Headers.Add("X-Signature", "sha256=" + Convert.ToHexStringLower(HMACSHA256.HashData(Encoding.UTF8.GetBytes(secret), body)));
        using var reply = await client.SendAsync(request, _closing.Token).ConfigureAwait(false);
        if (reply.StatusCode != HttpStatusCode.OK) return false;
        var content = await reply.Content.ReadAsByteArrayAsync(_closing.Token).ConfigureAwait(false);
        string? Header(string key) => reply.Headers.TryGetValues(key, out var values) ? values.FirstOrDefault() : null;
        if (secret.Length > 0 && !WebhookSigning.VerifyWebhookSignature(secret, content, Header("X-Uterm-Signature"), Header("X-Uterm-Timestamp"))) return false;
        using var doc = JsonDocument.Parse(content);
        return doc.RootElement.TryGetProperty("allow", out var allowed) && allowed.ValueKind == JsonValueKind.True;
    }
}
