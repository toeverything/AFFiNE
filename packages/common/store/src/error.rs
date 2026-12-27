use thiserror::Error;

/// Unified error type for storage, workspace metadata, and sync protocol operations.
#[derive(Debug, Error)]
pub enum StoreError {
    #[error("invalid binary CRDT update: {0}")]
    InvalidBinary(String),

    #[error("invalid protocol payload: {0}")]
    InvalidProtocol(String),

    #[error("invalid path argument: {0}")]
    InvalidPath(String),

    #[error("document not found: {0}")]
    DocNotFound(String),

    #[error("workspace root meta.pages is not initialized")]
    RootMetaNotInitialized,

    #[error("concurrent modification prevented write")]
    ConcurrentModification,

    #[error("operation cancelled")]
    Cancelled,

    #[error("permission revoked ({code}): {message}")]
    PermissionRevoked { code: String, message: String },

    #[error("y-octo error: {0}")]
    YOcto(String),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    #[cfg(not(target_family = "wasm"))]
    #[error("sqlx error: {0}")]
    Sqlx(#[from] sqlx::Error),

    #[cfg(not(target_family = "wasm"))]
    #[error("migration error: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
}

impl StoreError {
    /// Returns `true` when this error reflects a SQLite read-only / `-shm` open failure
    /// (`SQLITE_CANTOPEN` = 14, `SQLITE_READONLY` = 8, `SQLITE_IOERR` = 10, extended codes,
    /// or OS `PermissionDenied` / `ReadOnlyFilesystem`).
    #[cfg(not(target_family = "wasm"))]
    pub fn is_readonly_shm_open_error(&self) -> bool {
        let Self::Sqlx(sqlx_err) = self else {
            return false;
        };
        match sqlx_err {
            sqlx::Error::Database(db_err) => {
                if let Some(code) = db_err.code() {
                    if let Ok(num) = code.parse::<u32>() {
                        let primary = num & 0xFF;
                        if matches!(primary, 8 | 10 | 14) {
                            return true;
                        }
                    }
                }
                false
            }
            sqlx::Error::Io(io_err) => matches!(
                io_err.kind(),
                std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem
            ),
            _ => false,
        }
    }
}

pub type StoreResult<T> = Result<T, StoreError>;
