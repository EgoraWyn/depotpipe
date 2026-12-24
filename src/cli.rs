//! `depotpipe <command>`: the same checks and uploads as the window, for terminals, scripts and AI agents.
//!
//! It never changes the settings, never asks for a password and uploads only with --yes.

use crate::config::{Config, Game};
use crate::job;
use crate::steamcmd::{self, Event, Level, Outcome, Run};
use serde_json::{Value, json};
use std::io::Write;
use std::path::Path;
use std::sync::mpsc::{Receiver, channel};

const HELP: &str = "\
Upload your game builds to Steam.

Usage: depotpipe [command]     Without a command, the window opens.

Commands:
  list                 Show your games and depots
  check <game>         Check the settings and build folders of a game
  test <game>          Run the whole build without uploading anything
  upload <game> --yes  Upload the build to Steam
  install              Install SteamCMD, or update it

<game> is the name or App ID from 'list'. Add and edit games in the window.

Options:
  --yes              Really upload. Without it, 'upload' only shows what it would do
  --note <text>      Build note for this upload, instead of the saved one
  --branch <name>    Set the build live on this beta branch. Without it, the build goes
                     live nowhere, even if a branch is saved in the window
  --json             Print one JSON object to stdout, and the log to stderr
  -h, --help         Show this help
  -V, --version      Show the version

Exit codes:
  0  It worked
  1  It failed, or SteamCMD is busy
  2  Wrong command, unknown game, or --yes is missing
  3  Something in the settings or build folders needs fixing first
  4  Steam wants you to log in. Run a test in the window once, then try again

DepotPipe never asks for your password here. It uses the login that SteamCMD
remembers from the window.";

const LOGIN: &str = "Steam wants you to log in. Open DepotPipe, choose \"Test without uploading\" and log in there. Then run this command again.";

#[derive(Debug, Default, PartialEq)]
struct Options {
    command: String,
    game: Option<String>,
    note: Option<String>,
    branch: Option<String>,
    yes: bool,
    json: bool,
}

/// How a command ended. `result` is the stable word that scripts can rely on.
#[derive(Debug)]
struct Report {
    code: i32,
    result: &'static str,
    message: String,
    /// More fields for --json.
    extra: Value,
}

impl Report {
    fn new(code: i32, result: &'static str, message: impl Into<String>) -> Self {
        Report { code, result, message: message.into(), extra: json!({}) }
    }

    fn with(mut self, extra: Value) -> Self {
        self.extra = extra;
        self
    }

    fn usage(message: impl Into<String>) -> Self {
        Self::new(2, "usage", message)
    }

    fn failed(e: anyhow::Error) -> Self {
        Self::new(1, "failed", format!("{e:#}"))
    }

    fn json(&self) -> Value {
        let mut out = json!({ "ok": self.code == 0, "result": self.result, "message": self.message });
        for (key, value) in self.extra.as_object().into_iter().flatten() {
            out[key] = value.clone();
        }
        out
    }
}

/// Unlike println!, this does not crash when the reader closes the pipe early.
fn say(text: &str) {
    let _ = writeln!(std::io::stdout(), "{text}");
}

fn note(text: &str) {
    let _ = writeln!(std::io::stderr(), "{text}");
}

pub fn run(args: &[String]) -> i32 {
    // depotpipe-cli.exe holds our input open. When it is stopped, SteamCMD must stop too.
    if std::env::var_os("DEPOTPIPE_CLI").is_some() {
        std::thread::spawn(|| {
            let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
            std::process::exit(1);
        });
    }
    let json = args.iter().any(|a| a == "--json");
    let report = match parse(args) {
        Ok(options) => match options.command.as_str() {
            "help" => {
                say(HELP);
                return 0;
            }
            "version" => {
                say(&format!("DepotPipe {}", env!("CARGO_PKG_VERSION")));
                return 0;
            }
            _ => execute(&options).unwrap_or_else(|report| report),
        },
        Err(report) => report,
    };
    if json {
        say(&serde_json::to_string_pretty(&report.json()).unwrap_or_default());
    } else if report.code == 0 {
        say(&report.message);
    } else {
        note(&report.message);
    }
    report.code
}

