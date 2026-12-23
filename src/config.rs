//! Saved games and settings, plus the checks that run before an upload.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Depot {
    /// Only shown in DepotPipe, to tell depots apart.
    pub name: String,
    pub id: String,
    pub path: String,
    pub exclusions: String,
}

impl Depot {
    /// How messages refer to this depot. `index` counts from zero.
    pub fn label(&self, index: usize) -> String {
        match (self.name.trim(), is_id(&self.id)) {
            ("", true) => format!("Depot {}", self.id.trim()),
            ("", false) => format!("Depot #{}", index + 1),
            (name, true) => format!("{name} ({})", self.id.trim()),
            (name, false) => name.to_string(),
        }
    }

    pub fn exclusion_list(&self) -> impl Iterator<Item = &str> {
        self.exclusions.split(',').map(str::trim).filter(|s| !s.is_empty())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Game {
    pub name: String,
    pub app_id: String,
    pub description: String,
    pub branch: String,
    pub depots: Vec<Depot>,
}

impl Game {
    pub fn new() -> Self {
        Game {
            name: "New game".into(),
            depots: vec![Depot::default()],
            ..Default::default()
        }
    }

    /// Returns every problem that would make the upload fail or go wrong.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !is_id(&self.app_id) {
            out.push("Enter the App ID. It is the number next to your game in Steamworks.".into());
        }
        if matches!(self.branch.trim().to_ascii_lowercase().as_str(), "default" | "public") {
            out.push("Steam does not allow setting the default branch live from an upload. Leave the branch empty and do it in Steamworks.".into());
        }
        if self.depots.is_empty() {
            out.push("Add at least one depot.".into());
        }
        let mut seen = HashSet::new();
        for (i, depot) in self.depots.iter().enumerate() {
            let label = depot.label(i);
            if !is_id(&depot.id) {
                out.push(format!("{label}: enter the depot ID."));
            } else if !seen.insert(depot.id.trim()) {
                out.push(format!("{label}: this depot ID is used twice."));
            }
            let path = Path::new(depot.path.trim());
            if depot.path.trim().is_empty() {
                out.push(format!("{label}: choose the build folder."));
            } else if depot.path.contains(['"', '\n']) {
                out.push(format!("{label}: the folder path contains a quote, which SteamCMD cannot read."));
            } else if !path.is_absolute() {
                out.push(format!("{label}: use the full folder path."));
            } else {
                match std::fs::read_dir(path).map(|mut entries| entries.next().is_none()) {
                    Err(_) => out.push(format!("{label}: the build folder does not exist or cannot be opened.")),
                    Ok(true) => {
                        out.push(format!("{label}: the build folder is empty."))
                    }
                    Ok(false) => {}
                }
            }
        }
        out
    }
}

fn is_id(s: &str) -> bool {
    s.trim().parse::<u32>().is_ok_and(|n| n > 0)
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub username: String,
    /// Set only when the user picked their own SteamCMD.
    pub steamcmd: Option<PathBuf>,
    pub skip_update_check: bool,
    pub games: Vec<Game>,
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).with_context(|| format!("{} is damaged", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("Could not read {}", path.display())),
        }
    }

    /// Writes to a temporary file first so a crash cannot truncate the config.
    pub fn save(&self, path: &Path) -> Result<()> {
        std::fs::create_dir_all(path.parent().context("bad config path")?)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_and_load() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sub/config.json");
        assert_eq!(Config::load(&file).unwrap(), Config::default());
        let config = Config { username: "me".into(), games: vec![Game::new()], ..Default::default() };
        config.save(&file).unwrap();
        config.save(&file).unwrap();
        assert_eq!(Config::load(&file).unwrap(), config);
        std::fs::write(&file, "{").unwrap();
        assert!(Config::load(&file).is_err());
    }

    #[test]
    fn finds_problems() {
        let dir = tempfile::tempdir().unwrap();
        let mut game = Game::new();
        assert_eq!(game.problems().len(), 3);
        game.app_id = "480".into();
        game.depots[0].id = " 481 ".into();
        game.depots[0].path = dir.path().to_string_lossy().into();
        assert!(game.problems()[0].contains("empty"));
        std::fs::write(dir.path().join("game.exe"), "x").unwrap();
        assert!(game.problems().is_empty());
        game.depots.push(game.depots[0].clone());
        assert!(game.problems()[0].contains("twice"));
        game.depots.pop();
        game.branch = "Default".into();
        assert_eq!(game.problems().len(), 1);
    }
}
