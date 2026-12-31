use affine_client::ClientError;
use anyhow::{Result, anyhow};

#[allow(unused_imports)]
pub(super) use affine_client::onboarding::mini_zip::{MAX_ENTRIES, MAX_TOTAL};

fn map_err(err: ClientError) -> anyhow::Error {
    match err {
        ClientError::Store(msg) => anyhow!("{msg}"),
        other => anyhow!("{other}"),
    }
}

pub(super) fn read(bytes: &[u8]) -> Result<Vec<(&str, Vec<u8>)>> {
    affine_client::onboarding::mini_zip::read(bytes).map_err(map_err)
}

pub(super) fn read_within(
    bytes: &[u8],
    max_entries: usize,
    max_total: usize,
) -> Result<Vec<(&str, Vec<u8>)>> {
    affine_client::onboarding::mini_zip::read_within(bytes, max_entries, max_total).map_err(map_err)
}

pub(crate) fn write(entries: Vec<(String, Vec<u8>)>) -> Result<Vec<u8>> {
    affine_client::onboarding::mini_zip::write(entries).map_err(map_err)
}

#[cfg(test)]
mod tests {
    use affine_client::onboarding::mini_zip::{MAX_ENTRY, crc32_ieee, write_with_limit};
    use anyhow::Context as _;

    use super::*;

    #[test]
    fn crc32_ieee_matches_crc32fast() {
        let mut seed = 0x9E37_79B9u32;
        let noise: Vec<u8> = (0..4099)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            })
            .collect();
        assert_eq!(crc32_ieee(b"123456789"), 0xCBF4_3926);
        for len in [0, 1, 2, 3, 15, 16, 17, 255, 256, 1024, 4099] {
            assert_eq!(
                crc32_ieee(&noise[..len]),
                crc32fast::hash(&noise[..len]),
                "len={len}"
            );
        }
    }

    #[test]
    fn production_zip_entry_limit_is_64_mib() {
        assert_eq!(MAX_ENTRY, 64 * 1024 * 1024);
    }

    #[test]
    fn preflight_rejects_malformed_archives_before_decompression() -> Result<()> {
        let first_payload = vec![b'A'; 16 * 1024];
        let second_payload = b"second-entry-payload".to_vec();
        let base_zip = write(vec![
            ("first.bin".into(), first_payload.clone()),
            ("second.bin".into(), second_payload.clone()),
        ])?;
        let err =
            read_within(&base_zip, 16, first_payload.len() + 4).expect_err("over-budget entry 1");
        assert_eq!(err.to_string(), "The ZIP expands beyond its limits.");
        let zip = write_with_limit(&[("a.bin".to_owned(), vec![0u8; 1024])], 64 * 1024)
            .map_err(|e| anyhow!("{e}"))?;
        assert_eq!(read(&zip)?.first().context("entry")?.1.len(), 1024);
        Ok(())
    }
}
