//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Runtime.CompilerServices;

namespace Provide.Uterm.Tests;

/// <summary>
/// Gives the suite, and every process it starts, a dev token file of its own. A
/// server in dev-token mode writes its token when it starts, by default over the
/// one the developer's running server handed out.
/// </summary>
internal static class DevTokenPath
{
    [ModuleInitializer]
    internal static void Isolate()
    {
        var directory = Directory.CreateTempSubdirectory("uterm-tests-");
        Environment.SetEnvironmentVariable("UTERM_DEV_TOKEN_PATH", Path.Combine(directory.FullName, "dev_token"));
        AppDomain.CurrentDomain.ProcessExit += (_, _) => directory.Delete(recursive: true);
    }
}
