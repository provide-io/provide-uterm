//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Microsoft.DevTunnels.Ssh;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.SshLogin;

public sealed partial class SshGatewayTests
{
    [Fact]
    public async Task Late_variables_leave_room_for_the_next_shell()
    {
        _desk.Terminal = async socket => await Desk.HearAsync(socket);
        Serve();
        foreach (var row in Rows("gatewaylogin_golden.json", "environment_timing", 1))
        {
            var (session, _) = await ComeAsync(Plain());

            async Task<SshChannel> StartAsync(int count)
            {
                var channel = await session.OpenChannelAsync().WaitAsync(Limit);
                channel.DataReceived += (_, data) => channel.AdjustWindow((uint)data.Count);
                for (var i = 0; i < count; i++)
                    Assert.True(await AskAsync(channel, new Raw("env", Field("LANG"), Field("C")) { WantReply = true }));
                Assert.True(await AskAsync(channel, new Raw("shell") { WantReply = true }));
                return channel;
            }

            var first = await StartAsync(row.GetProperty("first").GetInt32());
            var update = new Raw("env", Field(Text(row, "late_name")!), Field(Text(row, "late_value")!)) { WantReply = true };
            Assert.Equal(row.GetProperty("accepted").GetBoolean(), await AskAsync(first, update));
            await StartAsync(row.GetProperty("next").GetInt32());
            Assert.True(session.IsConnected);
            session.Dispose();
        }
    }
}
