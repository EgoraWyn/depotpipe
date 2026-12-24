//! Runs the real program from a terminal's point of view, with a stand-in for SteamCMD.

use std::process::{Command, Output};

const APP: &str = env!("CARGO_BIN_EXE_depotpipe");
/// The small Windows helper. It works the same everywhere, so it is tested everywhere.
const HELPER: &str = env!("CARGO_BIN_EXE_depotpipe-cli");

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn code(output: &Output) -> i32 {
    output.status.code().unwrap_or(-1)
}

#[test]
fn help_version_and_mistakes() {
    for program in [APP, HELPER] {
        let run = |args: &[&str]| Command::new(program).args(args).output().unwrap();
        let help = run(&["--help"]);
        assert_eq!(code(&help), 0);
        assert!(text(&help.stdout).contains("upload <game> --yes"));
        assert_eq!(text(&run(&["--version"]).stdout).trim(), concat!("DepotPipe ", env!("CARGO_PKG_VERSION")));
        let wrong = run(&["uplod", "x"]);
        assert_eq!(code(&wrong), 2);
        assert!(wrong.stdout.is_empty() && text(&wrong.stderr).contains("Unknown command uplod"));
    }
    assert!(text(&Command::new(HELPER).output().unwrap().stdout).contains("Usage:"));
}

#[cfg(unix)]
mod with_fake_steamcmd {
    use super::*;
    use serde_json::{Value, json};
    use std::io::{BufRead, BufReader};
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    struct Home {
        dir: tempfile::TempDir,
    }

    impl Home {
        /// `body` is what SteamCMD does. $4 is the build script.
        fn new(body: &str) -> Home {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            std::fs::create_dir_all(root.join("my build")).unwrap();
            std::fs::write(root.join("my build/game.bin"), "x").unwrap();
            let exe = root.join("steamcmd.sh");
            std::fs::write(&exe, format!("#!/usr/bin/env bash\necho ran >> '{}/runs'\n{body}\n", root.display())).unwrap();
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
            let depot = |id: &str, folder: &str| json!({ "name": "Linux", "id": id, "path": root.join(folder), "exclusions": "*.pdb" });
            let config = json!({ "username": "tester", "steamcmd": exe, "games": [
                { "name": "Şah Mat", "app_id": "480", "description": "saved note", "branch": "saved", "depots": [depot("481", "my build")] },
                { "name": "Broken", "app_id": "490", "depots": [depot("491", "nowhere")] },
            ]});
            for folder in [".config", "Library/Application Support"] {
                let folder = root.join(folder).join("depotpipe");
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::write(folder.join("config.json"), config.to_string()).unwrap();
            }
            Home { dir }
        }

        fn command(&self, program: &str, args: &[&str]) -> Command {
            let mut command = Command::new(program);
            // No display on purpose: commands must work on a server.
            for name in ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "DISPLAY", "WAYLAND_DISPLAY"] {
                command.env_remove(name);
            }
            command.env("HOME", self.dir.path()).args(args);
            command
        }

        fn run(&self, args: &[&str]) -> Output {
            self.command(APP, args).output().unwrap()
        }

        fn json(&self, args: &[&str]) -> (i32, Value) {
            let output = self.run(args);
            (code(&output), serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {}", text(&output.stdout))))
        }

        fn runs(&self) -> usize {
            std::fs::read_to_string(self.dir.path().join("runs")).unwrap_or_default().lines().count()
        }

        fn config(&self) -> Vec<u8> {
            let folder = if cfg!(target_os = "macos") { "Library/Application Support" } else { ".config" };
            std::fs::read(self.dir.path().join(folder).join("depotpipe/config.json")).unwrap()
        }

        fn path(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }
    }

    const BUILD: &str = r#"cat "$4"
if grep -q '"Preview" "1"' "$4"; then echo "Successfully finished AppID 480 build preview."
else echo "Successfully finished AppID 480 build (BuildID 77)."; fi"#;

