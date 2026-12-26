//! How often something may happen, counted in memory.

use std::{
    collections::HashMap,
    hash::Hash,
    net::{IpAddr, Ipv6Addr},
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use connect_push::{RevocationId, WakeKind};

/// Allows `burst` events at once and then one more after each `every`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rate {
    /// Events at once after a quiet time.
    pub burst: u32,
    /// Time for one more event.
    pub every: Duration,
}

impl Rate {
    const fn new(burst: u32, every_ms: u64) -> Self {
        Self {
            burst,
            every: Duration::from_millis(every_ms),
        }
    }
}

/// The limits of the gateway.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Requests from one network address. Many phones of one mobile operator can
    /// share an address, so this is generous.
    pub requests: Rate,
    /// Requests from one network address that Google or Apple refused because
    /// there is no such phone. Anyone can seal an invented push address, and too
    /// many of them would get the gateway itself blocked.
    pub failures: Rate,
    /// Pushes about messages with the permissions of one contact.
    pub contact_messages: Rate,
    /// Pushes about calls with the permissions of one contact.
    pub contact_calls: Rate,
    /// Pushes about messages to one phone from everyone.
    pub phone_messages: Rate,
    /// Pushes about calls to one phone from everyone.
    pub phone_calls: Rate,
    /// How many addresses, contacts or phones each limit remembers. When there
    /// are more at the same time, new ones have to wait.
    pub entries: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            requests: Rate::new(300, 200),
            failures: Rate::new(30, 10_000),
            contact_messages: Rate::new(5, 60_000),
            contact_calls: Rate::new(5, 15_000),
            phone_messages: Rate::new(60, 5_000),
            phone_calls: Rate::new(20, 5_000),
            entries: 500_000,
        }
    }
}

/// Remembers for each key only when it will be as if it had never been used.
struct Table<K> {
    rate: Rate,
    entries: usize,
    clear_at: HashMap<K, Instant>,
    next_cleaning: Option<Instant>,
}

impl<K: Eq + Hash> Table<K> {
    fn new(rate: Rate, entries: usize) -> Self {
        Self {
            rate,
            entries,
            clear_at: HashMap::new(),
            next_cleaning: None,
        }
    }

    /// Returns when `key` will be clear after one more event, or how long to
    /// wait for that event.
    fn next(&self, key: &K, now: Instant) -> Result<Instant, Duration> {
        let clear_at = self.clear_at.get(key).map_or(now, |&at| at.max(now)) + self.rate.every;
        let too_much = (clear_at - now).saturating_sub(self.rate.every * self.rate.burst);
        if too_much.is_zero() {
            Ok(clear_at)
        } else {
            Err(too_much)
        }
    }

    fn take(&mut self, key: K, now: Instant) -> Result<(), Duration> {
        let clear_at = self.next(&key, now)?;
        if self.clear_at.len() >= self.entries && !self.clear_at.contains_key(&key) {
            // Going through all of them for each request would itself be a way to
            // keep the gateway busy.
            if self.next_cleaning.is_none_or(|at| at <= now) {
                self.clear_at.retain(|_, &mut at| at > now);
                self.next_cleaning = Some(now + Duration::from_secs(1));
            }
            if self.clear_at.len() >= self.entries {
                return Err(self.rate.every);
            }
        }
        self.clear_at.insert(key, clear_at);
        Ok(())
    }
}

/// Names a phone without keeping its push address.
pub(crate) type PhoneId = [u8; 32];

struct Tables {
    requests: Table<IpAddr>,
    failures: Table<IpAddr>,
    contact_messages: Table<RevocationId>,
    contact_calls: Table<RevocationId>,
    phone_messages: Table<PhoneId>,
    phone_calls: Table<PhoneId>,
}

pub(crate) struct Limiter(Mutex<Tables>);

impl Limiter {
    pub(crate) fn new(limits: &Limits) -> Self {
        let entries = limits.entries;
        Self(Mutex::new(Tables {
            requests: Table::new(limits.requests, entries),
            failures: Table::new(limits.failures, entries),
            contact_messages: Table::new(limits.contact_messages, entries),
            contact_calls: Table::new(limits.contact_calls, entries),
            phone_messages: Table::new(limits.phone_messages, entries),
            phone_calls: Table::new(limits.phone_calls, entries),
        }))
    }

    fn with<T>(&self, work: impl FnOnce(&mut Tables, Instant) -> T) -> T {
        // The tables are never left half changed.
        let mut tables = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        work(&mut tables, Instant::now())
    }

    /// Counts a request. An error is the time to wait.
    pub(crate) fn request(&self, from: IpAddr) -> Result<(), Duration> {
        let from = network(from);
        self.with(|tables, now| {
            tables.failures.next(&from, now)?;
            tables.requests.take(from, now)
        })
    }

    /// Counts a push to a phone that does not exist.
    pub(crate) fn failure(&self, from: IpAddr) {
        // `request` stops the address when there are too many.
        let _ = self.with(|tables, now| tables.failures.take(network(from), now));
    }

    /// Counts a push. An error is the time to wait.
    pub(crate) fn wake(
        &self,
        kind: WakeKind,
        contact: RevocationId,
        phone: PhoneId,
    ) -> Result<(), Duration> {
        self.with(|tables, now| {
            let (contacts, phones) = match kind {
                WakeKind::Message => (&mut tables.contact_messages, &mut tables.phone_messages),
                WakeKind::Call => (&mut tables.contact_calls, &mut tables.phone_calls),
            };
            contacts.take(contact, now)?;
            phones.take(phone, now)
        })
    }
}

/// One subscriber usually has a whole /64 of IPv6, so it counts as one address.
fn network(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V6(address) => Ipv6Addr::from_bits(address.to_bits() >> 64 << 64).into(),
        address @ IpAddr::V4(_) => address,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: Rate = Rate::new(3, 1000);

    fn after(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn a_burst_passes_and_then_one_at_a_time() {
        let start = Instant::now();
        let mut table = Table::new(RATE, 10);
        for _ in 0..3 {
            table.take("key", start).unwrap();
        }
        assert_eq!(table.take("key", start), Err(Duration::from_secs(1)));
        table.take("other", start).unwrap();
        // A refused event does not count.
        assert!(table.take("key", after(start, 999)).is_err());
        table.take("key", after(start, 1000)).unwrap();
        assert!(table.take("key", after(start, 1000)).is_err());
        // After a long time there are three again, not more.
        for _ in 0..3 {
            table.take("key", after(start, 60_000)).unwrap();
        }
        assert!(table.take("key", after(start, 60_000)).is_err());
    }

    #[test]
    fn a_full_table_forgets_only_what_is_over() {
        let start = Instant::now();
        let mut table = Table::new(RATE, 2);
        table.take(1, start).unwrap();
        table.take(2, start).unwrap();
        table.take(2, start).unwrap();
        assert!(table.take(3, start).is_err());
        // One that is known already is not affected.
        table.take(1, start).unwrap();
        // Both are over after two seconds.
        table.take(3, after(start, 2000)).unwrap();
        assert_eq!(table.clear_at.len(), 1);
    }

    #[test]
    fn addresses_of_one_subscriber_count_as_one() {
        let parse = |text: &str| network(text.parse().unwrap());
        assert_eq!(parse("2001:db8:1:2::1"), parse("2001:db8:1:2:ffff::9"));
        assert_ne!(parse("2001:db8:1:2::1"), parse("2001:db8:1:3::1"));
        assert_eq!(parse("::ffff:192.0.2.1"), parse("192.0.2.1"));
        assert_ne!(parse("192.0.2.1"), parse("192.0.2.2"));
    }
}
