//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

namespace Provide.Uterm.Server;

/// <summary>Sessions made for whoever asked, which end when nobody watches them any more.</summary>
public sealed partial class UtermServer
{
    /// <summary>How long one is kept for a browser that comes back, as a page that is reloaded does.</summary>
    internal TimeSpan EphemeralGrace { get; set; } = TimeSpan.FromSeconds(5);

    /// <summary>A browser left: remove the session if it was the last and none comes back.</summary>
    private void RemoveOnceAbandoned(string sessionId)
    {
        if (_deps.Registry.TryGetDefinition(sessionId, out var def) && def.Ephemeral && _deps.Hub.Conn.BrowsersOf(sessionId).Count == 0)
        {
            _ = RemoveAsync();
        }

        async Task RemoveAsync()
        {
            try
            {
                await Task.Delay(EphemeralGrace, _app!.Lifetime.ApplicationStopping).ConfigureAwait(false);
                if (_deps.Hub.Conn.BrowsersOf(sessionId).Count == 0)
                {
                    await DeleteSessionAsync(sessionId, def).ConfigureAwait(false);
                }
            }
            catch (OperationCanceledException)
            {
                // The server stops, and its sessions with it.
            }
        }
    }
}
