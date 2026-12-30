//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

namespace Provide.Uterm.Manager;

/// <summary>Entry point for the uterm-manager binary.</summary>
public static class ManagerHost
{
    public static int Run(string[] args, Action<string>? configureDiagnostics = null) =>
        Run(args, Environment.GetEnvironmentVariable, Console.Error, configureDiagnostics);

    internal static int Run(string[] args, Func<string, string?> getenv, TextWriter errors, Action<string>? configureDiagnostics = null) =>
        ManagerProgram.RunAsync(args, getenv, errors, configureDiagnostics).GetAwaiter().GetResult();
}
