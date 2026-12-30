//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import type { ReactNode } from "react";
import styles from "./PageTitle.module.css";

/** A document heading for workspaces whose visible title is part of navigation. */
export function PageTitle({ children }: { children: ReactNode }) {
  return <h1 className={styles.hidden}>{children}</h1>;
}
