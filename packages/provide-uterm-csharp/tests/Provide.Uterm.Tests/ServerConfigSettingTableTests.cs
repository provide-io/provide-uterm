//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Reflection;
using System.Text.Json;
using System.Text.RegularExpressions;
using Provide.Uterm.CtrlMsg;
using Provide.Uterm.Server;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Tests;

/// <summary>
/// No setting is taken and quietly ignored: each is one the server acts on, one it
/// refuses to start with, or one it says has no effect. The table of them is held to
/// the reference's recorded schema and defaults, and to this port's own properties.
/// </summary>
public sealed class ServerConfigSettingTableTests
{
    [Fact]
    public void Capture_is_hosted_without_an_external_worker() =>
        Assert.Empty(Load("[[sessions]]\nsession_id = \"s1\"\nconnector_type = \"pty_capture\"").Unserved);

    [Fact]
    public void Join_timeouts_choose_one_response()
    {
        Assert.Equal("keep", Load("").JoinScreenTimeout);
        foreach (var action in new[] { "keep", "retry", "warn" })
            Assert.Equal(action, Load($"join_screen_timeout = \"{action}\"").JoinScreenTimeout);
        Assert.Throws<ArgumentException>(() => Load("join_screen_timeout = \"always\""));
    }

    [Fact]
    public void Invalid_worker_frames_can_be_rejected()
    {
        Assert.Equal("drop", Load("").WorkerFrameOnInvalid);
        Assert.Equal("reject", Load("worker_frame_on_invalid = \"reject\"").WorkerFrameOnInvalid);
    }

    [Fact]
    public void OutputPolicy_loads_the_configured_webhook_independently_of_input_policy()
    {
        var governance = Load($"""
            [governance]
            output_policy = "webhook"
            output_policy_webhook_url = "https://output.example/rules"
            output_policy_webhook_secret = "{Secret}"
            output_policy_webhook_timeout_s = 1.25
            policy_webhook_url = "https://input.example/check"
            """).Governance;

        Assert.Equal("webhook", governance.OutputPolicy);
        Assert.Equal("https://output.example/rules", governance.OutputPolicyWebhookUrl);
        Assert.Equal(Secret, governance.OutputPolicyWebhookSecret);
        Assert.Equal(1.25, governance.OutputPolicyWebhookTimeoutS);
        Assert.Equal("https://input.example/check", governance.PolicyWebhookUrl);
        Assert.Null(governance.PolicyWebhookSecret);
    }

    [Fact]
    public void Audit_chain_needs_both_the_switch_and_the_file()
    {
        Assert.False(Load("[audit]\nchain_file = \"/audit.log\"").Audit.ChainEnabled);
        var audit = Load("[audit]\nchain_enabled = true\nchain_file = \"/audit.log\"").Audit;
        Assert.True(audit.ChainEnabled);
        Assert.Equal("/audit.log", audit.ChainFile);
        Assert.Throws<ArgumentException>(() => Load("[audit]\nchain_enabled = true"));
    }

    private const string Secret = "hunter2-kept-quiet"; // pragma: allowlist secret

    private static readonly JsonElement Schema = Golden("configschema_golden.json");
    private static readonly JsonElement Defaults = Golden("serverdefaults_golden.json").GetProperty("config");

    private static readonly string OfficeKey = Golden("gatewaypass_golden.json")
        .GetProperty("keys").GetProperty("office").GetProperty("public_pem").GetString()!.Replace("\n", "\\n", StringComparison.Ordinal);

    private static JsonElement Golden(string name) =>
        JsonDocument.Parse(File.ReadAllText(Path.Combine(Path.GetDirectoryName(ServerConfigNestedKeyTests.LocateGolden())!, name))).RootElement;

    private static UtermServerConfig Load(string toml)
    {
        var path = Path.Combine(Path.GetTempPath(), "uterm-setting-" + Guid.NewGuid().ToString("N") + ".toml");
        File.WriteAllText(path, toml);
        try
        {
            return ConfigLoader.Load(path);
        }
        finally
        {
            File.Delete(path);
        }
    }

