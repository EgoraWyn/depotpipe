//! Looks for a newer release on GitHub and replaces the running file with it.

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::time::Duration;

const LATEST_URL: &str = "https://api.github.com/repos/EgoraWyn/depotpipe/releases/latest";
const MAX_DOWNLOAD: u64 = 300 * 1024 * 1024;

const ASSET: &str = if cfg!(windows) {
    "DepotPipe-windows-x86_64.zip"
} else if cfg!(target_os = "macos") {
    "DepotPipe-macos-universal.zip"
} else {
    "DepotPipe-linux-x86_64.AppImage"
};

#[derive(Debug)]
pub enum Event {
    /// `None` means this is the newest version. `asked` is false for the check at launch.
    Checked { asked: bool, result: Result<Option<Release>, String> },
    /// The new version is in place at this path and can be started.
    Installed(Result<PathBuf, String>),
}

#[derive(Clone, Debug, Deserialize)]
pub struct Release {
    tag_name: String,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Clone, Debug, Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    /// "sha256:<hex>", calculated by GitHub.
    digest: Option<String>,
}

impl Release {
    pub fn version(&self) -> &str {
        self.tag_name.trim_start_matches('v')
    }
}

/// The file an update may replace. `None` for source builds and on macOS, where
/// the user gets the download page instead.
pub fn replaceable() -> Option<PathBuf> {
    if cfg!(target_os = "linux") {
        std::env::var_os("APPIMAGE").map(PathBuf::from).filter(|p| p.is_file())
    } else if cfg!(windows) {
        // Cargo names its output depotpipe.exe, the release is DepotPipe.exe.
        std::env::current_exe().ok().filter(|p| p.file_name().is_some_and(|n| n == "DepotPipe.exe"))
    } else {
        None
    }
}

pub fn check(asked: bool, send: impl FnOnce(Event) + Send + 'static) {
    std::thread::spawn(move || {
        let result = latest().map_err(|e| format!("Could not check for updates: {e:#}"));
        send(Event::Checked { asked, result });
    });
}

fn latest() -> Result<Option<Release>> {
    // Debug builds can use a local test server.
    let url = std::env::var("DEPOTPIPE_UPDATE_URL").ok().filter(|_| cfg!(debug_assertions));
    let release: Release = serde_json::from_slice(&get(url.as_deref().unwrap_or(LATEST_URL), 20)?)?;
    Ok(is_newer(release.version(), env!("CARGO_PKG_VERSION")).then_some(release))
}

fn get(url: &str, timeout_secs: u64) -> Result<Vec<u8>> {
    let mut response = ureq::get(url)
        .config()
        .timeout_global(Some(Duration::from_secs(timeout_secs)))
        .user_agent("DepotPipe")
        .build()
        .call()?;
    Ok(response.body_mut().with_config().limit(MAX_DOWNLOAD).read_to_vec()?)
}

/// Anything that is not three plain numbers never counts as newer.
fn is_newer(candidate: &str, current: &str) -> bool {
    let parse = |s: &str| -> Option<[u32; 3]> {
        let parts: Vec<u32> = s.split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
        parts.try_into().ok()
    };
    matches!((parse(candidate), parse(current)), (Some(a), Some(b)) if a > b)
}

pub fn install(release: Release, target: PathBuf, tx: Sender<crate::steamcmd::Event>) {
    std::thread::spawn(move || {
        let result = download(&release)
            .and_then(|file| replace(&target, &file))
            .map(|()| target)
            .map_err(|e| format!("Could not install the update: {e:#}"));
        let _ = tx.send(crate::steamcmd::Event::Update(Event::Installed(result)));
    });
}

fn download(release: &Release) -> Result<Vec<u8>> {
    let asset = release.assets.iter().find(|a| a.name == ASSET).context("this release has no file for your system")?;
    let bytes = get(&asset.browser_download_url, 600)?;
    verify(&bytes, asset.digest.as_deref())?;
    if ASSET.ends_with(".zip") {
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))?;
        let mut file = archive.by_name("DepotPipe.exe")?;
        let mut exe = Vec::new();
        std::io::Read::read_to_end(&mut file, &mut exe)?;
        return Ok(exe);
    }
    Ok(bytes)
}

fn verify(bytes: &[u8], digest: Option<&str>) -> Result<()> {
    let expected = digest.and_then(|d| d.strip_prefix("sha256:")).context("GitHub sent no checksum for the download")?;
    let actual: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
    if !actual.eq_ignore_ascii_case(expected) {
        bail!("the download is damaged, its checksum does not match");
    }
    Ok(())
}

fn beside(target: &Path, suffix: &str) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    target.with_file_name(name)
}

/// Writes the new file next to the old one first, so a failure leaves the old one working.
fn replace(target: &Path, bytes: &[u8]) -> Result<()> {
    let new = beside(target, ".new");
    let result = (|| {
        std::fs::write(&new, bytes)?;
        #[cfg(unix)]
        std::fs::set_permissions(&new, std::fs::metadata(target)?.permissions())?;
        if cfg!(windows) {
            // Windows cannot overwrite a running program, but it can rename it.
            let old = beside(target, ".old");
            let _ = std::fs::remove_file(&old);
            std::fs::rename(target, &old)?;
            if let Err(e) = std::fs::rename(&new, target) {
                std::fs::rename(&old, target)?;
                return Err(e);
            }
            Ok(())
        } else {
            std::fs::rename(&new, target)
        }
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    result.with_context(|| format!("could not replace {}", target.display()))
}

/// Deletes the previous version that Windows kept during an update.
pub fn clean_up() {
    if cfg!(windows)
        && let Some(exe) = replaceable()
    {
        let _ = std::fs::remove_file(beside(&exe, ".old"));
    }
}

pub fn restart(exe: &Path) -> Result<()> {
    std::process::Command::new(exe)
        // Set by the AppImage we are leaving, they would confuse the new one.
        .env_remove("APPIMAGE")
        .env_remove("APPDIR")
        .env_remove("ARGV0")
        .spawn()
        .with_context(|| format!("Could not start {}", exe.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(is_newer("0.2.0", "0.1.9"));
        assert!(is_newer("0.1.10", "0.1.9"));
        for old in ["0.1.9", "0.1.8", "", "banana", "9.9", "1.0.0-beta"] {
            assert!(!is_newer(old, "0.1.9"), "{old}");
        }
    }

    #[test]
    fn checksums_are_required() {
        let abc = "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(verify(b"abc", Some(abc)).is_ok());
        assert!(verify(b"abd", Some(abc)).is_err());
        assert!(verify(b"abc", None).is_err());
    }

    #[test]
    fn replace_keeps_permissions_and_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("DepotPipe.AppImage");
        assert!(replace(&target, b"new").is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        std::fs::write(&target, "old").unwrap();
        replace(&target, b"new").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert!(!beside(&target, ".new").exists());
    }
}
