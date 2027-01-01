//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Reflection;

namespace Provide.Uterm;

/// <summary>The package version from VERSION, without the source revision appended by the .NET SDK.</summary>
internal static class PackageVersion
{
    internal static string Current { get; } = typeof(PackageVersion).Assembly
        .GetCustomAttribute<AssemblyInformationalVersionAttribute>()!.InformationalVersion.Split('+', 2)[0];
}
