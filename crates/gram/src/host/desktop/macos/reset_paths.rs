use std::{
    fs::{self, File, TryLockError},
    io,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
};

use gram_macos::BUNDLE_ID;

pub(super) struct ResetPaths {
    home: PathBuf,
    pub(super) data: PathBuf,
    config: PathBuf,
    logs: PathBuf,
    cache: PathBuf,
}

impl ResetPaths {
    pub(super) fn new(home: &Path) -> io::Result<Self> {
        let home = fs::canonicalize(home)?;
        Ok(Self {
            config: home.join(".config/gram"),
            data: home.join("Library/Application Support/gram"),
            logs: home.join("Library/Logs/gram"),
            cache: home.join("Library/Caches").join(BUNDLE_ID),
            home,
        })
    }

    /// Reject redirected parents. A symlink at the final name is safe to unlink.
    fn check_parents(&self, path: &Path) -> io::Result<()> {
        for parent in path
            .ancestors()
            .skip(1)
            .take_while(|path| *path != self.home)
        {
            match fs::symlink_metadata(parent) {
                Ok(metadata) if metadata.is_dir() => {}
                Ok(_) => {
                    return Err(io::Error::other(format!(
                        "{} is not a real directory",
                        parent.display()
                    )));
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Check the exact paths reset uses to ask the daemon to quit.
    pub(super) fn has_control_socket(&self) -> Result<bool, String> {
        use std::os::unix::fs::FileTypeExt;

        let socket = self.data.join("run/control.sock");
        self.check_parents(&socket)
            .map_err(|error| error.to_string())?;
        match fs::symlink_metadata(socket) {
            Ok(metadata)
                if metadata.file_type().is_socket()
                    && metadata.uid() == rustix::process::getuid().as_raw() =>
            {
                Ok(true)
            }
            Ok(_) => Err("The gram control socket is not a socket owned by you.".into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(format!("Cannot check the gram control socket: {error}")),
        }
    }

    /// The daemon holds this directory lock before startup writes and through its shutdown.
    /// Reset takes the same lock before removing any files. No extra lock file survives reset.
    pub(super) fn lock(&self) -> Result<Option<File>, String> {
        self.check_parents(&self.data)
            .map_err(|error| error.to_string())?;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.data)
            .map_err(|error| format!("Cannot create the gram data folder: {error}"))?;
        let before = fs::symlink_metadata(&self.data)
            .map_err(|error| format!("Cannot read the gram data folder: {error}"))?;
        if !before.is_dir() || before.uid() != rustix::process::getuid().as_raw() {
            return Err("The gram data folder must be a real directory owned by you.".into());
        }
        let folder = File::open(&self.data)
            .map_err(|error| format!("Cannot open the gram data folder: {error}"))?;
        match folder.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(error) => return Err(format!("Cannot lock the gram data folder: {error}")),
        }
        let current = fs::symlink_metadata(&self.data).map_err(|error| error.to_string())?;
        let locked = folder.metadata().map_err(|error| error.to_string())?;
        if !current.is_dir() || (current.dev(), current.ino()) != (locked.dev(), locked.ino()) {
            return Err("The gram data folder changed. Retry the command.".into());
        }
        Ok(Some(folder))
    }

    pub(super) fn remove(&self) -> Vec<String> {
        // Keep the locked data directory until the other paths are gone.
        // Older builds can keep credentials beside the settings file.
        let config = if cfg!(feature = "local-only") {
            self.config.join("config.toml")
        } else {
            self.config.clone()
        };
        [&config, &self.logs, &self.cache, &self.data]
            .into_iter()
            .filter_map(|path| {
                self.remove_owned(path)
                    .err()
                    .map(|error| format!("Cannot remove {}: {error}", path.display()))
            })
            .collect()
    }

    fn remove_owned(&self, path: &Path) -> io::Result<()> {
        self.check_parents(path)?;
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.uid() != rustix::process::getuid().as_raw() => {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "this path belongs to another user",
                ))
            }
            Ok(metadata) if metadata.is_dir() => fs::remove_dir_all(path),
            Ok(_) => fs::remove_file(path),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn reset_keeps_neighbor_files_and_unlinks_gram_symlinks_without_following_them() {
        let home = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let keep = other.path().join("keep");
        fs::write(&keep, "other app").unwrap();
        let paths = ResetPaths::new(home.path()).unwrap();
        let _hold = paths.lock().unwrap().unwrap();
        assert!(
            paths.lock().unwrap().is_none(),
            "an active daemon owns the lock"
        );
        fs::create_dir_all(&paths.config).unwrap();
        fs::create_dir_all(&paths.logs).unwrap();
        fs::create_dir_all(paths.cache.parent().unwrap()).unwrap();
        fs::write(paths.config.join("config.toml"), "").unwrap();
        fs::write(paths.config.join("secrets"), "test value").unwrap();
        fs::write(paths.logs.join("gram.log"), "log").unwrap();
        fs::create_dir_all(paths.data.join("run/server")).unwrap();
        fs::write(paths.data.join("run/control.lock"), "").unwrap();
        symlink(other.path(), paths.data.join("rewrite")).unwrap();
        symlink(other.path(), &paths.cache).unwrap();
        let neighbor = paths.cache.with_file_name("io.github.other.app");
        fs::create_dir(&neighbor).unwrap();

        assert!(paths.remove().is_empty());
        assert!(!paths.config.join("config.toml").exists());
        assert_eq!(
            paths.config.join("secrets").exists(),
            cfg!(feature = "local-only")
        );
        for path in [&paths.data, &paths.logs, &paths.cache] {
            assert!(
                fs::symlink_metadata(path).is_err(),
                "{} survived reset",
                path.display()
            );
        }
        assert_eq!(fs::read_to_string(keep).unwrap(), "other app");
        assert!(neighbor.is_dir());
        assert!(paths.remove().is_empty(), "reset can be rerun");
    }

    #[test]
    fn reset_refuses_a_socket_redirected_to_another_daemon() {
        let home = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let paths = ResetPaths::new(home.path()).unwrap();
        assert!(!paths.has_control_socket().unwrap());
        fs::create_dir_all(&paths.data).unwrap();
        symlink(other.path(), paths.data.join("run")).unwrap();
        assert!(paths.has_control_socket().is_err());
    }

    #[test]
    fn reset_refuses_redirected_ancestors_but_attempts_other_paths() {
        let home = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let paths = ResetPaths::new(home.path()).unwrap();
        fs::create_dir(other.path().join("gram")).unwrap();
        symlink(other.path(), paths.config.parent().unwrap()).unwrap();
        let _hold = paths.lock().unwrap().unwrap();
        fs::create_dir_all(&paths.logs).unwrap();
        assert_eq!(paths.remove().len(), 1);
        assert!(other.path().join("gram").is_dir());
        assert!(!paths.logs.exists());
    }
}