    /// <summary>Every setting, with its section or null, and a file that sets it.</summary>
    private static IEnumerable<(string Name, string? Section, string Key, Setting Setting, Func<string, string> File)> All()
    {
        foreach (var (key, setting) in SettingTable.TopLevel)
        {
            yield return (key, null, key, setting, value => $"{key} = {value}\n");
        }

        foreach (var (section, table) in SettingTable.Sections)
        {
            foreach (var (key, setting) in table.Settings)
            {
                var head = !table.Many ? $"[{section}]\n"
                    : $"[[{section}]]\n" + (section == "sessions" && key != "session_id" ? "session_id = \"s1\"\n" : "");
                yield return ($"{section}.{key}", section, key, setting, value => $"{head}{key} = {value}\n{Needed(section, key)}");
            }
        }
    }

    /// <summary>What a setting may not be written without.</summary>
    private static string Needed(string section, string key) => (section, key) switch
    {
        ("governance", "output_policy") => "output_policy_webhook_url = \"https://x.example\"\n",
        ("governance", "output_policy_webhook_url") => "output_policy = \"webhook\"\n",
        ("governance", "output_policy_webhook_secret") => "output_policy = \"webhook\"\noutput_policy_webhook_url = \"https://x.example\"\n",
        ("control_plane", "backend") => "database_url = \"file:x\"\n",
        ("audit", "chain_enabled") => "chain_file = \"/x\"\n",
        ("session_persistence", "persist_capture" or "previous_keep_days") => "state_dir = \"/x\"\n",
        ("pam", "capture_owner") => "capture_owner_hook_url = \"https://x.example\"\ncapture_owner_hook_secret = \"x\"\n",
        _ => "",
    };

    /// <summary>A value that is neither the setting's default nor served.</summary>
    private static string Unusual(string name, Setting setting) => name switch
    {
        "auth.gateways" => $$"""[{ id = "office", public_key = "{{OfficeKey}}" }]""",
        "recording.screen_interval_s" => "1.5",
        "pam.capture_socket_mode" => "0o660",
        "session_persistence.state_dir" => "\"/state\"",
        "sessions.connector_type" => "\"ssh\"",
        "security.egress_proxy_url" => "\"http://proxy.example:3128\"",
        _ when name.EndsWith("_url", StringComparison.Ordinal) => "\"https://elsewhere.example\"",
        _ => setting.Kind.Name switch
        {
            "bool" => setting.Default is true ? "false" : "true",
            "int" => "77",
            "float" => "3.5",
            "list" => setting.Kind == SettingKind.Wholes ? "[7]" : "[\"x\"]",
            "dict" => "{ x = 1 }",
            "datetime" => "2026-07-30T00:00:00Z",
            "literal" => $"\"{setting.Kind.Choices.Except(setting.Serves).Last(choice => !choice.Equals(setting.Default))}\"",
            _ => "\"something-else\"",
        },
    };

    [Fact]
    public void The_table_lists_what_the_reference_takes()
    {
        static string Described(JsonElement spec)
        {
            var kind = spec.GetProperty("kind").GetString()!;
            return kind == "literal" ? "literal " + string.Join('|', spec.GetProperty("choices").EnumerateArray())
                : kind == "list" ? $"list {spec.GetProperty("item").GetProperty("kind")}"
                : kind;
        }

        static string Ours(SettingKind kind) => kind.Name == "literal" ? "literal " + string.Join('|', kind.Choices)
            : kind.Name == "list" ? "list " + (kind == SettingKind.Wholes ? "int" : kind == SettingKind.Gateways ? "model" : "str")
            : kind.Name;

        static List<string> Sorted(IEnumerable<string> rows) => rows.Order(StringComparer.Ordinal).ToList();

        var sections = new List<string>();
        var scalars = new List<string>();
        foreach (var field in Schema.GetProperty("top_level_spec").EnumerateObject())
        {
            var spec = field.Value;
            var many = spec.GetProperty("kind").GetString() == "list";
            if (many) spec = spec.GetProperty("item");
            if (spec.GetProperty("kind").GetString() == "model") sections.Add($"{field.Name} {spec.GetProperty("name")} {many}");
            else scalars.Add($"{field.Name} {Described(spec)}");
        }

        Assert.Equal(Sorted(sections), Sorted(SettingTable.Sections.Select(one => $"{one.Key} {one.Value.Model} {one.Value.Many}")));
        Assert.Equal(Sorted(scalars), Sorted(SettingTable.TopLevel.Select(one => $"{one.Key} {Ours(one.Value.Kind)}")));
        foreach (var (section, table) in SettingTable.Sections)
        {
            var recorded = Schema.GetProperty("specs").GetProperty(table.Model).EnumerateObject().Select(field => $"{field.Name} {Described(field.Value)}");
            Assert.Equal((section, string.Join('\n', Sorted(recorded))), (section, string.Join('\n', Sorted(table.Settings.Select(one => $"{one.Key} {Ours(one.Value.Kind)}")))));
        }
    }

