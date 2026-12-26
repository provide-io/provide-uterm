//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

namespace Provide.Uterm.Connectors;

/// <summary>
/// The connector of a session that this server hosts: what the reference's
/// <c>SessionConnector</c> is to its runtime. What it says is a worker's frames.
/// </summary>
public interface IHostedConnector
{
    /// <summary>
    /// Where frames go that answer nothing: a program's output, the pictures of an
    /// animation. It answers whether the session still has a use for them.
    /// </summary>
    Func<Dictionary<string, object?>, Task<bool>>? Show { get; set; }

    /// <summary>Begin, and return the frames to begin with.</summary>
    IReadOnlyList<Dictionary<string, object?>> Open();

    /// <summary>End, with everything that was started.</summary>
    void Stop();

    bool IsConnected();

    /// <summary>What was typed, answered. It may take its time, and <paramref name="ct"/> ends that.</summary>
    Task<IReadOnlyList<Dictionary<string, object?>>> AnswerInputAsync(string data, CancellationToken ct);

    IReadOnlyList<Dictionary<string, object?>> HandleControl(string action);

    IReadOnlyList<Dictionary<string, object?>> SetMode(string mode);

    IReadOnlyList<Dictionary<string, object?>> ClearScreen();

    Dictionary<string, object?> GetSnapshot();

    string GetAnalysis();
}
