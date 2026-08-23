use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::error::{Error, Result};

pub(crate) fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// A new id: a timestamp for ordering, plus randomness so it is actually new.
///
/// The clock alone is not enough. This id names a session's container, its
/// network *and* its volume, so two leases starting within the same tick do not
/// merely share a label -- the second one fails with a 409 from Docker,
/// `network with name berth-net-s_... already exists`. That happened in CI when
/// two e2e leases started together, and it would happen to two real leases on a
/// busy node just as easily.
pub(crate) fn new_id(prefix: &str) -> String {
    let ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{prefix}_{ns:x}{}", id_suffix())
}

/// Six random bytes, or a per-process counter if the RNG is unavailable.
///
/// The fallback is a counter rather than nothing: losing the RNG should degrade
/// uniqueness within a process, not reintroduce the collision this exists to
/// prevent.
fn id_suffix() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    match random_bytes::<6>() {
        Ok(b) => hex_lower(&b),
        Err(_) => format!("{:012x}", COUNTER.fetch_add(1, Ordering::Relaxed)),
    }
}

pub(crate) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub(crate) fn sha256_hex(s: &str) -> String {
    hex_lower(&Sha256::digest(s.as_bytes()))
}

pub(crate) fn normalize_code(code: &str) -> String {
    code.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

pub(crate) fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).map_err(|err| Error::Internal(format!("rng: {err}")))?;
    Ok(buf)
}

pub(crate) fn random_pairing_code() -> Result<String> {
    let bytes = random_bytes::<8>()?;
    const ALPH: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut s = String::with_capacity(9);
    for (i, b) in bytes.iter().enumerate() {
        if i == 4 {
            s.push('-');
        }
        s.push(ALPH[usize::from(*b) % ALPH.len()] as char);
    }
    Ok(s)
}

pub(crate) fn random_bearer() -> Result<String> {
    let bytes = random_bytes::<32>()?;
    Ok(format!("brt_{}", hex_lower(&bytes)))
}

pub(crate) fn u64_from_i64(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_strips_dashes_and_case() {
        assert_eq!(normalize_code("ab-cd-ef12"), "ABCDEF12");
        assert_eq!(normalize_code("ABCD-EFGH"), "ABCDEFGH");
    }

    #[test]
    fn ids_made_in_the_same_instant_are_still_distinct() {
        // The bug this replaced: a bare nanosecond clock. Ids name Docker
        // networks and volumes, so a duplicate is not cosmetic -- the second
        // lease fails to start.
        let ids: std::collections::HashSet<String> = (0..2000).map(|_| new_id("s")).collect();
        assert_eq!(ids.len(), 2000, "new_id produced a duplicate");
    }

    #[test]
    fn ids_are_distinct_across_threads() {
        // Two leases starting together is the case that actually broke.
        let handles: Vec<_> = (0..8)
            .map(|_| std::thread::spawn(|| (0..500).map(|_| new_id("s")).collect::<Vec<_>>()))
            .collect();
        let all: Vec<String> = handles
            .into_iter()
            .flat_map(|h| h.join().unwrap())
            .collect();
        let unique: std::collections::HashSet<&String> = all.iter().collect();
        assert_eq!(unique.len(), all.len(), "new_id collided across threads");
    }

    #[test]
    fn an_id_keeps_its_prefix_and_stays_name_safe() {
        let id = new_id("ws");
        assert!(id.starts_with("ws_"), "{id}");
        // These become Docker object names; anything outside this set would
        // have to be sanitised somewhere else.
        assert!(
            id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
            "{id}"
        );
    }

    #[test]
    fn pairing_code_shape() {
        let code = random_pairing_code().unwrap();
        assert_eq!(code.len(), 9);
        assert_eq!(code.as_bytes()[4], b'-');
        assert_eq!(normalize_code(&code).len(), 8);
    }
}
