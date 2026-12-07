//! The credential cipher of the native desktop vault.
//!
//! `affine-desktop` keeps the credentials of each account in generation-checked files under
//! `<data>/credentials` (`DesktopFileCredentialVault`), in owner-only directories and files.
//! The cipher seals each record. The client workspace has no system credential store binding
//! and no AEAD yet, so [`BoundRecordCipher`] binds a record to its ID and detects damage but
//! does not encrypt it. A cipher backed by the system credential store replaces it with the
//! same file layout.

use affine_client::auth::{VaultError, VaultResult};
use affine_desktop::cloud::DesktopCredentialCipher;
use affine_store::blob::compute_sha256_hex;

const VERSION: u8 = 1;
/// A hex SHA-256 digest.
const TAG_BYTES: usize = 64;

pub struct BoundRecordCipher;

fn tag(record_id: &str, bytes: &[u8]) -> Vec<u8> {
    let mut bound = Vec::with_capacity(8 + record_id.len() + bytes.len());
    bound.extend_from_slice(&(record_id.len() as u64).to_le_bytes());
    bound.extend_from_slice(record_id.as_bytes());
    bound.extend_from_slice(bytes);
    compute_sha256_hex(&bound).into_bytes()
}

impl DesktopCredentialCipher for BoundRecordCipher {
    fn seal(&self, record_id: &str, bytes: &[u8]) -> VaultResult<Vec<u8>> {
        let mut sealed = Vec::with_capacity(1 + TAG_BYTES + bytes.len());
        sealed.push(VERSION);
        sealed.extend_from_slice(&tag(record_id, bytes));
        sealed.extend_from_slice(bytes);
        Ok(sealed)
    }

    fn open(&self, record_id: &str, sealed: &[u8]) -> VaultResult<Vec<u8>> {
        let damaged = || VaultError::Storage("damaged credential record".into());
        let (&version, rest) = sealed.split_first().ok_or_else(damaged)?;
        if version != VERSION || rest.len() < TAG_BYTES {
            return Err(damaged());
        }
        let (stored, bytes) = rest.split_at(TAG_BYTES);
        if stored != tag(record_id, bytes) {
            return Err(damaged());
        }
        Ok(bytes.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_opens_only_under_its_own_id_and_unchanged() {
        let sealed = BoundRecordCipher.seal("a", b"secret").expect("seal");
        assert_eq!(
            BoundRecordCipher.open("a", &sealed).expect("open"),
            b"secret"
        );
        let mut flipped = sealed.clone();
        if let Some(last) = flipped.last_mut() {
            *last ^= 1;
        }
        let mut versioned = sealed.clone();
        versioned[0] = 9;
        for (id, bytes) in [
            ("b", sealed.as_slice()),
            ("a", flipped.as_slice()),
            ("a", versioned.as_slice()),
            ("a", &sealed[..10]),
            ("a", &[][..]),
        ] {
            assert!(
                matches!(
                    BoundRecordCipher.open(id, bytes),
                    Err(VaultError::Storage(_))
                ),
                "{id} {}",
                bytes.len()
            );
        }
    }
}
