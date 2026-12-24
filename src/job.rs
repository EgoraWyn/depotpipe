//! What the window and the command line share: file locations, the checks before a build, and its script.

use crate::config::{Config, Game};
use crate::{steamcmd, vdf};
use anyhow::{Context, Result, bail};
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};

pub fn config_file() -> Result<PathBuf> {
    Ok(dirs::config_dir().context("No config folder found")?.join("depotpipe").join("config.json"))
}

pub fn data_dir() -> Result<PathBuf> {
    Ok(dirs::data_local_dir().context("No data folder found")?.join("depotpipe"))
}

pub fn managed_exe(data_dir: &Path) -> PathBuf {
    data_dir.join("steamcmd").join(steamcmd::EXE_NAME)
}

pub fn exe(config: &Config, data_dir: &Path) -> PathBuf {
    config.steamcmd.clone().unwrap_or_else(|| managed_exe(data_dir))
}

/// A problem that is fixed in the settings and not in the game.
pub fn setup_problem(config: &Config, data_dir: &Path) -> Option<&'static str> {
    if !exe(config, data_dir).is_file() {
        Some("Install SteamCMD first.")
    } else if config.username.trim().is_empty() {
        Some("Enter your Steam username first.")
    } else {
        None
    }
}

pub fn builds_url(game: &Game) -> String {
    format!("https://partner.steamgames.com/apps/builds/{}", game.app_id.trim())
}

/// Writes the build script and returns the arguments that make SteamCMD run it.
pub fn prepare(config: &Config, data_dir: &Path, game: &Game, preview: bool) -> Result<[String; 5]> {
    let dir = data_dir.join("builds").join(game.app_id.trim());
    let output = dir.join("output");
    let script = dir.join("app_build.vdf");
    std::fs::create_dir_all(&output)
        .and_then(|()| std::fs::write(&script, vdf::build_script(game, &output, preview)))
        .context("Could not write the build script")?;
    Ok([
        "+login".into(),
        config.username.trim().into(),
        "+run_app_build".into(),
        script.to_string_lossy().into_owned(),
        "+quit".into(),
    ])
}

/// Keeps the window and the command line from using SteamCMD at the same time.
/// Released when the file is dropped, also after a crash.
pub fn lock(data_dir: &Path) -> Result<File> {
    std::fs::create_dir_all(data_dir)?;
    let file = File::create(data_dir.join("steamcmd.lock"))?;
    match file.try_lock() {
        Err(TryLockError::WouldBlock) => bail!("DepotPipe is already using SteamCMD in another window or terminal. Wait until it is done."),
        // Some network drives have no locks. That should not stop an upload.
        Ok(()) | Err(TryLockError::Error(_)) => Ok(file),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_run_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let first = lock(dir.path()).unwrap();
        assert!(lock(dir.path()).is_err());
        drop(first);
        assert!(lock(dir.path()).is_ok());
    }
}
