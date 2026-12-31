//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { useEffect, useRef } from "react";
import { mountCommands } from "../../../../provide-uterm-frontend/src/commands";
import type { AppBootstrap } from "../../api/types";
import { panelsLink } from "../session/panelsLink";
import styles from "./AppHeader.module.css";

interface Crumb {
  label: string;
  href?: string;
  content?: React.ReactNode;
}

interface AppHeaderProps {
  bootstrap: AppBootstrap;
  crumbs?: Crumb[];
  right?: React.ReactNode;
}

export function AppHeader({ bootstrap, crumbs, right }: AppHeaderProps) {
  const commands = useRef<HTMLSpanElement>(null);
  const { app_path: base, ssh_keys: keys, page_kind: page } = bootstrap;
  const workspace = bootstrap.session_id && (page === "operator" || page === "session")
    ? panelsLink(bootstrap, bootstrap.session_id) : undefined;
  useEffect(() => mountCommands(commands.current, [
    ...(workspace ? [{ label: "Open in Panels", terms: "workspace split record follow", href: workspace }] : []),
    ...(page === "dashboard" ? [] : [{ label: "Switch sessions", terms: "home dashboard list", href: `${base}/` }]),
    ...(page === "connect" ? [] : [
      { label: "Connect to a machine", terms: "ssh remote server", href: `${base}/connect?transport=ssh` },
      { label: "Try ushell", terms: "new terminal uterm demo shell connect", href: `${base}/connect?transport=shell` },
      { label: "Connect using Telnet", terms: "remote machine", href: `${base}/connect?transport=telnet` },
    ]),
    ...(keys ? [{ label: "Manage SSH keys", terms: "login access", href: `${base}/ssh-keys` }] : []),
  ]), [base, keys, page, workspace]);
  const allCrumbs: Crumb[] = [
    { label: "Dashboard", href: `${bootstrap.app_path}/` },
    ...(crumbs ?? []),
  ];

  return (
    <header className={styles.header}>
      <a href="#ut-main" className={styles.skip}>Skip to content</a>
      <a href={`${bootstrap.app_path}/`} className={styles.brand} aria-label="uTerm home">
        <span>uterm</span>
      </a>
      <nav className={styles.nav} aria-label="Breadcrumb">
        {allCrumbs.map((crumb, i) => (
          <span key={crumb.label} className={styles.crumbWrap}>
            {i > 0 && <span className={styles.separator}>/</span>}
            {crumb.href && i < allCrumbs.length - 1 ? (
              <a className={styles.link} href={crumb.href}>{crumb.label}</a>
            ) : crumb.content ?? (
              <span className={i === allCrumbs.length - 1 ? styles.active : styles.link}>{crumb.label}</span>
            )}
          </span>
        ))}
      </nav>
      {right && <div className={styles.right}>{right}</div>}
      <span ref={commands} className={styles.commands} />
    </header>
  );
}