    /// <summary>A default the table has wrong would warn of a file that spells it out, or be silent about one that does not.</summary>
    [Fact]
    public void A_setting_without_effect_knows_its_default()
    {
        var target = Schema.GetProperty("cases").EnumerateArray()
            .First(one => one.GetProperty("model").GetString() == "GraphicalTargetConfig" && one.TryGetProperty("accepted", out _)).GetProperty("accepted");
        foreach (var (name, section, key, setting, _) in All().Where(one => one.Setting.Handling != SettingHandling.Applied && one.Name != "sessions.created_at"))
        {
            var table = section switch
            {
                null => Defaults,
                "sessions" => Defaults.GetProperty("sessions")[0],
                "graphical_targets" => target,
                _ => Defaults.GetProperty(section),
            };
            var recorded = table.GetProperty(key);
            var expected = recorded.ValueKind == JsonValueKind.Array && recorded.GetArrayLength() == 0 ? "null" : recorded.GetRawText();
            Assert.Equal((name, expected), (name, Regex.Replace(CanonicalJson.Serialize(setting.Default), "\\s", "")));
            Assert.NotEmpty(setting.Reason!);
        }
    }

    /// <summary>What is applied has a property, which something outside the loader reads; what is not has none.</summary>
    [Fact]
    public void A_setting_is_read_exactly_when_it_is_said_to_be()
    {
        static PropertyInfo? Property(Type type, string key) => type.GetProperties(BindingFlags.Public | BindingFlags.Instance)
            .FirstOrDefault(one => string.Equals(one.Name, key.Replace("_", "", StringComparison.Ordinal), StringComparison.OrdinalIgnoreCase));

        var package = Directory.GetParent(ServerConfigNestedKeyTests.LocateGolden())!.Parent!.Parent!.FullName;
        var source = string.Concat(Directory.EnumerateFiles(Path.Combine(package, "provide-uterm-csharp", "src", "Provide.Uterm"), "*.cs", SearchOption.AllDirectories)
            .Where(file => !Regex.IsMatch(file, "[/\\\\](obj|bin|ServerConfig)[/\\\\]")).Select(File.ReadAllText));
        foreach (var (name, section, key, setting, _) in All())
        {
            var holder = section switch
            {
                null => typeof(UtermServerConfig),
                "sessions" => typeof(SessionDefinition),
                "graphical_targets" => typeof(ServerConfig.GraphicalTargetDefinition),
                _ => Property(typeof(UtermServerConfig), section)?.PropertyType,
            };
            var property = holder is null ? null : Property(holder, key);
            // Folded into the target's config, and into the two JWT settings.
            var folded = name is "graphical_targets.vm_name" or "auth.cf_access_team_domain";
            var acts = setting.Handling == SettingHandling.Applied || setting.Serves.Length > 0;
            Assert.True(folded || acts == property is not null, name);
            Assert.True(folded || !acts || Regex.IsMatch(source, $@"\.{property!.Name}\b"), $"{name} is read by nothing");
        }
    }

