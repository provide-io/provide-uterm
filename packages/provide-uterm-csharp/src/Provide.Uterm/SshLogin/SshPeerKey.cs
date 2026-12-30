//
// SPDX-FileCopyrightText: Copyright (c) 2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Security.Cryptography;

namespace Provide.Uterm.SshLogin;

internal static class SshPeerKey
{
    internal static T Import<T>(ECParameters parameters, Func<ECParameters, T> import)
        where T : AsymmetricAlgorithm
    {
        try
        {
            return import(parameters);
        }
        catch (PlatformNotSupportedException error) when (error.InnerException is CryptographicException)
        {
            // Windows can wrap a rejected peer key in a platform error.
            // Preserve the provider details and the caller's rejection path.
            throw new CryptographicException("The SSH peer key could not be imported.", error);
        }
    }
}
