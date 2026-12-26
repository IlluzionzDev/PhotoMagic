//! Which mask or spot on one photo is the same as one on another. Both can be
//! copied to many photos and changed afterwards, and then copied again.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::{Mask, Settings, Spot};

/// A number that nothing else has, on this computer or another.
pub fn new_id() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_or(0, |d| d.as_nanos() as u64);
    let next = |last: u64| Some(now.max(last + 1));
    let last = LAST.try_update(Ordering::Relaxed, Ordering::Relaxed, next).unwrap_or(0);
    now.max(last + 1)
}

/// Stays the same from one version of the app to the next.
fn number_of(what: &impl Serialize) -> u64 {
    let text = serde_json::to_string(what).unwrap_or_default();
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    hash.max(1)
}

pub(crate) fn is_none(id: &u64) -> bool {
    *id == 0
}

/// Something that is the same one after it was changed.
pub(crate) trait Identity {
    /// The number it was given, or else one that its shape stands for.
    fn identity(&self) -> u64;
    fn has_moved(&self, before: &Self) -> bool;
    fn id_mut(&mut self) -> &mut u64;
}

impl Identity for Mask {
    fn identity(&self) -> u64 {
        if self.id == 0 { number_of(&self.parts) } else { self.id }
    }

    fn has_moved(&self, before: &Self) -> bool {
        self.parts != before.parts
    }

    fn id_mut(&mut self) -> &mut u64 {
        &mut self.id
    }
}

impl Identity for Spot {
    fn identity(&self) -> u64 {
        if self.id == 0 { number_of(&(self.kind, &self.path)) } else { self.id }
    }

    fn has_moved(&self, before: &Self) -> bool {
        self.kind != before.kind || self.path != before.path
    }

    fn id_mut(&mut self) -> &mut u64 {
        &mut self.id
    }
}

fn keep<T: Identity>(before: &[T], now: &mut [T]) {
    if before.len() != now.len() {
        return;
    }
    for (before, now) in before.iter().zip(now) {
        if *now.id_mut() == 0 && now.has_moved(before) {
            *now.id_mut() = before.identity();
        }
    }
}

impl Settings {
    /// Masks and spots without a number of their own are known by their shape.
    /// Before that shape changes for good, they get the number it stood for, so
    /// that copies of them on other photos are still known to be the same.
    pub fn keep_identities(&mut self, before: &Self) {
        keep(&before.masks, &mut self.masks);
        keep(&before.spots, &mut self.spots);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_never_given_twice() {
        let mut ids: Vec<u64> = (0..1000).map(|_| new_id()).collect();
        assert!(ids.is_sorted() && ids[0] > 1 << 40);
        ids.dedup();
        assert_eq!(ids.len(), 1000);
    }
}