    #[test]
    fn list_and_check() {
        let home = Home::new(BUILD);
        let (exit, list) = home.json(&["list", "--json"]);
        assert_eq!((exit, &list["ok"], &list["games"][0]["name"]), (0, &json!(true), &json!("Şah Mat")));
        assert_eq!(list["games"][0]["depots"][0]["skip"], json!(["*.pdb"]));
        assert_eq!(code(&home.run(&["check", "şah mat"])), 0);
        let (exit, check) = home.json(&["check", "Broken", "--json"]);
        assert_eq!((exit, &check["result"]), (3, &json!("problems")));
        assert!(check["problems"][0].as_str().unwrap().contains("does not exist"));
        assert_eq!(code(&home.run(&["upload", "Broken", "--yes"])), 3);
        assert_eq!(home.runs(), 0);
    }

    #[test]
    fn test_uploads_nothing() {
        let home = Home::new(BUILD);
        let before = home.config();
        let output = home.run(&["test", "480"]);
        let log = text(&output.stdout);
        assert_eq!(code(&output), 0, "{log}");
        assert!(log.contains("\"Preview\" \"1\"") && !log.contains("SetLive") && log.contains("Test passed"), "{log}");
        assert_eq!(home.config(), before);
    }

    #[test]
    fn upload_needs_yes_and_ignores_the_saved_branch() {
        let home = Home::new(BUILD);
        let (exit, dry) = home.json(&["upload", "480", "--json"]);
        assert_eq!((exit, &dry["result"], home.runs()), (2, &json!("needs_yes"), 0));

        let output = home.run(&["upload", "480", "--yes"]);
        let log = text(&output.stdout);
        assert_eq!(code(&output), 0, "{log}");
        assert!(log.contains("\"Preview\" \"0\"") && log.contains("\"Desc\" \"saved note\"") && !log.contains("SetLive"), "{log}");
        assert!(log.contains("Build ID 77") && text(&output.stderr).contains("\"saved\" is not used"));

        let output = home.run(&["upload", "480", "--yes", "--branch", "beta", "--note", "v2", "--json"]);
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!((&result["build_id"], &result["branch"]), (&json!("77"), &json!("beta")));
        let log = text(&output.stderr);
        assert!(log.contains("\"SetLive\" \"beta\"") && log.contains("\"Desc\" \"v2\""), "{log}");

        assert_eq!(code(&home.run(&["upload", "480", "--yes", "--branch", "default"])), 3);
        assert_eq!(home.runs(), 2);
    }

    #[test]
    fn never_waits_for_a_password() {
        let home = Home::new("printf 'password: '; read -r p; echo \"Successfully finished AppID 480 build (BuildID 1).\"");
        let start = Instant::now();
        let (exit, result) = home.json(&["upload", "480", "--yes", "--json"]);
        assert_eq!((exit, &result["result"], &result["ok"]), (4, &json!("login_needed"), &json!(false)));
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn reports_failures() {
        let home = Home::new("echo 'ERROR! Failed to commit build for AppID 480 : Failure'; exit 6");
        let (exit, result) = home.json(&["upload", "480", "--yes", "--json"]);
        assert_eq!((exit, &result["result"]), (1, &json!("failed")));
        assert!(result["message"].as_str().unwrap().contains("beta branch"));
    }

    /// Stopping the command must stop SteamCMD, and nothing else may start before that.
    #[test]
    fn one_at_a_time_and_stops_together() {
        for program in [APP, HELPER] {
            let home = Home::new("echo \"pid $$\"; sleep 60");
            let mut first = home.command(program, &["test", "480"]).stdout(Stdio::piped()).spawn().unwrap();
            let line = BufReader::new(first.stdout.take().unwrap()).lines().next().unwrap().unwrap();
            let pid = line.strip_prefix("pid ").unwrap().to_string();
            let second = home.run(&["test", "480"]);
            assert_eq!(code(&second), 1);
            assert!(text(&second.stderr).contains("already using SteamCMD"));

            first.kill().unwrap();
            first.wait().unwrap();
            let alive = || {
                let ps = Command::new("ps").args(["-o", "stat=", "-p", &pid]).output().unwrap();
                !matches!(text(&ps.stdout).trim(), "" | "Z" | "Zs" | "Z+" | "Zs+")
            };
            let deadline = Instant::now() + Duration::from_secs(10);
            while alive() {
                assert!(Instant::now() < deadline, "SteamCMD kept running after {program} was stopped");
                std::thread::sleep(Duration::from_millis(50));
            }
            std::fs::write(home.path("steamcmd.sh"), format!("#!/usr/bin/env bash\n{BUILD}\n")).unwrap();
            assert_eq!(code(&home.run(&["test", "480"])), 0);
        }
    }
}
