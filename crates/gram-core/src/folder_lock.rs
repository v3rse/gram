//! One lock for the folders gram swaps files in, such as the config folder.

use std::{fs, io, path::Path};

/// Exclusive advisory lock on `path`'s parent directory, shared across gram processes
/// so atomic swaps in config or secrets folders do not race. Released when dropped.
pub struct ParentLock {
    _folder: fs::File,
}

/// Creates `path`'s parent directory if needed and locks it cleanly with `flock`.
pub fn lock_parent(path: &Path) -> io::Result<ParentLock> {
    let dir = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let folder = fs::File::open(dir)?;
    folder.lock()?;
    Ok(ParentLock { _folder: folder })
}
