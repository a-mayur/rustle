//! Choices that belong to the desktop app only. Download settings live in the state database.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Prefs {
    pub downloads_dir: PathBuf,
    pub watch_clipboard: bool,
}

/// Read the preferences, or the defaults when none are saved yet.
pub fn load(file: &Path) -> Result<Prefs, String> {
    match std::fs::read(file) {
        Ok(data) => serde_json::from_slice(&data)
            .map_err(|e| format!("{} is not valid: {e}", file.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Prefs {
            // Linux without desktop settings names no Downloads folder.
            downloads_dir: dirs::download_dir()
                .or_else(|| Some(dirs::home_dir()?.join("Downloads")))
                .ok_or("cannot find your home folder")?,
            watch_clipboard: false,
        }),
        Err(e) => Err(format!("cannot read {}: {e}", file.display())),
    }
}

/// Write to a second file first, so a crash cannot leave a half-written one.
pub fn save(file: &Path, prefs: &Prefs) -> Result<(), String> {
    let tmp = file.with_extension("tmp");
    let data = serde_json::to_vec_pretty(prefs).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, data)
        .and_then(|()| std::fs::rename(&tmp, file))
        .map_err(|e| format!("cannot save {}: {e}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_preferences_come_back() {
        let file = std::env::temp_dir().join(format!("rustle-prefs-{}.json", std::process::id()));
        let p = Prefs {
            downloads_dir: "/data/my files".into(),
            watch_clipboard: true,
        };
        save(&file, &p).unwrap();
        assert_eq!(load(&file).unwrap(), p);
        std::fs::write(&file, "{").unwrap();
        assert!(load(&file).is_err());
        std::fs::remove_file(&file).unwrap();
    }
}
