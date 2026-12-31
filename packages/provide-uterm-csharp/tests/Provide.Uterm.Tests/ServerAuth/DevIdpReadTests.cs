//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.ServerAuth;

namespace Provide.Uterm.Tests.ServerAuth;

public sealed class DevIdpReadTests
{
    [Fact]
    public void LockedFileIsUnavailableUntilWriterClosesIt()
    {
        var path = Path.GetTempFileName();
        try
        {
            using (var writer = new FileStream(path, FileMode.Truncate, FileAccess.Write, FileShare.None))
            {
                writer.Write("sample\n"u8);
                writer.Flush();
                Assert.True(File.Exists(path));
                Assert.Null(DevIdp.ReadDevToken(path));
            }

            Assert.Equal("sample", DevIdp.ReadDevToken(path));
        }
        finally
        {
            File.Delete(path);
        }
    }
}
