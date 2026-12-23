//! Reads and writes the VDF build scripts used by SteamPipe.

use crate::config::{Depot, Game};
use anyhow::{Context, Result, bail};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq)]
pub enum Value {
    Text(String),
    Block(Vec<(String, Value)>),
}

impl Value {
    fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Block(items) => items
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v),
            Value::Text(_) => None,
        }
    }

    fn text(&self, key: &str) -> &str {
        match self.get(key) {
            Some(Value::Text(s)) => s,
            _ => "",
        }
    }
}

#[derive(Debug, PartialEq)]
enum Token {
    Open,
    Close,
    Text(String),
}

// Valve's own samples contain "..\content\", so a backslash is an ordinary
// character here and never escapes the closing quote.
fn tokenize(src: &str) -> Result<Vec<Token>> {
    let mut out = Vec::new();
    let mut chars = src.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => {}
            '{' => out.push(Token::Open),
            '}' => out.push(Token::Close),
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            '[' => {
                // Platform conditionals such as [$WIN32] do not matter to us.
                for c in chars.by_ref() {
                    if c == ']' {
                        break;
                    }
                }
            }
            '"' => {
                let mut s = String::new();
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some(c) => s.push(c),
                        None => bail!("a quote is never closed"),
                    }
                }
                out.push(Token::Text(s));
            }
            c => {
                let mut s = String::from(c);
                while let Some(&c) = chars.peek() {
                    if c.is_whitespace() || matches!(c, '{' | '}' | '"') {
                        break;
                    }
                    s.push(c);
                    chars.next();
                }
                out.push(Token::Text(s));
            }
        }
    }
    Ok(out)
}

/// Parses a script and returns the name and contents of its top-level block.
pub fn parse(src: &str) -> Result<(String, Value)> {
    let mut stack: Vec<(String, Vec<(String, Value)>)> = vec![(String::new(), Vec::new())];
    let mut key: Option<String> = None;
    for token in tokenize(src)? {
        match token {
            Token::Text(s) => match key.take() {
                None => key = Some(s),
                Some(k) => stack.last_mut().unwrap().1.push((k, Value::Text(s))),
            },
            Token::Open => {
                let name = key.take().context("a { has no name before it")?;
                stack.push((name, Vec::new()));
            }
            Token::Close => {
                if key.is_some() || stack.len() < 2 {
                    bail!("unexpected }}");
                }
                let (name, items) = stack.pop().unwrap();
                stack.last_mut().unwrap().1.push((name, Value::Block(items)));
            }
        }
    }
    if stack.len() != 1 || key.is_some() {
        bail!("the file ends too early");
    }
    let (name, value) = stack.pop().unwrap().1.into_iter().next().context("the file is empty")?;
    Ok((name, value))
}

/// Removes characters that cannot be represented inside a quoted VDF string.
fn clean(s: &str) -> String {
    s.replace('"', "'").replace(['\r', '\n'], " ").trim().to_string()
}

fn path_text(path: &Path) -> String {
    let s = path.to_string_lossy();
    // Forward slashes work on Windows and cannot be mistaken for escapes.
    if cfg!(windows) { s.replace('\\', "/") } else { s.into_owned() }
}

/// Writes one self-contained app build script with every depot inline.
pub fn build_script(game: &Game, output: &Path, preview: bool) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "\"AppBuild\"\n{{");
    let _ = writeln!(s, "\t\"AppID\" \"{}\"", clean(&game.app_id));
    let _ = writeln!(s, "\t\"Desc\" \"{}\"", clean(&game.description));
    let _ = writeln!(s, "\t\"Preview\" \"{}\"", preview as u8);
    if !preview && !game.branch.trim().is_empty() {
        let _ = writeln!(s, "\t\"SetLive\" \"{}\"", clean(&game.branch));
    }
    let _ = writeln!(s, "\t\"BuildOutput\" \"{}\"", path_text(output));
    let _ = writeln!(s, "\t\"Depots\"\n\t{{");
    for depot in &game.depots {
        let _ = writeln!(s, "\t\t\"{}\"\n\t\t{{", clean(&depot.id));
        let _ = writeln!(s, "\t\t\t\"ContentRoot\" \"{}\"", path_text(Path::new(depot.path.trim())));
        let _ = writeln!(
            s,
            "\t\t\t\"FileMapping\"\n\t\t\t{{\n\t\t\t\t\"LocalPath\" \"*\"\n\t\t\t\t\"DepotPath\" \".\"\n\t\t\t\t\"Recursive\" \"1\"\n\t\t\t}}"
        );
        for pattern in depot.exclusion_list() {
            let _ = writeln!(s, "\t\t\t\"FileExclusion\" \"{}\"", clean(pattern));
        }
        let _ = writeln!(s, "\t\t}}");
    }
    let _ = writeln!(s, "\t}}\n}}");
    s
}

