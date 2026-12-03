use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use gram_core::Tone;

/// Last-used Tone is per user and independent of the editable settings file.
pub fn path() -> Option<PathBuf> {
    gram_linux::xdg_dir("XDG_STATE_HOME", ".local/state").map(|dir| dir.join("gram/last-tone"))
}

pub fn load(path: &Path) -> Tone {
    fs::read_to_string(path)
        .ok()
        .and_then(|saved| {
            Tone::ALL
                .into_iter()
                .find(|tone| tone.label() == saved.trim())
        })
        .unwrap_or_default()
}

pub fn save(path: &Path, tone: Tone) -> io::Result<()> {
    let dir = path.parent().expect("last-tone has a state directory");
    fs::create_dir_all(dir)?;
    let mut temporary = tempfile::NamedTempFile::new_in(dir)?;
    writeln!(temporary, "{}", tone.label())?;
    temporary.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_the_last_tone_for_a_new_daemon() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("gram/last-tone");
        assert_eq!(load(&path), Tone::Concise);
        save(&path, Tone::Formal).unwrap();
        assert_eq!(load(&path), Tone::Formal);
        save(&path, Tone::Friendly).unwrap();
        assert_eq!(load(&path), Tone::Friendly);
    }
}
