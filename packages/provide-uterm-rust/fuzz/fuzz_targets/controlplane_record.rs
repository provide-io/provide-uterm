// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Stored graphical targets, as another writer may have left them: both
//! engines give back what they took, and the registry reads it.

#![no_main]

use std::sync::{Arc, LazyLock};

use libfuzzer_sys::fuzz_target;
use provide_uterm::controlplane::{bootstrap, Config, Engine, GraphicalTargetRecord};
use provide_uterm::graphical::{ControlPlaneRegistry, Registry, Scope};

static ENGINES: LazyLock<[Arc<dyn Engine>; 2]> = LazyLock::new(|| {
    [Config::default(), Config::sqlite(":memory:")].map(|config| {
        let engine = bootstrap::new(config);
        engine.migrate().expect("migrate");
        engine
    })
});

fuzz_target!(
    |input: (&str, &str, Option<&str>, &str, i64, f64, Option<f64>)| {
        let (id, tenant, extra, config, width, created_at, updated_at) = input;
        let extra = extra.map(str::to_owned);
        let record = GraphicalTargetRecord {
            target_id: id.to_owned(),
            tenant_id: tenant.to_owned(),
            display_name: tenant.to_owned(),
            protocol: tenant.to_owned(),
            endpoint: extra.clone(),
            secret: extra.clone(),
            width,
            height: width,
            is_system: width > 0,
            is_static: width < 0,
            ca_secret_ref: extra.clone(),
            client_cert_secret_ref: None,
            client_key_secret_ref: extra.clone(),
            config: config.to_owned(),
            created_by: extra,
            created_at,
            updated_by: None,
            updated_at,
        };
        let reads = ENGINES.each_ref().map(|engine| {
            let mut tx = engine.begin().expect("begin");
            let store = tx.graphical_target_store();
            store.put_graphical_target(&record).ok()?;
            let read = store.get_graphical_target(id).expect("get");
            tx.commit().expect("commit");
            let registry = ControlPlaneRegistry::new(Arc::clone(engine));
            let seen = registry.get(&Scope::system(), id).expect("registry get");
            registry.delete(&Scope::system(), id).expect("delete");
            Some((read.expect("the record"), seen.expect("the target")))
        });
        assert_eq!(reads[0], reads[1]);
        if let Some((read, _)) = &reads[0] {
            assert_eq!(
                (&read.target_id, &read.tenant_id),
                (&record.target_id, &record.tenant_id)
            );
        }
    }
);
