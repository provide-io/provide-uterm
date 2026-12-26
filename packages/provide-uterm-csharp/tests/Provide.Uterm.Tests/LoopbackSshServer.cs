//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using System.Text;
using FxSsh;
using FxSsh.Services;

namespace Provide.Uterm.Tests;

/// <summary>
/// An SSH server on this machine for the client to be tried against. It lets anybody
/// in, and its shell says back what it is told, until it is told "bye".
/// </summary>
internal sealed class LoopbackSshServer : IDisposable
{
    private readonly SshServer _server;

    public LoopbackSshServer()
    {
        // FxSsh takes no port 0, so a free one is found first.
        var probe = new TcpListener(IPAddress.Loopback, 0);
        probe.Start();
        Port = ((IPEndPoint)probe.LocalEndpoint).Port;
        probe.Stop();

        _server = new SshServer(new StartingInfo(IPAddress.Loopback, Port, "SSH-2.0-loopback"));
        var rsa = KeyGenerator.GenerateRsaKeyPem(2048);
        _server.AddHostKey("rsa-sha2-256", rsa);
        _server.AddHostKey("rsa-sha2-512", rsa);
        _server.AddHostKey("ecdsa-sha2-nistp256", KeyGenerator.GenerateECDsaKeyPem("nistp256"));
        _server.ConnectionAccepted += (_, session) => session.ServiceRegistered += (_, service) => Serve(service);
        _server.Start();
    }

    public int Port { get; }

    /// <summary>Lets every session go.</summary>
    public void Stop() => _server.Stop();

    public void Dispose() => _server.Dispose();

    private static void Serve(SshService service)
    {
        if (service is UserAuthService auth) auth.UserAuth += (_, e) => e.Result = true;
        if (service is ConnectionService connection) connection.CommandOpened += (_, e) => OpenShell(e);
    }

    private static void OpenShell(CommandRequestedArgs e)
    {
        e.Agreed = true;
        e.Channel.DataReceived += (_, data) =>
        {
            var said = data.ToArray();
            if (Encoding.UTF8.GetString(said).Contains("bye", StringComparison.Ordinal)) e.Channel.SendClose();
            else e.Channel.SendData(said);
        };
    }
}
