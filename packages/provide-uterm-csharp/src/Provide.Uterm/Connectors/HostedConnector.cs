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

    /// <summary>Begin, and return the frames to begin with. One that connects to something may take its time.</summary>
    Task<IReadOnlyList<Dictionary<string, object?>>> OpenAsync(CancellationToken ct);

    /// <summary>End, with everything that was started.</summary>
    Task EndAsync();

    bool IsConnected();

    /// <summary>What was typed, answered. It may take its time, and <paramref name="ct"/> ends that.</summary>
    Task<IReadOnlyList<Dictionary<string, object?>>> AnswerInputAsync(string data, CancellationToken ct);

    IReadOnlyList<Dictionary<string, object?>> HandleControl(string action);

    IReadOnlyList<Dictionary<string, object?>> SetMode(string mode);

    IReadOnlyList<Dictionary<string, object?>> ClearScreen();

    Dictionary<string, object?> GetSnapshot();

    string GetAnalysis();
}

/// <summary>
/// A connector with another side, which speaks of itself: a server, a program. When it is
/// not connected any more and has nothing left to say, its session has ended.
/// </summary>
internal interface IPolledConnector : IHostedConnector
{
    /// <summary>Wait until there is something for <see cref="Poll"/>, or the other side has ended.</summary>
    Task WaitForOutputAsync(CancellationToken ct);

    /// <summary>What there is to show by now, without waiting for more.</summary>
    IReadOnlyList<Dictionary<string, object?>> Poll();
}