fn resolve(base: &Path, text: &str) -> PathBuf {
    let text = text.replace("\\\\", "\\");
    let text = if cfg!(windows) { text } else { text.replace('\\', "/") };
    let joined = base.join(text);
    joined.canonicalize().map(strip_verbatim).unwrap_or(joined)
}

fn strip_verbatim(p: PathBuf) -> PathBuf {
    // canonicalize() on Windows returns \\?\C:\..., which SteamCMD rejects.
    match p.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(s) if !s.starts_with("UNC") => PathBuf::from(s),
        _ => p,
    }
}

/// Suggests a depot name when the folder says which system the build is for.
fn guess_name(root: &Path) -> String {
    let folder = root.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    let known = [("windows", "Windows"), ("linux", "Linux"), ("macos", "macOS"), ("osx", "macOS")];
    known.iter().find(|(word, _)| folder.contains(word)).map(|(_, name)| name.to_string()).unwrap_or_default()
}

fn is_whole_folder(mapping: &Value) -> bool {
    matches!(mapping.text("LocalPath"), "*" | "./*" | ".\\*")
        && matches!(mapping.text("DepotPath"), "." | "" | "./" | ".\\")
}

/// Imports an existing app build script. The second value lists anything that
/// DepotPipe could not represent, so nothing gets lost silently.
pub fn import(file: &Path) -> Result<(Game, Vec<String>)> {
    let read = |p: &Path| -> Result<(String, Value)> {
        let bytes = std::fs::read(p).with_context(|| format!("Could not read {}", p.display()))?;
        parse(&String::from_utf8_lossy(&bytes)).with_context(|| format!("Could not parse {}", p.display()))
    };
    let (name, app) = read(file)?;
    if !name.eq_ignore_ascii_case("AppBuild") {
        bail!("This is a \"{name}\" script. Pick the app build script, usually named app_<id>.vdf.");
    }
    let dir = file.parent().unwrap_or(Path::new("."));
    let app_root = resolve(dir, app.text("ContentRoot"));
    let mut notes = Vec::new();
    let mut game = Game {
        name: format!("App {}", app.text("AppID")),
        app_id: app.text("AppID").into(),
        description: app.text("Desc").into(),
        branch: app.text("SetLive").into(),
        depots: Vec::new(),
    };
    let Some(Value::Block(depots)) = app.get("Depots") else {
        bail!("The script has no Depots section.");
    };
    for (id, value) in depots {
        let loaded;
        let (depot, depot_dir) = match value {
            Value::Text(script) => {
                let script = resolve(dir, script);
                loaded = read(&script)?.1;
                (&loaded, script.parent().unwrap_or(dir).to_path_buf())
            }
            block => (block, dir.to_path_buf()),
        };
        let root = match depot.text("ContentRoot") {
            "" => app_root.clone(),
            text => resolve(&depot_dir, text),
        };
        let Value::Block(items) = depot else { continue };
        let mut exclusions = Vec::new();
        let mut mappings = 0;
        for (key, item) in items {
            match (key.to_ascii_lowercase().as_str(), item) {
                ("fileexclusion", Value::Text(s)) => exclusions.push(s.clone()),
                ("filemapping", mapping) => {
                    mappings += 1;
                    if !is_whole_folder(mapping) {
                        notes.push(format!(
                            "Depot {id}: the mapping \"{}\" to \"{}\" was not imported. DepotPipe uploads the whole folder.",
                            mapping.text("LocalPath"), mapping.text("DepotPath")
                        ));
                    }
                }
                ("depotid" | "contentroot", _) => {}
                (other, _) => notes.push(format!("Depot {id}: \"{other}\" is not supported and was skipped.")),
            }
        }
        if mappings == 0 {
            notes.push(format!("Depot {id}: the script has no file mapping. DepotPipe uploads the whole folder."));
        }
        game.depots.push(Depot {
            name: guess_name(&root),
            id: id.clone(),
            path: root.to_string_lossy().into_owned(),
            exclusions: exclusions.join(", "),
        });
    }
    Ok((game, notes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valve_sample_with_trailing_backslash_and_comments() {
        let (name, v) = parse(
            "\"AppBuild\"\n{\n\"AppID\" \"1000\" // your AppID\n\"ContentRoot\" \"..\\content\\\" // root\n\"Depots\" { \"1001\" { \"FileMapping\" { \"LocalPath\" \"*\" } } }\n}",
        )
        .unwrap();
        assert_eq!(name, "AppBuild");
        assert_eq!(v.text("appid"), "1000");
        assert_eq!(v.text("ContentRoot"), "..\\content\\");
        assert!(v.get("Depots").unwrap().get("1001").is_some());
    }

    #[test]
    fn broken_files_are_errors() {
        for bad in ["", "\"A\" {", "\"A\" { } }", "\"A", "{ }", "\"A\" { \"k\" }"] {
            assert!(parse(bad).is_err(), "{bad:?} should fail");
        }
    }

    fn sample() -> Game {
        Game {
            name: "Test".into(),
            app_id: "480".into(),
            description: "the \"best\"\nbuild".into(),
            branch: "beta".into(),
            depots: vec![Depot { name: "Windows".into(), id: "481".into(), path: "/tmp/My Build".into(), exclusions: "*.pdb, debug/*".into() }],
        }
    }

    #[test]
    fn written_script_parses_back() {
        let (_, v) = parse(&build_script(&sample(), Path::new("/tmp/out"), false)).unwrap();
        assert_eq!(v.text("Desc"), "the 'best' build");
        assert_eq!(v.text("SetLive"), "beta");
        assert_eq!(v.text("Preview"), "0");
        let depot = v.get("Depots").unwrap().get("481").unwrap();
        assert_eq!(depot.text("ContentRoot"), "/tmp/My Build");
        let Value::Block(items) = depot else { panic!() };
        assert_eq!(items.iter().filter(|(k, _)| k == "FileExclusion").count(), 2);
    }

    #[test]
    fn names_come_from_the_folder() {
        assert_eq!(guess_name(Path::new("/b/Game_Windows_1.0")), "Windows");
        assert_eq!(guess_name(Path::new("/b/game-linux")), "Linux");
        assert_eq!(guess_name(Path::new("/linux/build")), "");
    }

    #[test]
    fn preview_never_sets_a_branch_live() {
        let (_, v) = parse(&build_script(&sample(), Path::new("/tmp/out"), true)).unwrap();
        assert_eq!(v.text("Preview"), "1");
        assert!(v.get("SetLive").is_none());
    }

    #[test]
    fn imports_split_scripts_with_relative_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join("content/win")).unwrap();
        std::fs::create_dir_all(root.join("scripts")).unwrap();
        std::fs::write(
            root.join("scripts/app_1.vdf"),
            r#""AppBuild" { "AppID" "1" "ContentRoot" "..\content\" "Depots" { "2" "depot_2.vdf" "3" { "FileMapping" { "LocalPath" "bin\*" "DepotPath" "." } } } }"#,
        )
        .unwrap();
        std::fs::write(
            root.join("scripts/depot_2.vdf"),
            r#""DepotBuild" { "DepotID" "2" "ContentRoot" "..\\content\\win" "FileMapping" { "LocalPath" "*" "DepotPath" "." } "FileExclusion" "*.pdb" }"#,
        )
        .unwrap();
        let (game, notes) = import(&root.join("scripts/app_1.vdf")).unwrap();
        assert_eq!(game.app_id, "1");
        assert_eq!(Path::new(&game.depots[0].path), strip_verbatim(root.join("content/win")));
        assert_eq!(game.depots[0].exclusions, "*.pdb");
        assert_eq!(Path::new(&game.depots[1].path), strip_verbatim(root.join("content")));
        assert_eq!(notes.len(), 1, "{notes:?}");
    }
}
