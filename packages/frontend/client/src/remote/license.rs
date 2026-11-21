//! Self-hosted workspace license mutation ports.

use std::{future::Future, pin::Pin};

use affine_store::AccountScope;
use thiserror::Error;

use super::{RemoteError, WorkspaceLicense};

/// Client-side upper bound on an uploaded license file (1 MiB).
pub const MAX_LICENSE_FILE_BYTES: usize = 1024 * 1024;

/// Default filename used when a license upload has no usable filename.
pub const DEFAULT_LICENSE_FILENAME: &str = "license.lic";

const MAX_LICENSE_FILENAME_BYTES: usize = 128;

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum LicenseMutationError {
    #[error("workspace ID is empty")]
    EmptyWorkspaceId,
    #[error("license key is empty")]
    EmptyLicenseKey,
    #[error("license file is empty")]
    EmptyLicenseFile,
    #[error("license file exceeds the {MAX_LICENSE_FILE_BYTES}-byte limit")]
    LicenseFileTooLarge,
    #[error("the workspace already has a license")]
    AlreadyExists,
    #[error("the license has expired")]
    Expired,
    #[error("the license is invalid")]
    InvalidLicense,
    #[error("no license is installed for this workspace")]
    NotFound,
    #[error(transparent)]
    Remote(#[from] RemoteError),
}

pub type LicenseMutationResult<T> = Result<T, LicenseMutationError>;
pub type LicenseMutationFuture<'a, T> =
    Pin<Box<dyn Future<Output = LicenseMutationResult<T>> + 'a>>;

pub fn validate_workspace_id(workspace_id: &str) -> LicenseMutationResult<&str> {
    let trimmed = workspace_id.trim();
    if trimmed.is_empty() {
        return Err(LicenseMutationError::EmptyWorkspaceId);
    }
    Ok(trimmed)
}

pub fn validate_license_key(license_key: &str) -> LicenseMutationResult<&str> {
    let trimmed = license_key.trim();
    if trimmed.is_empty() {
        return Err(LicenseMutationError::EmptyLicenseKey);
    }
    Ok(trimmed)
}

pub fn validate_license_file(license_bytes: &[u8]) -> LicenseMutationResult<()> {
    if license_bytes.is_empty() {
        return Err(LicenseMutationError::EmptyLicenseFile);
    }
    if license_bytes.len() > MAX_LICENSE_FILE_BYTES {
        return Err(LicenseMutationError::LicenseFileTooLarge);
    }
    Ok(())
}

/// Normalize a license upload filename to an ASCII header-safe basename.
pub fn sanitize_license_filename(filename: &str) -> String {
    let basename = filename.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = basename
        .bytes()
        .filter(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        .map(char::from)
        .take(MAX_LICENSE_FILENAME_BYTES)
        .collect();
    let trimmed = cleaned.trim_start_matches('.');
    if trimmed.is_empty() {
        DEFAULT_LICENSE_FILENAME.to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub trait LicensePort {
    fn activate_workspace_license<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        license_key: &'a str,
    ) -> LicenseMutationFuture<'a, WorkspaceLicense>;

    fn install_workspace_license<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        filename: &'a str,
        license_bytes: &'a [u8],
    ) -> LicenseMutationFuture<'a, WorkspaceLicense>;

    fn deactivate_workspace_license<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> LicenseMutationFuture<'a, ()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_workspace_id_rejects_blank_and_trims_valid_ids() {
        for blank in ["", " ", "\t\r\n"] {
            assert_eq!(
                validate_workspace_id(blank),
                Err(LicenseMutationError::EmptyWorkspaceId)
            );
        }
        assert_eq!(validate_workspace_id(" ws-1 "), Ok("ws-1"));
    }

    #[test]
    fn validate_license_key_rejects_blank_without_leaking_input() {
        for blank in ["", "   ", "\n\t "] {
            assert_eq!(
                validate_license_key(blank),
                Err(LicenseMutationError::EmptyLicenseKey)
            );
        }
        assert_eq!(validate_license_key("  key-123\n"), Ok("key-123"));
    }

    #[test]
    fn validate_license_file_enforces_non_empty_and_1mib_limit() {
        assert_eq!(
            validate_license_file(&[]),
            Err(LicenseMutationError::EmptyLicenseFile)
        );
        assert_eq!(validate_license_file(&[1]), Ok(()));
        assert_eq!(
            validate_license_file(&vec![0_u8; MAX_LICENSE_FILE_BYTES]),
            Ok(())
        );
        assert_eq!(
            validate_license_file(&vec![0_u8; MAX_LICENSE_FILE_BYTES + 1]),
            Err(LicenseMutationError::LicenseFileTooLarge)
        );
    }

    #[test]
    fn sanitize_license_filename_strips_paths_and_header_injection_chars() {
        let cases = [
            ("", DEFAULT_LICENSE_FILENAME),
            ("   ", DEFAULT_LICENSE_FILENAME),
            (".", DEFAULT_LICENSE_FILENAME),
            ("..", DEFAULT_LICENSE_FILENAME),
            ("...", DEFAULT_LICENSE_FILENAME),
            ("\r\n\"\"", DEFAULT_LICENSE_FILENAME),
            ("team-2026.lic", "team-2026.lic"),
            ("/etc/secrets/team_1.lic", "team_1.lic"),
            ("C:\\Users\\alice\\team.lic", "team.lic"),
            ("evil\"\r\nX-Test: 1.lic", "evilX-Test1.lic"),
            ("..hidden.lic", "hidden.lic"),
            ("license (1).lic", "license1.lic"),
        ];
        for (raw, expected) in cases {
            let actual = sanitize_license_filename(raw);
            assert_eq!(actual, expected, "{raw:?}");
            assert!(
                actual
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            );
        }
        let long = format!("{}.lic", "a".repeat(200));
        assert_eq!(
            sanitize_license_filename(&long).len(),
            MAX_LICENSE_FILENAME_BYTES
        );
    }
}