    [Fact]
    public void What_has_no_effect_is_noticed_and_what_asks_for_nothing_is_not()
    {
        foreach (var (name, section, _, setting, file) in All())
        {
            var asked = Load(file(Unusual(name, setting))).Unserved.Where(one => one.Name == name).ToList();
            if (setting.Handling == SettingHandling.Applied)
            {
                Assert.True(asked.Count == 0, name);
                continue;
            }

            var one = Assert.Single(asked);
            Assert.Equal((name, setting, section == "sessions" ? "s1" : null), (one.Name, one.Setting, one.SessionId));
            foreach (var value in setting.Serves.Append(setting.Default).Where(value => value is not null))
            {
                var preset = value is "" ? "\"\"" : name == "pam.capture_socket_mode" ? "0o600" : JsonSerializer.Serialize(value);
                Assert.DoesNotContain(Load(file(preset)).Unserved, other => other.Name == name);
            }

            if (setting.Default is null && setting.Kind == SettingKind.Text) Assert.DoesNotContain(Load(file("\"\"")).Unserved, other => other.Name == name);
        }

        Assert.Empty(Load("[governance]\nexternal_connectors = []\n[pam]\nrequire_peer_uids = []").Unserved);
    }

    /// <summary>What a value should be is said by its name, and never the value: half of these are credentials.</summary>
    [Fact]
    public void A_value_of_the_wrong_kind_is_refused_and_not_quoted()
    {
        foreach (var (name, section, key, setting, file) in All())
        {
            var index = section is not null && SettingTable.Sections[section].Many ? $"{section}.0.{key}" : name;
            foreach (var wrong in setting.Kind.Name == "list" ? new[] { $"\"{Secret}\"", $"[[\"{Secret}\"]]" }
                : setting.Kind.Name is "str" or "path" ? [$"[\"{Secret}\"]"] : new[] { $"\"{Secret}\"", $"[\"{Secret}\"]" })
            {
                var refusal = Assert.Throws<ArgumentException>(() => Load(file(wrong))).Message;
                Assert.StartsWith(name == "pam.capture_socket_mode" ? name : $"{index}: Input", refusal, StringComparison.Ordinal);
                Assert.DoesNotContain(Secret, refusal, StringComparison.Ordinal);
            }
        }
    }

    /// <summary>Every recorded file that TOML can hold is taken or refused as Pydantic does, in its words.</summary>
    [Fact]
    public void The_recorded_files_are_taken_and_refused_as_the_reference_does()
    {
        static bool HoldsNull(JsonElement value) => value.ValueKind switch
        {
            JsonValueKind.Null => true,
            JsonValueKind.Object => value.EnumerateObject().Any(one => HoldsNull(one.Value)),
            JsonValueKind.Array => value.EnumerateArray().Any(HoldsNull),
            _ => false,
        };

        static string Toml(JsonElement value) => value.ValueKind switch
        {
            JsonValueKind.Object => "{ " + string.Join(", ", value.EnumerateObject().Select(one => $"\"{one.Name}\" = {Toml(one.Value)}")) + " }",
            JsonValueKind.Array => "[" + string.Join(", ", value.EnumerateArray().Select(Toml)) + "]",
            _ => value.GetRawText(),
        };

        var sections = SettingTable.Sections.ToDictionary(one => one.Value.Model, one => one, StringComparer.Ordinal);
        var replayed = 0;
        foreach (var one in Schema.GetProperty("cases").EnumerateArray().Concat(Schema.GetProperty("top_level_cases").EnumerateArray()))
        {
            var kwargs = one.GetProperty("kwargs");
            if (HoldsNull(kwargs)) continue;
            replayed++;
            var body = string.Join('\n', kwargs.EnumerateObject().Select(field => $"{field.Name} = {Toml(field.Value)}"));
            if (one.TryGetProperty("model", out var model))
            {
                // The one model that is a list inside a section.
                var head = model.GetString() == "GatewayConfig" ? "[[auth.gateways]]" : sections[model.GetString()!] is var (section, table) && table.Many ? $"[[{section}]]" : $"[{section}]";
                body = $"{head}\n{body}";
            }

            var refusal = Record.Exception(() => Load(body))?.Message;
            if (!one.TryGetProperty("errors", out var errors))
            {
                Assert.Equal((body, null), (body, refusal));
                continue;
            }

            // Pydantic tells of every mistake and this port of the first it meets.
            var expected = errors.EnumerateArray()
                .Select(error => error.GetProperty("msg").GetString()!.Replace("Value error, ", "", StringComparison.Ordinal))
                .Select(text => Regex.Replace(text, " for <class .*", ""));
            Assert.True(refusal is not null && expected.Any(refusal.EndsWith), $"{body}\n{refusal}\n{string.Join('\n', expected)}");
        }

        Assert.True(replayed > 150, $"{replayed}");
    }

