//! Pairing and authentication crypto for the control channel.
//!
//! Byte-level conventions (a Kotlin port must follow them exactly; the same
//! text is in the `"conventions"` field of `docs/test-vectors/pairing-v1.json`):
//!
//! - `‖` is plain concatenation of raw bytes, no length prefixes or separators.
//! - Labels (`"phonecam-v1 commit"`, `"phonecam-v1 pair"`, `"phonecam-v1 auth-pc"`,
//!   `"phonecam-v1 auth-phone"`) are their ASCII bytes, without a terminator.
//! - Nonces, public keys, MACs, keys and commits travel as lowercase hex; every
//!   formula below consumes the decoded raw bytes, never the hex text.
//! - `commit = SHA-256("phonecam-v1 commit" ‖ pc_pub)`.
//! - `K = HKDF-SHA256(ikm = shared, salt = nonce, info = "phonecam-v1 pair" ‖ pc_pub ‖ phone_pub)`,
//!   64 bytes; `secret = K[0..32]`, `confirm_key = K[32..64]`. The salt is the
//!   32 raw bytes of `hello.nonce`.
//! - `code = u32_be(HMAC-SHA256(confirm_key, "code")[0..4]) mod 1_000_000`, rendered
//!   as 6 decimal digits, zero-padded. `u32_be` reads those 4 bytes big-endian.
//! - `pc_confirm = HMAC-SHA256(confirm_key, "pc-confirm")`,
//!   `phone_confirm = HMAC-SHA256(confirm_key, "phone-confirm")` (ASCII messages).
//! - `mac_pc = HMAC-SHA256(secret, "phonecam-v1 auth-pc" ‖ nonce ‖ pc_nonce)`,
//!   `mac_phone = HMAC-SHA256(secret, "phonecam-v1 auth-phone" ‖ pc_nonce ‖ nonce)`.

use hkdf::Hkdf;
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

pub type Key32 = [u8; 32];

type HmacSha256 = Hmac<Sha256>;

const COMMIT_LABEL: &[u8] = b"phonecam-v1 commit";
const PAIR_LABEL: &[u8] = b"phonecam-v1 pair";
const AUTH_PC_LABEL: &[u8] = b"phonecam-v1 auth-pc";
const AUTH_PHONE_LABEL: &[u8] = b"phonecam-v1 auth-phone";

/// HMAC-SHA256 over the concatenation of `parts`.
fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC takes any key length");
    for part in parts {
        mac.update(part);
    }
    mac.finalize().into_bytes().into()
}

/// The MAC the PC sends in `auth`: `HMAC(secret, "phonecam-v1 auth-pc" ‖ nonce ‖ pc_nonce)`.
pub fn auth_mac_pc(secret: &Key32, nonce: &[u8; 32], pc_nonce: &[u8; 32]) -> [u8; 32] {
    hmac(secret, &[AUTH_PC_LABEL, nonce, pc_nonce])
}

/// The MAC the phone sends in `auth_ok`: `HMAC(secret, "phonecam-v1 auth-phone" ‖ pc_nonce ‖ nonce)`.
pub fn auth_mac_phone(secret: &Key32, nonce: &[u8; 32], pc_nonce: &[u8; 32]) -> [u8; 32] {
    hmac(secret, &[AUTH_PHONE_LABEL, pc_nonce, nonce])
}

/// Constant-time comparison of a 32-byte value against its hex form from the
/// wire. Malformed hex or a wrong length is simply `false`.
pub fn verify(expected: &[u8; 32], got_hex: &str) -> bool {
    let mut got = [0u8; 32];
    if hex::decode_to_slice(got_hex, &mut got).is_err() {
        return false;
    }
    // The length is public (always 32); only the contents need constant time.
    bool::from(got.ct_eq(expected))
}

/// The PC's pairing commitment: `SHA-256("phonecam-v1 commit" ‖ pc_pub)`.
pub fn commit(pc_pub: &[u8; 32]) -> [u8; 32] {
    Sha256::new()
        .chain_update(COMMIT_LABEL)
        .chain_update(pc_pub)
        .finalize()
        .into()
}