fn parse(args: &[String]) -> Result<Options, Report> {
    let mut o = Options::default();
    let mut words = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value.to_string())),
            _ => (arg.as_str(), None),
        };
        let mut value = || {
            // "--note --yes" is a forgotten note, not a note called "--yes".
            inline.clone().or_else(|| args.next().filter(|v| !v.starts_with("--")).cloned())
                .ok_or_else(|| Report::usage(format!("{name} needs a value.")))
        };
        match name {
            "--note" => o.note = Some(value()?),
            "--branch" => o.branch = Some(value()?),
            "-h" | "--help" => return Ok(Options { command: "help".into(), ..o }),
            "-V" | "--version" => return Ok(Options { command: "version".into(), ..o }),
            "--yes" if inline.is_none() => o.yes = true,
            "--json" if inline.is_none() => o.json = true,
            _ if name.starts_with('-') => return Err(Report::usage(format!("Unknown option {arg}. See depotpipe --help."))),
            _ => words.push(arg.clone()),
        }
    }
    let mut words = words.into_iter();
    o.command = words.next().ok_or_else(|| Report::usage("Which command? See depotpipe --help."))?;
    o.game = words.next();
    let needs_game = match o.command.as_str() {
        "check" | "test" | "upload" => true,
        "list" | "install" | "help" | "version" => false,
        other => return Err(Report::usage(format!("Unknown command {other}. See depotpipe --help."))),
    };
    if needs_game && o.game.is_none() {
        return Err(Report::usage(format!("Which game? For example: depotpipe {} \"My Game\"", o.command)));
    }
    if words.next().is_some() || (!needs_game && o.game.is_some()) {
        return Err(Report::usage("Too many words. Put a game name with spaces in quotes."));
    }
    if o.command != "upload" && (o.yes || o.note.is_some() || o.branch.is_some()) {
        return Err(Report::usage("--yes, --note and --branch only work with upload."));
    }
    Ok(o)
}

fn find<'a>(games: &'a [Game], wanted: &str) -> Result<&'a Game, Report> {
    let wanted = wanted.trim().to_lowercase();
    let by = |same: &dyn Fn(&Game) -> bool| games.iter().filter(|g| same(g)).collect::<Vec<_>>();
    // An unfinished game has no name or ID yet, so an empty word would match it.
    if wanted.is_empty() {
        return Err(Report::usage("Which game? See depotpipe list."));
    }
    let mut hits = by(&|g| g.app_id.trim() == wanted);
    if hits.is_empty() {
        hits = by(&|g| g.name.trim().to_lowercase() == wanted);
    }
    match hits[..] {
        [game] => Ok(game),
        [] => Err(Report::usage(format!("There is no game called \"{wanted}\". See depotpipe list."))),
        _ => Err(Report::usage(format!("More than one game matches \"{wanted}\". Use the App ID, or rename one in the window."))),
    }
}

fn describe(game: &Game) -> Value {
    let depots: Vec<Value> = game
        .depots
        .iter()
        .map(|d| json!({ "id": d.id.trim(), "name": d.name.trim(), "folder": d.path.trim(), "skip": d.exclusion_list().collect::<Vec<_>>() }))
        .collect();
    json!({ "name": game.name.trim(), "app_id": game.app_id.trim(), "note": game.description.trim(), "saved_branch": game.branch.trim(), "depots": depots })
}

fn summary(game: &Game) -> String {
    let id = if game.app_id.trim().is_empty() { "no App ID yet" } else { game.app_id.trim() };
    let mut out = format!("{} ({id})", game.name.trim());
    for (i, depot) in game.depots.iter().enumerate() {
        let folder = if depot.path.trim().is_empty() { "no folder yet" } else { depot.path.trim() };
        out += &format!("\n  {}: {folder}", depot.label(i));
    }
    out
}

fn execute(o: &Options) -> Result<Report, Report> {
    let data_dir = job::data_dir().map_err(Report::failed)?;
    let config = job::config_file().and_then(|file| Config::load(&file)).map_err(Report::failed)?;
    if o.command == "list" {
        let text = match config.games.is_empty() {
            true => "No games yet. Open DepotPipe and add one.".into(),
            false => config.games.iter().map(summary).collect::<Vec<_>>().join("\n"),
        };
        let games: Vec<Value> = config.games.iter().map(describe).collect();
        return Ok(Report::new(0, "ok", text).with(json!({ "games": games })));
    }
    if o.command == "install" {
        return install(&config, &data_dir, o.json);
    }

    let mut game = find(&config.games, o.game.as_deref().unwrap_or_default())?.clone();
    let saved_branch = std::mem::take(&mut game.branch);
    game.branch = o.branch.clone().unwrap_or_default().trim().into();
    if let Some(text) = &o.note {
        game.description = text.clone();
    }
    let mut problems = game.problems();
    problems.splice(0..0, job::setup_problem(&config, &data_dir).map(String::from));
    if !problems.is_empty() {
        return Err(Report::new(3, "problems", problems.join("\n")).with(json!({ "problems": problems })));
    }
    match o.command.as_str() {
        "check" => return Ok(Report::new(0, "ok", format!("{}\nEverything is ready for a test or an upload.", summary(&game)))),
        "upload" if !o.yes => {
            let live = match game.branch.as_str() {
                "" => "It will not be set live on any branch.".into(),
                branch => format!("It will be set live on the beta branch \"{branch}\"."),
            };
            let text = format!("{}\n  Build note: {}\n{live}\nNothing was uploaded. Add --yes to upload.", summary(&game), game.description.trim());
            return Err(Report::new(2, "needs_yes", text));
        }
        _ => {}
    }

    let preview = o.command == "test";
    let _lock = job::lock(&data_dir).map_err(Report::failed)?;
    let args = job::prepare(&config, &data_dir, &game, preview).map_err(Report::failed)?;
    if !preview && game.branch.is_empty() && !saved_branch.trim().is_empty() {
        note(&format!("The saved branch \"{}\" is not used here. Add --branch to set the build live.", saved_branch.trim()));
    }
    let (tx, rx) = channel();
    let run = Run::start(&job::exe(&config, &data_dir), &args, true, tx).map_err(Report::failed)?;
    match follow(&run, &rx, o.json)? {
        Outcome::Uploaded { build_id } => {
            let url = job::builds_url(&game);
            Ok(Report::new(0, "uploaded", format!("Uploaded. Build ID {build_id}\n{url}"))
                .with(json!({ "build_id": build_id, "builds_page": url, "branch": game.branch })))
        }
        Outcome::Previewed => Ok(Report::new(0, "tested", "Test passed. Nothing was uploaded.")),
        other => Err(ended(other)),
    }
}

