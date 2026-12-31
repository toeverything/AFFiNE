//! Thin re-export of `affine_client::onboarding::compat_bs_zip_v1`.

use affine_client::ClientError;
use anyhow::{Result, anyhow};
use blocksuite_playground_doc::{read::BlockNode, session::PageDocSession};

use super::PortableDocBundle;

fn map_err(err: ClientError) -> anyhow::Error {
    match err {
        ClientError::Store(msg) => anyhow!("{msg}"),
        other => anyhow!("{other}"),
    }
}

#[cfg(test)]
pub(super) fn decode(bytes: &[u8], now_ms: i64) -> Result<PortableDocBundle> {
    affine_client::onboarding::compat_bs_zip_v1::decode(bytes, now_ms).map_err(map_err)
}

#[allow(dead_code)]
pub(super) fn decode_entries(
    entries: Vec<(String, Vec<u8>)>,
    now_ms: i64,
) -> Result<PortableDocBundle> {
    affine_client::onboarding::compat_bs_zip_v1::decode_entries(entries, now_ms).map_err(map_err)
}

pub(super) fn encode(
    page: &PageDocSession,
    root: &BlockNode,
    title: &str,
    created_at_ms: i64,
    tags: &[String],
    read_blob: impl FnMut(&str) -> Option<Vec<u8>>,
) -> Result<Vec<u8>> {
    affine_client::onboarding::compat_bs_zip_v1::encode(
        page,
        root,
        title,
        created_at_ms,
        tags,
        read_blob,
    )
    .map_err(map_err)
}