pub struct PairKeys {
    pub secret: Key32,
    pub confirm_key: Key32,
}

/// `HKDF-SHA256(ikm = shared, salt = nonce, info = "phonecam-v1 pair" ‖ pc_pub ‖ phone_pub)`,
/// 64 bytes split into `secret ‖ confirm_key`.
pub fn derive_pair_keys(
    shared: &[u8; 32],
    nonce: &[u8; 32],
    pc_pub: &[u8; 32],
    phone_pub: &[u8; 32],
) -> PairKeys {
    let info = [PAIR_LABEL, pc_pub, phone_pub].concat();
    let mut okm = [0u8; 64];
    Hkdf::<Sha256>::new(Some(nonce), shared)
        .expand(&info, &mut okm)
        .expect("64 bytes is a valid HKDF-SHA256 output length");
    let (secret, confirm_key) = okm.split_at(32);
    PairKeys {
        secret: secret.try_into().expect("32 bytes"),
        confirm_key: confirm_key.try_into().expect("32 bytes"),
    }
}

/// The 6-digit confirmation code both screens show:
/// `u32_be(HMAC(confirm_key, "code")[0..4]) mod 1_000_000`, zero-padded.
pub fn pair_code(confirm_key: &Key32) -> String {
    let mac = hmac(confirm_key, &[b"code"]);
    let n = u32::from_be_bytes([mac[0], mac[1], mac[2], mac[3]]);
    format!("{:06}", n % 1_000_000)
}

/// Key-confirmation MAC: `HMAC(confirm_key, label)` with label `"pc-confirm"`
/// or `"phone-confirm"`.
pub fn confirm_mac(confirm_key: &Key32, label: &str) -> [u8; 32] {
    hmac(confirm_key, &[label.as_bytes()])
}

#[cfg(test)]
mod tests {
    use super::*;
    use x25519_dalek::{PublicKey, StaticSecret};

    fn h32(s: &str) -> [u8; 32] {
        hex::decode(s).unwrap().try_into().unwrap()
    }

    fn x25519(private: &[u8; 32], public: &[u8; 32]) -> [u8; 32] {
        StaticSecret::from(*private)
            .diffie_hellman(&PublicKey::from(*public))
            .to_bytes()
    }

    fn public_of(private: &[u8; 32]) -> [u8; 32] {
        PublicKey::from(&StaticSecret::from(*private)).to_bytes()
    }

