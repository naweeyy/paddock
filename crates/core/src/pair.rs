//! PIN pairing.
//!
//! The PIN is short, so it must never be exposed to an offline guess. Both sides run
//! SPAKE2 with the PIN as password inside the (not yet trusted) TLS channel, which
//! gives them a shared key only if they used the same PIN. Each side then proves it
//! holds the key with a MAC that also covers the agent certificate fingerprint *as
//! that side sees it*. A man in the middle presents its own certificate, so the
//! fingerprints differ and the MACs fail; it gets a single online guess per attempt
//! and the agent changes the PIN after a few failures.

use spake2::{Ed25519Group, Identity, Password, Spake2};

const ID_CLIENT: &[u8] = b"paddock-client";
const ID_AGENT: &[u8] = b"paddock-agent";
const KDF_CONTEXT: &str = "paddock 2026 pairing v1 key confirmation";

pub type PairState = Spake2<Ed25519Group>;

/// Client side, step 1: returns the state and the message to send.
pub fn client_start(pin: &str) -> (PairState, Vec<u8>) {
    Spake2::<Ed25519Group>::start_a(
        &Password::new(pin.as_bytes()),
        &Identity::new(ID_CLIENT),
        &Identity::new(ID_AGENT),
    )
}

/// Agent side, step 1.
pub fn agent_start(pin: &str) -> (PairState, Vec<u8>) {
    Spake2::<Ed25519Group>::start_b(
        &Password::new(pin.as_bytes()),
        &Identity::new(ID_CLIENT),
        &Identity::new(ID_AGENT),
    )
}

/// Both sides: derive the confirmation key from the peer's message.
pub fn finish(state: PairState, peer_msg: &[u8]) -> anyhow::Result<[u8; 32]> {
    let shared = state
        .finish(peer_msg)
        .map_err(|e| anyhow::anyhow!("pairing failed: {e:?}"))?;
    Ok(blake3::derive_key(KDF_CONTEXT, &shared))
}

/// MAC sent by the client: proves it knows the PIN and binds the certificate it saw.
pub fn client_mac(key: &[u8; 32], fingerprint: &str, client_name: &str) -> [u8; 32] {
    let mut h = blake3::Hasher::new_keyed(key);
    h.update(b"client\0");
    h.update(fingerprint.as_bytes());
    h.update(b"\0");
    h.update(client_name.as_bytes());
    *h.finalize().as_bytes()
}

/// MAC sent by the agent: proves it knows the PIN and binds its own certificate and
/// the token it hands out.
pub fn agent_mac(key: &[u8; 32], fingerprint: &str, token: &str) -> [u8; 32] {
    let mut h = blake3::Hasher::new_keyed(key);
    h.update(b"agent\0");
    h.update(fingerprint.as_bytes());
    h.update(b"\0");
    h.update(token.as_bytes());
    *h.finalize().as_bytes()
}

/// Constant-time comparison.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// A random 6-digit PIN.
pub fn random_pin() -> String {
    format!("{:06}", rand::random_range(0..1_000_000u32))
}

pub fn random_token() -> String {
    hex::encode(rand::random::<[u8; 32]>())
}

/// What the agent stores instead of the token itself.
pub fn hash_token(token: &str) -> String {
    blake3::hash(token.as_bytes()).to_hex().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(client_pin: &str, agent_pin: &str, client_fp: &str, agent_fp: &str) -> bool {
        let (cs, cmsg) = client_start(client_pin);
        let (as_, amsg) = agent_start(agent_pin);
        let ck = finish(cs, &amsg).unwrap();
        let ak = finish(as_, &cmsg).unwrap();
        let mac = client_mac(&ck, client_fp, "mac");
        ct_eq(&mac, &client_mac(&ak, agent_fp, "mac"))
    }

    #[test]
    fn same_pin_same_cert_succeeds() {
        assert!(run("123456", "123456", "fp", "fp"));
    }

    #[test]
    fn wrong_pin_fails() {
        assert!(!run("123456", "123457", "fp", "fp"));
    }

    #[test]
    fn man_in_the_middle_cert_fails() {
        assert!(!run("123456", "123456", "attacker-fp", "fp"));
    }

    #[test]
    fn pins_are_six_digits() {
        for _ in 0..100 {
            let p = random_pin();
            assert_eq!(p.len(), 6);
            assert!(p.chars().all(|c| c.is_ascii_digit()));
        }
    }
}
