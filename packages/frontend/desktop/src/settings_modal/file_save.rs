//! Publish a complete file at the destination.

struct PendingFile(Option<std::path::PathBuf>);

impl Drop for PendingFile {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

pub(super) fn replace_file(
    path: &std::path::Path,
    write: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>,
) -> std::io::Result<()> {
    use std::{
        fs::OpenOptions,
        io::ErrorKind,
        sync::atomic::{AtomicU64, Ordering},
    };

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let (temp, mut file) = loop {
        let serial = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let temp = path.with_file_name(format!(".affine-save-{pid}-{serial}.tmp"));
        match options.open(&temp) {
            Ok(file) => break (temp, file),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    };
    let mut cleanup = PendingFile(Some(temp.clone()));
    write(&mut file)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(temp, path)?;
    cleanup.0 = None;
    Ok(())
}