    fn vectors() -> serde_json::Value {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../docs/test-vectors/pairing-v1.json"
        );
        let text = std::fs::read_to_string(path).expect("read pairing-v1.json");
        serde_json::from_str(&text).expect("parse pairing-v1.json")
    }

    fn field<'a>(v: &'a serde_json::Value, key: &str) -> &'a str {
        v[key]
            .as_str()
            .unwrap_or_else(|| panic!("missing string field {key}"))
    }

    const RFC_ALICE_PRIV: &str = "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a";
    const RFC_ALICE_PUB: &str = "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a";
    const RFC_BOB_PRIV: &str = "5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb";
    const RFC_BOB_PUB: &str = "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f";
    const RFC_SHARED: &str = "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742";

    #[test]
    fn x25519_rfc7748_vector() {
        let (a, b) = (h32(RFC_ALICE_PRIV), h32(RFC_BOB_PRIV));
        assert_eq!(public_of(&a), h32(RFC_ALICE_PUB));
        assert_eq!(public_of(&b), h32(RFC_BOB_PUB));
        assert_eq!(x25519(&a, &h32(RFC_BOB_PUB)), h32(RFC_SHARED));
        assert_eq!(x25519(&b, &h32(RFC_ALICE_PUB)), h32(RFC_SHARED));
    }

    #[test]
    fn vectors_file_matches() {
        let v = vectors();
        assert_eq!(v["version"], 1);
        assert!(v["conventions"].as_array().is_some_and(|c| !c.is_empty()));

        // The file's RFC 7748 block is the same vector the test above pins.
        let rfc = &v["rfc7748"];
        assert_eq!(field(rfc, "alice_priv"), RFC_ALICE_PRIV);
        assert_eq!(field(rfc, "alice_pub"), RFC_ALICE_PUB);
        assert_eq!(field(rfc, "bob_priv"), RFC_BOB_PRIV);
        assert_eq!(field(rfc, "bob_pub"), RFC_BOB_PUB);
        assert_eq!(field(rfc, "shared"), RFC_SHARED);

        let inp = &v["pairing"]["inputs"];
        let exp = &v["pairing"]["expected"];
        let pc_priv = h32(field(inp, "pc_priv"));
        let phone_priv = h32(field(inp, "phone_priv"));
        let nonce = h32(field(inp, "nonce"));
        let pc_nonce = h32(field(inp, "pc_nonce"));
        assert_eq!(pc_priv, [0x01; 32]);
        assert_eq!(phone_priv, [0x02; 32]);
        assert_eq!(nonce, [0x03; 32]);
        assert_eq!(pc_nonce, [0x04; 32]);

        let pc_pub = public_of(&pc_priv);
        let phone_pub = public_of(&phone_priv);
        let shared = x25519(&pc_priv, &phone_pub);
        assert_eq!(shared, x25519(&phone_priv, &pc_pub), "both sides agree");
        let keys = derive_pair_keys(&shared, &nonce, &pc_pub, &phone_pub);

        let hx = |b: &[u8; 32]| hex::encode(b);
        assert_eq!(field(exp, "pc_pub"), hx(&pc_pub));
        assert_eq!(field(exp, "phone_pub"), hx(&phone_pub));
        assert_eq!(field(exp, "shared"), hx(&shared));
        assert_eq!(field(exp, "commit"), hx(&commit(&pc_pub)));
        assert_eq!(field(exp, "secret"), hx(&keys.secret));
        assert_eq!(field(exp, "confirm_key"), hx(&keys.confirm_key));
        assert_eq!(field(exp, "code"), pair_code(&keys.confirm_key));
        assert_eq!(
            field(exp, "pc_confirm"),
            hx(&confirm_mac(&keys.confirm_key, "pc-confirm"))
        );
        assert_eq!(
            field(exp, "phone_confirm"),
            hx(&confirm_mac(&keys.confirm_key, "phone-confirm"))
        );
        assert_eq!(
            field(exp, "mac_pc"),
            hx(&auth_mac_pc(&keys.secret, &nonce, &pc_nonce))
        );
        assert_eq!(
            field(exp, "mac_phone"),
            hx(&auth_mac_phone(&keys.secret, &nonce, &pc_nonce))
        );
    }

    #[test]
    fn pair_code_is_six_digits() {
        for seed in 0u8..=255 {
            let code = pair_code(&[seed; 32]);
            assert_eq!(code.len(), 6, "{code}");
            assert!(code.bytes().all(|b| b.is_ascii_digit()), "{code}");
        }
    }

    #[test]
    fn auth_macs_are_direction_bound() {
        let (s, n, p) = ([7u8; 32], [3u8; 32], [4u8; 32]);
        assert_ne!(auth_mac_pc(&s, &n, &p), auth_mac_phone(&s, &n, &p));
        // Swapping the nonces must not turn one side's MAC into the other's.
        assert_ne!(auth_mac_pc(&s, &n, &p), auth_mac_phone(&s, &p, &n));
    }

    #[test]
    fn verify_accepts_only_the_exact_mac() {
        let mac = auth_mac_pc(&[7; 32], &[3; 32], &[4; 32]);
        let good = hex::encode(mac);
        assert!(verify(&mac, &good));

        let mut flipped = mac;
        flipped[31] ^= 1;
        assert!(!verify(&mac, &hex::encode(flipped)));
        assert!(!verify(&mac, &good[..62]), "short");
        assert!(!verify(&mac, &format!("{good}00")), "long");
        assert!(!verify(&mac, &format!("{}zz", &good[..62])), "not hex");
        assert!(!verify(&mac, &good[..63]), "odd length");
        assert!(!verify(&mac, ""), "empty");
    }
}
