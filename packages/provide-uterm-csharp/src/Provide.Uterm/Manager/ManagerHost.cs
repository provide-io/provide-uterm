//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

namespace Provide.Uterm.Manager;

/// <summary>Entry point for the uterm-manager binary.</summary>
public static class ManagerHost
{
    public static int Run(string[] args) => Run(args, Environment.GetEnvironmentVariable, Console.Error);

    internal static int Run(string[] args, Func<string, string?> getenv, TextWriter errors) =>
        ManagerProgram.RunAsync(args, getenv, errors).GetAwaiter().GetResult();
}