fn install(config: &Config, data_dir: &Path, json: bool) -> Result<Report, Report> {
    if let Some(why) = steamcmd::missing_requirement() {
        return Err(Report::new(3, "problems", why).with(json!({ "problems": [why] })));
    }
    let _lock = job::lock(data_dir).map_err(Report::failed)?;
    let (tx, rx) = channel();
    let mut exe = job::exe(config, data_dir);
    if !exe.is_file() {
        if config.steamcmd.is_some() {
            return Err(Report::new(3, "problems", format!("{} is gone. Choose SteamCMD again in the settings.", exe.display())));
        }
        steamcmd::install(data_dir.join("steamcmd"), tx.clone());
        exe = loop {
            match rx.recv() {
                Ok(Event::Log(level, line)) => log(level, &line, json),
                Ok(Event::Unpacked(result)) => break result.map_err(|e| Report::new(1, "failed", e))?,
                Ok(_) => {}
                Err(e) => return Err(Report::failed(e.into())),
            }
        };
    }
    let run = Run::start(&exe, &["+quit".into()], false, tx).map_err(Report::failed)?;
    match follow(&run, &rx, json)? {
        Outcome::Done => Ok(Report::new(0, "ok", "SteamCMD is ready and up to date.").with(json!({ "steamcmd": exe }))),
        other => Err(ended(other)),
    }
}

fn ended(outcome: Outcome) -> Report {
    match outcome {
        Outcome::Failed(why) => Report::new(1, "failed", why),
        other => Report::new(1, "failed", format!("SteamCMD stopped early ({other:?}).")),
    }
}

fn log(level: Level, line: &str, json: bool) {
    let line = match level {
        Level::Ask => format!(">>> {line}"),
        _ => line.to_string(),
    };
    if json { note(&line) } else { say(&line) }
}

/// Shows the log until SteamCMD ends. A question from Steam ends the run, because nobody can answer it here.
fn follow(run: &Run, rx: &Receiver<Event>, json: bool) -> Result<Outcome, Report> {
    let mut wants_login = false;
    loop {
        match rx.recv() {
            Ok(Event::Log(level, line)) => log(level, &line, json),
            Ok(Event::Prompt(_)) => {
                wants_login = true;
                run.cancel();
            }
            Ok(Event::ConfirmOnPhone) => note(">>> Confirm the login in your Steam Mobile app."),
            Ok(Event::Finished(_)) if wants_login => return Err(Report::new(4, "login_needed", LOGIN)),
            Ok(Event::Finished(outcome)) => return Ok(outcome),
            Ok(_) => {}
            Err(e) => return Err(Report::failed(e.into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(line: &[&str]) -> Result<Options, Report> {
        parse(&line.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn reads_options_in_any_order() {
        let o = parsed(&["--json", "upload", "--note=v1 = final", "My Game", "--branch", "beta", "--yes"]).unwrap();
        assert_eq!((o.command.as_str(), o.game.as_deref()), ("upload", Some("My Game")));
        assert_eq!((o.note.as_deref(), o.branch.as_deref()), (Some("v1 = final"), Some("beta")));
        assert!(o.yes && o.json);
        assert_eq!(parsed(&["upload", "--help"]).unwrap().command, "help");
    }

    #[test]
    fn refuses_mistakes() {
        for line in [
            &["upload"][..],
            &["upload", "My", "Game", "--yes"],
            &["upload", "x", "--note", "--yes"],
            &["upload", "x", "--yes=no"],
            &["upload", "x", "--Yes"],
            &["test", "x", "--yes"],
            &["list", "x"],
            &["delete", "x"],
            &["--json"],
        ] {
            assert_eq!(parsed(line).unwrap_err().code, 2, "{line:?}");
        }
    }

    #[test]
    fn finds_games_by_name_or_id() {
        let game = |name: &str, id: &str| Game { name: name.into(), app_id: id.into(), ..Default::default() };
        let games = [game("Şah Mat", "10"), game("Twin", "20"), game("twin ", "30"), game("40", "50"), game("x", "40"), game("", "")];
        assert_eq!(find(&games, "şah mat").unwrap().app_id, "10");
        assert_eq!(find(&games, "30").unwrap().name, "twin ");
        assert_eq!(find(&games, "40").unwrap().name, "x");
        assert!(find(&games, "twin").is_err() && find(&games, "nope").is_err() && find(&games, "").is_err());
    }
}