    [Theory]
    [InlineData("sessions = 5", "sessions: Input should be a valid list")]
    [InlineData("sessions = [5]", "sessions.0: Input should be a valid dictionary or instance of SessionDefinition")]
    [InlineData("server = 5", "server: Input should be a valid dictionary or instance of ServerBindConfig")]
    [InlineData("[[sessions]]\nconnector_type = \"shell\"", "session_id is required for each [[sessions]] entry")]
    [InlineData("[[sessions]]\nsession_id = \" \"", "session_id is required for each [[sessions]] entry")]
    [InlineData(
        "[[sessions]]\nsession_id = \"s1\"\nconnector_type = \"serial\"",
        "invalid connector_type for 's1': 'serial' \u2014 must be one of ['external', 'pty', 'pty_capture', 'shell', 'ssh', 'telnet', 'ushell', 'websocket']")]
    [InlineData("nonsense = 1\n[server]\nhsot = 1", "nonsense: Extra inputs are not permitted")]
    [InlineData("max_workers = 0\n[server]\nhsot = 1", "server.hsot: Extra inputs are not permitted")]
    [InlineData("[control_plane]\nbackend = \"sqlite\"\ndatabase_url = \" \"", "control_plane.database_url is required when control_plane.backend='sqlite'")]
    public void A_file_that_makes_no_sense_is_refused(string toml, string refusal) =>
        Assert.Equal(refusal, Assert.Throws<ArgumentException>(() => Load(toml)).Message);

    [Fact]
    public void Settings_reach_the_server()
    {
        var config = Load("""
            allow_stale_owner_role_resume = true
            [control_plane]
            backend = "sqlite"
            database_url = "sqlite+aiosqlite:///x.db"
            [governance]
            policy_webhook_url = "https://policy.example/ask"
            policy_webhook_secret = "0123456789abcdef0123456789abcdef" # pragma: allowlist secret
            """);
        Assert.Equal((true, "sqlite", "https://policy.example/ask"),
            (config.AllowStaleOwnerRoleResume, config.ControlPlane.Backend, config.Governance.PolicyWebhookUrl));
    }

    [Fact]
    public void Tables_may_be_written_inline_and_numbers_as_text()
    {
        var config = Load("""
            sessions = [{ session_id = " s1 ", connector_type = " ", display_name = "", port = 23 }, { session_id = "s2" }]
            graphical_targets = [{ vm_name = "vm-1", target_address = "h:1", protocol = "litevirt" }, { vm_name = "vm-2", config = { vm_name = "vm-3" } }, { vm_name = "" }]
            max_connections_per_principal = 99999999999
            [server]
            port = "8123"
            max_sessions = -99999999999
            [recording]
            enabled_by_default = "yes"
            max_bytes = 99999999999
            retention_s = 86400
            """);
        Assert.Equal(["s1 s1 shell", "s2 s2 shell"], config.Sessions.Select(one => $"{one.SessionId} {one.DisplayName} {one.ConnectorType}"));
        Assert.Equal(23L, config.Sessions[0].ConnectorConfig["port"]);
        Assert.Equal(["vm-1", "vm-3", null], config.GraphicalTargets.Select(one => one.Config.GetValueOrDefault("vm_name")));
        Assert.Equal((8123, int.MinValue, int.MaxValue), (config.Server.Port, config.Server.MaxSessions, config.MaxConnectionsPerPrincipal));
        Assert.Equal(
            (true, 99999999999, 86400),
            (config.Recording.EnabledByDefault, config.Recording.MaxBytes, config.Recording.RetentionS));
    }

    [Fact]
    public void A_server_does_not_start_without_what_it_was_asked_for()
    {
        var config = Load("""
            [recording]
            store_type = "webhook"
            webhook_url = "https://elsewhere.example"
            [audit]
            chain_enabled = true
            chain_file = "/x"
            [governance]
            telemetry_webhook_url = "https://elsewhere.example"
            """);
        Assert.Equal(
            "recording.store_type: the C# server does not implement this value: it serves local, memory, null\n"
            + "governance.telemetry_webhook_url: the C# server does not implement this setting: it sends no telemetry to a webhook",
            Assert.Throws<ArgumentException>(() => ServerFactory.CreateFromConfig(config)).Message);
    }

