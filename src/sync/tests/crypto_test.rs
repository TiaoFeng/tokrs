use super::*;

const PASS: &str = "correct horse battery staple";

fn sealed(plain: &[u8], aad: &[u8]) -> Vec<u8> {
    let salt = random_salt().unwrap();
    let mut cache = KeyCache::new();
    seal(plain, PASS, &salt, aad, &mut cache).unwrap()
}

#[test]
fn roundtrip() {
    let blob = sealed(b"hello sync", b"aad");
    let mut cache = KeyCache::new();
    assert_eq!(
        open(&blob, PASS, b"aad", &mut cache).unwrap(),
        b"hello sync"
    );
}

#[test]
fn wrong_passphrase_is_rejected() {
    let blob = sealed(b"secret", b"aad");
    let mut cache = KeyCache::new();
    assert!(open(&blob, "wrong", b"aad", &mut cache).is_err());
}

#[test]
fn aad_mismatch_is_rejected() {
    let blob = sealed(b"secret", b"aad");
    let mut cache = KeyCache::new();
    assert!(open(&blob, PASS, b"other-aad", &mut cache).is_err());
}

#[test]
fn tampering_is_rejected() {
    let blob = sealed(b"secret", b"aad");
    let mut tampered = blob.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 0x01;
    let mut cache = KeyCache::new();
    assert!(open(&tampered, PASS, b"aad", &mut cache).is_err());
}

#[test]
fn oversized_kdf_parameters_are_rejected() {
    let blob = sealed(b"x", b"aad");
    let mut crafted = blob.clone();
    let offset = MAGIC.len() + 1;
    crafted[offset..offset + 4].copy_from_slice(&(MAX_M_COST + 1).to_le_bytes());
    let mut cache = KeyCache::new();
    assert!(open(&crafted, PASS, b"aad", &mut cache).is_err());
}

#[test]
fn foreign_magic_is_rejected() {
    let mut cache = KeyCache::new();
    assert!(open(b"not an envelope at all", PASS, b"aad", &mut cache).is_err());
}
