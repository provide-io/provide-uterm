// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Who is at the SSH gateway: how many in all, and how many from one place that
//! have not logged in.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

const MAX_CONNECTIONS: usize = 1_000;
const MAX_WAITING_PER_PLACE: usize = 10;

/// Where somebody comes from. One place has one IPv4 address, but a whole /64
/// of IPv6.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Place {
    V4(u32),
    V6(u128),
}

impl Place {
    fn of(address: IpAddr) -> Self {
        match address.to_canonical() {
            IpAddr::V4(address) => Self::V4(address.to_bits()),
            IpAddr::V6(address) => Self::V6(address.to_bits() >> 64),
        }
    }
}

#[derive(Debug, Default)]
struct Counts {
    connections: usize,
    /// Of places that somebody waits at.
    waiting: HashMap<Place, usize>,
}

/// Counts who is at the gateway.
#[derive(Debug, Clone)]
pub(super) struct Doorway {
    counts: Arc<Mutex<Counts>>,
    max_connections: usize,
    max_waiting: usize,
}

impl Default for Doorway {
    fn default() -> Self {
        Self::with_room(MAX_CONNECTIONS, MAX_WAITING_PER_PLACE)
    }
}

impl Doorway {
    pub(super) fn with_room(max_connections: usize, max_waiting: usize) -> Self {
        Self {
            counts: Arc::default(),
            max_connections,
            max_waiting,
        }
    }

    fn counts(&self) -> MutexGuard<'_, Counts> {
        self.counts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Room for somebody from `address`, or `None` when there is none.
    pub(super) fn come(&self, address: IpAddr) -> Option<Caller> {
        let place = Place::of(address);
        let mut counts = self.counts();
        let waiting = counts.waiting.get(&place).copied().unwrap_or(0);
        if counts.connections >= self.max_connections || waiting >= self.max_waiting {
            return None;
        }
        counts.connections += 1;
        counts.waiting.insert(place, waiting + 1);
        Some(Caller {
            doorway: self.clone(),
            address: address.to_canonical(),
            waits: true,
        })
    }
}

/// Somebody at the gateway; there is room again once this is dropped.
#[derive(Debug)]
pub(super) struct Caller {
    doorway: Doorway,
    address: IpAddr,
    waits: bool,
}

impl Caller {
    /// Their address in the one form a pass takes.
    pub(super) fn address(&self) -> String {
        self.address.to_string()
    }

    /// They wait no more, and so make room for the next.
    pub(super) fn logged_in(&mut self) {
        if !std::mem::take(&mut self.waits) {
            return;
        }
        let place = Place::of(self.address);
        let mut counts = self.doorway.counts();
        match counts.waiting.get_mut(&place) {
            Some(count) if *count > 1 => *count -= 1,
            _ => {
                counts.waiting.remove(&place);
            }
        }
    }
}

impl Drop for Caller {
    fn drop(&mut self) {
        self.logged_in();
        self.doorway.counts().connections -= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn a_place_is_one_ipv4_address_or_a_64_of_ipv6() {
        let doorway = Doorway::default();
        let mut all = Vec::new();
        for number in 0..MAX_WAITING_PER_PLACE {
            all.push(doorway.come(ip(&format!("2001:db8::{number:x}"))).unwrap());
            all.push(doorway.come(ip(&format!("192.0.2.{number}"))).unwrap());
            all.push(doorway.come(ip("198.51.100.1")).unwrap());
        }
        assert!(doorway.come(ip("2001:db8:0:0:ffff::1")).is_none());
        all.push(doorway.come(ip("2001:db8:0:1::1")).unwrap());
        assert!(doorway.come(ip("198.51.100.1")).is_none());
        // The same address in its other form.
        assert!(doorway.come(ip("::ffff:198.51.100.1")).is_none());
        all[0].logged_in();
        all[0].logged_in();
        all.push(doorway.come(ip("2001:db8::2")).unwrap());
        assert!(doorway.come(ip("2001:db8::2")).is_none());
        drop(all.remove(2));
        all.push(doorway.come(ip("198.51.100.1")).unwrap());
        assert!(doorway.come(ip("198.51.100.1")).is_none());
        // Nothing is kept of who is gone.
        all.clear();
        let counts = doorway.counts();
        assert_eq!((counts.connections, counts.waiting.len()), (0, 0));
    }

    #[test]
    fn a_thousand_connections_are_enough() {
        let doorway = Doorway::default();
        let mut all = Vec::new();
        for number in 0..MAX_CONNECTIONS {
            let address = format!("10.0.{}.{}", number / 256, number % 256);
            let mut caller = doorway.come(ip(&address)).unwrap();
            caller.logged_in();
            all.push(caller);
        }
        assert!(doorway.come(ip("192.0.2.1")).is_none());
        all.pop();
        let one = doorway.come(ip("192.0.2.1"));
        assert!(one.is_some());
        assert!(doorway.come(ip("192.0.2.2")).is_none());
    }

    #[test]
    fn an_address_has_the_one_form_that_a_pass_takes() {
        let doorway = Doorway::default();
        for (address, said) in [
            ("192.0.2.7", "192.0.2.7"),
            ("::ffff:192.0.2.7", "192.0.2.7"),
            ("2001:DB8:0::1", "2001:db8::1"),
        ] {
            assert_eq!(doorway.come(ip(address)).unwrap().address(), said);
        }
    }
}
