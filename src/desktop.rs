//! Adds DepotPipe to the Linux app menu. Desktops also use this entry to find
//! the taskbar icon, so a plain executable or AppImage has none without it.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

pub const APP_ID: &str = "depotpipe";
const ICON: &[u8] = include_bytes!("../ui/icons/logo.svg");

pub struct MenuEntry {
    launcher: PathBuf,
    icon: PathBuf,
}

impl MenuEntry {
    /// `data_home` is usually ~/.local/share.
    pub fn new(data_home: &Path) -> Self {
        MenuEntry {
            launcher: data_home.join(format!("applications/{APP_ID}.desktop")),
            icon: data_home.join(format!("icons/hicolor/scalable/apps/{APP_ID}.svg")),
        }
    }

    pub fn exists(&self) -> bool {
        self.launcher.is_file()
    }

    pub fn add(&self, exe: &Path) -> Result<()> {
        write(&self.icon, ICON)?;
        write(&self.launcher, launcher_text(exe).as_bytes())
    }

    /// Points an existing entry at the current file, in case it was moved or updated.
    pub fn refresh(&self, exe: &Path) -> Result<()> {
        if self.exists() && std::fs::read_to_string(&self.launcher)? != launcher_text(exe) {
            self.add(exe)?;
        }
        Ok(())
    }

    pub fn remove(&self) -> Result<()> {
        for file in [&self.launcher, &self.icon] {
            if file.exists() {
                std::fs::remove_file(file).with_context(|| format!("Could not delete {}", file.display()))?;
            }
        }
        Ok(())
    }
}

/// The file the user started. Inside an AppImage the real program is in a temporary mount.
pub fn current_exe() -> Result<PathBuf> {
    match std::env::var_os("APPIMAGE") {
        Some(path) => Ok(path.into()),
        None => Ok(std::env::current_exe()?),
    }
}

fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    std::fs::create_dir_all(path.parent().context("bad path")?)?;
    std::fs::write(path, bytes).with_context(|| format!("Could not write {}", path.display()))
}

fn launcher_text(exe: &Path) -> String {
    let mut quoted = String::new();
    for c in exe.to_string_lossy().chars() {
        match c {
            // Escaped once for the quoted argument and once for the file format.
            '"' | '`' | '$' => quoted.push_str("\\\\"),
            '\\' => quoted.push_str("\\\\\\"),
            '%' => quoted.push('%'),
            _ => {}
        }
        quoted.push(c);
    }
    include_str!("../packaging/linux/depotpipe.desktop").replace("Exec=depotpipe", &format!("Exec=\"{quoted}\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_refresh_and_remove() {
        let dir = tempfile::tempdir().unwrap();
        let entry = MenuEntry::new(dir.path());
        entry.refresh(Path::new("/a/DepotPipe")).unwrap();
        assert!(!entry.exists());
        entry.add(Path::new("/my apps/DepotPipe 100%")).unwrap();
        let text = std::fs::read_to_string(&entry.launcher).unwrap();
        assert!(text.contains("Exec=\"/my apps/DepotPipe 100%%\"\n"), "{text}");
        assert!(text.contains("StartupWMClass=depotpipe"));
        entry.refresh(Path::new("/new/DepotPipe")).unwrap();
        assert!(std::fs::read_to_string(&entry.launcher).unwrap().contains("Exec=\"/new/DepotPipe\""));
        entry.remove().unwrap();
        assert!(!entry.exists() && !entry.icon.exists());
    }
}