    [Fact]
    public void A_setting_without_effect_is_told_of()
    {
        var told = new List<string>();
        SettingSupport.Require(
            Load("[pam]\nmode = \"capture\"\n[[sessions]]\nsession_id = \"s1\"\ncreated_at = 2024-01-01T00:00:00Z").Unserved,
            (message, fields) => told.Add($"{message} {string.Join(' ', fields.Select(one => $"{one.Key}={one.Value}"))}"));
        Assert.Equal(
            [
                "setting_without_effect name=sessions.created_at reason=a session is as old as the server's run session_id=s1",
            ],
            told.Order(StringComparer.Ordinal));
    }

    /// <summary>One file is meant for any port, and these are the ones people start from.</summary>
    [Theory]
    [InlineData("docker/server.toml")]
    [InlineData("docker/dev-smoke.toml")]
    [InlineData("docker/etc-uterm/server.toml")]
    [InlineData("scripts/uterm-server.example.toml")]
    [InlineData("scripts/uterm-server.cf-access.example.toml")]
    [InlineData("scripts/uterm-server.jwt.example.toml")]
    [InlineData("scripts/uterm-server.vnc-lab.example.toml")]
    public void The_files_of_the_repository_ask_for_nothing_it_refuses(string file)
    {
        var root = Directory.GetParent(ServerConfigNestedKeyTests.LocateGolden())!.Parent!.Parent!.Parent!.FullName;
        SettingSupport.Require(ConfigLoader.Load(Path.Combine(root, file)).Unserved, (_, _) => { });
    }

    [Fact]
    public void Gateway_and_capture_options_are_bound_to_their_own_fields()
    {
        const string HookSample = "hook-" + Secret;
        var cfg = Load($"""
            [auth]
            ssh_key_max_idle_days = 19
            [[auth.gateways]]
            id = "office"
            public_key = "{OfficeKey}"
            allow_admin = true
            [pam]
            mode = "capture"
            notify_socket = "/run/notify"
            require_peer_uids = [0, 12]
            capture_socket_dir = "/run/logins"
            capture_socket_mode = 0o660
            auto_session = true
            auto_session_command = "/bin/sh"
            relay_url = "https://relay.example"
            relay_token = "{Secret}"
            capture_owner = "hook"
            capture_owner_hook_url = "https://owner.example"
            capture_owner_hook_secret = "{HookSample}"
            capture_owner_hook_timeout_s = 1.75
            tenant_id = "lab"
            [session_persistence]
            persist_capture = true
            previous_keep_days = 11
            previous_scrollback_lines = 231
            state_dir = "/var/state"
            """);
        Assert.Equal(19, cfg.Auth.SshKeyMaxIdleDays);
        var key = Golden("gatewaypass_golden.json").GetProperty("keys").GetProperty("office").GetProperty("public_pem").GetString()!;
        Assert.Equal(new GatewayConfig("office", key, true), Assert.Single(cfg.Auth.Gateways));
        var pam = cfg.Pam;
        Assert.Equal("capture", pam.Mode);
        Assert.Equal("/run/notify", pam.NotifySocket);
        Assert.Equal([0L, 12L], pam.RequirePeerUids);
        Assert.Equal("/run/logins", pam.CaptureSocketDir);
        Assert.Equal(432, pam.CaptureSocketMode);
        Assert.True(pam.AutoSession);
        Assert.Equal("/bin/sh", pam.AutoSessionCommand);
        Assert.Equal("https://relay.example", pam.RelayUrl);
        Assert.Equal(Secret, pam.RelayToken);
        Assert.Equal("hook", pam.CaptureOwner);
        Assert.Equal("https://owner.example", pam.CaptureOwnerHookUrl);
        Assert.Equal(HookSample, pam.CaptureOwnerHookSecret);
        Assert.Equal(1.75, pam.CaptureOwnerHookTimeoutS);
        Assert.Equal("lab", pam.TenantId);
        var kept = cfg.SessionPersistence;
        Assert.True(kept.PersistCapture);
        Assert.Equal(11, kept.PreviousKeepDays);
        Assert.Equal(231, kept.PreviousScrollbackLines);
        Assert.Equal("/var/state", kept.StateDir);
    }
}
