//! The index file beside a workspace database.
//!
//! The file is a cache of the database. A file that does not load is deleted, and the index
//! starts empty.

use std::{
    fs::{self, OpenOptions},
    io::{self, Write as _},
    path::{Path, PathBuf},
};

use affine_block_search::{BlockIndex, BlockIndexOptions};

/// The extension of the index file. The file is a `MEMIDX01` container.
const EXTENSION: &str = "memidx";

/// The index file of the workspace database `db`: the same directory and the same name.
pub fn sidecar_path(db: &Path) -> PathBuf {
    db.with_extension(EXTENSION)
}

fn temporary_path(sidecar: &Path) -> PathBuf {
    let mut name = sidecar.as_os_str().to_owned();
    name.push(".tmp");
    PathBuf::from(name)
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Delete the index file `sidecar` and the temporary file of a write that did not finish.
pub fn remove_sidecar(sidecar: &Path) -> io::Result<()> {
    let temporary = remove(&temporary_path(sidecar));
    remove(sidecar).and(temporary)
}

/// Read the index of `sidecar`. A file that is absent gives `None`. A file that does not load
/// is deleted and also gives `None`.
pub(super) fn load(sidecar: &Path, options: BlockIndexOptions) -> Option<BlockIndex> {
    let _ = remove(&temporary_path(sidecar));
    let bytes = fs::read(sidecar).ok()?;
    let index = BlockIndex::from_checkpoint(options, &bytes).ok();
    if index.is_none() {
        let _ = remove(sidecar);
    }
    index
}

/// Replace `sidecar` with `bytes`: write a new file in the same directory, sync it, and move
/// it over the old one. A failure leaves the old file and no temporary file.
pub(super) fn store(sidecar: &Path, bytes: &[u8]) -> io::Result<()> {
    let temporary = temporary_path(sidecar);
    remove(&temporary)?;
    let written = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            // The index holds the text of the workspace.
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, sidecar)
    })();
    if written.is_err() {
        let _ = remove(&temporary);
    }
    written
}
