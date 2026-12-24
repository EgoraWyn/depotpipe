//! Installs SteamCMD and runs it inside a pseudo terminal.
//!
//! The terminal matters: SteamCMD then asks for the password and Steam Guard
//! code itself, so neither ever appears in the process list.

use anyhow::{Context, Result, bail};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Prompt {
    Password,
    EmailCode,
    AppCode,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Level {
    Info,
    Good,
    Bad,
    Warn,
    /// Steam is waiting for the user.
    Ask,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Done,
    Uploaded { build_id: String },
    Previewed,
    Cancelled,
    Failed(String),
}

#[derive(Debug)]
pub enum Event {
    Log(Level, String),
    Prompt(Prompt),
    /// Steam is waiting for a tap in the mobile app.
    ConfirmOnPhone,
    /// The download finished and SteamCMD can be started.
    Unpacked(Result<PathBuf, String>),
    Finished(Outcome),
    Update(crate::update::Event),
}

pub const EXE_NAME: &str = if cfg!(windows) { "steamcmd.exe" } else { "steamcmd.sh" };

const DOWNLOAD_URL: &str = if cfg!(windows) {
    "https://steamcdn-a.akamaihd.net/client/installer/steamcmd.zip"
} else if cfg!(target_os = "macos") {
    "https://steamcdn-a.akamaihd.net/client/installer/steamcmd_osx.tar.gz"
} else {
    "https://steamcdn-a.akamaihd.net/client/installer/steamcmd_linux.tar.gz"
};

/// Explains a missing system library before SteamCMD fails with a cryptic error.
pub fn missing_requirement() -> Option<&'static str> {
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) && !Path::new("/lib/ld-linux.so.2").exists() {
        return Some("SteamCMD needs 32-bit libraries. Install lib32-gcc-libs (Arch), lib32gcc-s1 (Debian, Ubuntu) or glibc.i686 and libstdc++.i686 (Fedora).");
    }
    None
}

pub fn install(dir: PathBuf, tx: Sender<Event>) {
    std::thread::spawn(move || {
        let _ = tx.send(Event::Log(Level::Info, format!("Downloading SteamCMD from Valve to {}", dir.display())));
        let result = download(&dir).map_err(|e| format!("Could not install SteamCMD: {e:#}"));
        let _ = tx.send(Event::Unpacked(result));
    });
}

/// Deletes DepotPipe's own SteamCMD folder. Never called for a copy the user picked.
pub fn remove(dir: &Path) -> Result<()> {
    if !dir.join(EXE_NAME).is_file() {
        bail!("{} does not contain SteamCMD", dir.display());
    }
    std::fs::remove_dir_all(dir).with_context(|| format!("Could not delete {}", dir.display()))
}

fn download(dir: &Path) -> Result<PathBuf> {
    let bytes = ureq::get(DOWNLOAD_URL).call()?.body_mut().read_to_vec()?;
    std::fs::create_dir_all(dir)?;
    unpack(&bytes, dir)?;
    let exe = dir.join(EXE_NAME);
    if !exe.is_file() {
        bail!("the download did not contain {EXE_NAME}");
    }
    Ok(exe)
}

fn unpack(bytes: &[u8], dir: &Path) -> Result<()> {
    if DOWNLOAD_URL.ends_with(".zip") {
        zip::ZipArchive::new(std::io::Cursor::new(bytes))?.extract(dir)?;
    } else {
        tar::Archive::new(flate2::read::GzDecoder::new(bytes)).unpack(dir)?;
    }
    Ok(())
}

#[derive(Debug, PartialEq)]
enum Item {
    Line(String),
    Prompt(Prompt),
    ConfirmOnPhone,
    CursorQuery,
}

#[derive(Default)]
enum Escape {
    #[default]
    None,
    Start,
    Csi(Vec<u8>),
    Osc,
}

/// Turns raw terminal output into plain lines and spots unfinished prompt lines.
#[derive(Default)]
struct Screen {
    line: Vec<u8>,
    /// The unfinished line already led to a phone notice.
    asked: bool,
    escape: Escape,
}

impl Screen {
    fn feed(&mut self, bytes: &[u8]) -> Vec<Item> {
        let mut out = Vec::new();
        for &b in bytes {
            match &mut self.escape {
                Escape::Start => {
                    self.escape = match b {
                        b'[' => Escape::Csi(Vec::new()),
                        b']' => Escape::Osc,
                        _ => Escape::None,
                    }
                }
                Escape::Csi(params) => {
                    if (0x40..=0x7e).contains(&b) {
                        // The Windows console moves the cursor instead of sending newlines.
                        if b == b'H' {
                            self.flush(&mut out);
                        } else if b == b'n' && params == b"6" {
                            out.push(Item::CursorQuery);
                        }
                        self.escape = Escape::None;
                    } else {
                        params.push(b);
                    }
                }
                Escape::Osc => {
                    if b == 0x07 {
                        self.escape = Escape::None;
                    } else if b == 0x1b {
                        self.escape = Escape::Start;
                    }
                }
                Escape::None => match b {
                    0x1b => self.escape = Escape::Start,
                    b'\n' | b'\r' => self.flush(&mut out),
                    b if b >= 0x20 || b == b'\t' => self.line.push(b),
                    _ => {}
                },
            }
        }
        let tail = String::from_utf8_lossy(&self.line).trim().to_ascii_lowercase();
        let prompt = if tail.ends_with("two-factor code:") {
            Some(Prompt::AppCode)
        } else if tail.ends_with("steam guard code:") {
            Some(Prompt::EmailCode)
        } else if tail.ends_with("password:") {
            Some(Prompt::Password)
        } else {
            None
        };
        if let Some(prompt) = prompt {
            self.line.clear();
            out.push(Item::Prompt(prompt));
        } else if wants_phone(&tail) && !self.asked {
            // Steam prints "Waiting for confirmation..." and ends the line only afterwards.
            self.asked = true;
            out.push(Item::ConfirmOnPhone);
        }
        out
    }

    fn flush(&mut self, out: &mut Vec<Item>) {
        let line = String::from_utf8_lossy(&self.line).trim().to_string();
        self.line.clear();
        self.asked = false;
        if !line.is_empty() {
            if wants_phone(&line.to_ascii_lowercase()) {
                out.push(Item::ConfirmOnPhone);
            }
            out.push(Item::Line(line));
        }
    }
}

/// Expects lower case. A finished "...OK" line means the user already confirmed.
fn wants_phone(line: &str) -> bool {
    (line.contains("confirm the login") || line.contains("waiting for confirmation")) && !line.ends_with("ok")
}

/// Follows the log and decides how the run ended.
#[derive(Default)]
struct Verdict {
    success: Option<Outcome>,
    error: Option<String>,
}

impl Verdict {
    fn see(&mut self, line: &str) -> Level {
        let lower = line.to_ascii_lowercase();
        if lower.contains("successfully finished appid") {
            self.success = Some(match lower.split("buildid ").nth(1) {
                Some(rest) => Outcome::Uploaded {
                    build_id: rest.chars().take_while(char::is_ascii_digit).collect(),
                },
                None => Outcome::Previewed,
            });
            Level::Good
        } else if line.contains("ERROR") || line.contains("FAILED") || lower.contains("code mismatch") {
            self.error = Some(explain(line));
            Level::Bad
        } else if wants_phone(&lower) {
            Level::Ask
        } else if lower.contains("warning") {
            Level::Warn
        } else if lower.starts_with("logging in") && lower.ends_with("ok") {
            Level::Good
        } else {
            Level::Info
        }
    }

    fn finish(self, is_build: bool, exit_code: u32) -> Outcome {
        match (is_build, self.success, self.error) {
            (true, Some(success), _) => success,
            // A clean exit code alone does not prove that a build was made.
            (true, None, Some(error)) => Outcome::Failed(error),
            (true, None, None) => {
                Outcome::Failed(format!("SteamCMD stopped without finishing the build (exit code {exit_code})."))
            }
            // SteamCMD for Windows exits with 7 right after updating itself.
            (false, _, _) if exit_code == 0 || exit_code == 7 => Outcome::Done,
            (false, _, error) => {
                Outcome::Failed(error.unwrap_or_else(|| format!("SteamCMD failed with exit code {exit_code}.")))
            }
        }
    }
}

fn explain(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    if lower.contains("invalid password") {
        "Steam rejected the username or password.".into()
    } else if lower.contains("rate limit") {
        "Too many login attempts. Steam usually lifts this after a while, so wait before trying again.".into()
    } else if lower.contains("code mismatch") {
        "The Steam Guard code was wrong or expired.".into()
    } else if lower.contains("failed to commit build") {
        // Steam gives no clearer reason when the branch name is wrong.
        "Steam did not accept the build. If you entered a beta branch, check that it exists in Steamworks and is spelled the same.".into()
    } else {
        line.to_string()
    }
}

pub struct Run {
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    secrets: Arc<Mutex<Vec<String>>>,
    cancelled: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    pid: Option<u32>,
}

impl Run {
    /// Starts SteamCMD. `is_build` decides what counts as success.
    pub fn start(exe: &Path, args: &[String], is_build: bool, tx: Sender<Event>) -> Result<Run> {
        // Wide enough that the Windows console does not wrap long paths.
        let size = PtySize { rows: 50, cols: 1000, pixel_width: 0, pixel_height: 0 };
        let pair = native_pty_system().openpty(size).context("Could not open a terminal")?;
        let mut cmd = CommandBuilder::new(exe);
        cmd.args(args);
        if let Some(dir) = exe.parent() {
            cmd.cwd(dir);
        }
        let mut child = pair
            .slave
            .spawn_command(cmd)
            .with_context(|| format!("Could not start {}", exe.display()))?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader()?;
        let run = Run {
            writer: Arc::new(Mutex::new(pair.master.take_writer()?)),
            secrets: Arc::default(),
            cancelled: Arc::default(),
            done: Arc::default(),
            pid: child.process_id(),
        };

        let verdict = Arc::new(Mutex::new(Verdict::default()));
        let (eof_tx, eof_rx) = channel::<()>();
        {
            let (tx, verdict) = (tx.clone(), verdict.clone());
            let (writer, secrets) = (run.writer.clone(), run.secrets.clone());
            std::thread::spawn(move || {
                let _eof = eof_tx;
                let mut screen = Screen::default();
                let mut buf = [0u8; 8192];
                while let Ok(n) = reader.read(&mut buf) {
                    // The trailing newline on EOF flushes an unfinished last line.
                    let items = if n == 0 { screen.feed(b"\n") } else { screen.feed(&buf[..n]) };
                    for item in items {
                        match item {
                            Item::CursorQuery => {
                                let _ = writer.lock().unwrap().write_all(b"\x1b[1;1R");
                            }
                            Item::ConfirmOnPhone => {
                                let _ = tx.send(Event::ConfirmOnPhone);
                            }
                            Item::Prompt(prompt) => {
                                let _ = tx.send(Event::Prompt(prompt));
                            }
                            Item::Line(line) => {
                                let line = redact(line, &secrets.lock().unwrap());
                                let level = verdict.lock().unwrap().see(&line);
                                let _ = tx.send(Event::Log(level, line));
                            }
                        }
                    }
                    if n == 0 {
                        break;
                    }
                }
            });
        }

        let (cancelled, done, master) = (run.cancelled.clone(), run.done.clone(), pair.master);
        std::thread::spawn(move || {
            let status = child.wait();
            done.store(true, Ordering::SeqCst);
            // Windows only ends the output once the console is closed.
            drop(master);
            // A leftover helper process can hold the terminal open, so do not wait forever.
            let _ = eof_rx.recv_timeout(Duration::from_secs(3));
            let outcome = if cancelled.load(Ordering::SeqCst) {
                Outcome::Cancelled
            } else {
                match status {
                    Ok(status) => std::mem::take(&mut *verdict.lock().unwrap()).finish(is_build, status.exit_code()),
                    Err(e) => Outcome::Failed(format!("Lost track of SteamCMD: {e}")),
                }
            };
            let _ = tx.send(Event::Finished(outcome));
        });
        Ok(run)
    }

    /// Answers a password or Steam Guard prompt and hides the answer from the log.
    pub fn answer(&self, text: &str) -> Result<()> {
        if !text.is_empty() {
            self.secrets.lock().unwrap().push(text.to_string());
        }
        let mut writer = self.writer.lock().unwrap();
        writer.write_all(text.as_bytes())?;
        writer.write_all(if cfg!(windows) { b"\r\n" } else { b"\n" })?;
        writer.flush()?;
        Ok(())
    }

    /// Stops SteamCMD together with the processes its launcher script started.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        let Some(pid) = self.pid else { return };
        if self.done.load(Ordering::SeqCst) {
            return;
        }
        #[cfg(unix)]
        {
            // The terminal made the child a session leader, so its group is ours alone.
            let group = -(pid as i32);
            unsafe { libc::kill(group, libc::SIGTERM) };
            let done = self.done.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(3));
                if !done.load(Ordering::SeqCst) {
                    unsafe { libc::kill(group, libc::SIGKILL) };
                }
            });
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let _ = std::process::Command::new("taskkill")
                .args(["/T", "/F", "/PID", &pid.to_string()])
                .creation_flags(CREATE_NO_WINDOW)
                // Its messages would end up in the middle of our own output.
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
        }
    }
}

fn redact(mut line: String, secrets: &[String]) -> String {
    for secret in secrets {
        line = line.replace(secret.as_str(), "********");
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_and_colours_split_across_reads() {
        let mut s = Screen::default();
        assert_eq!(
            s.feed(b"\x1b[0m\x1b[1mCached credentials not found.\r\n\x1b[0m\r\npass"),
            [Item::Line("Cached credentials not found.".into())]
        );
        assert_eq!(s.feed(b"word: \x1b["), [Item::Prompt(Prompt::Password)]);
        assert_eq!(s.feed(b"0m\r\nSteam Guard code:"), [Item::Prompt(Prompt::EmailCode)]);
        assert_eq!(s.feed(b"\nTwo-factor code: "), [Item::Prompt(Prompt::AppCode)]);
        assert_eq!(s.feed(b"\x1b[6n"), [Item::CursorQuery]);
    }

    #[test]
    fn remove_deletes_only_a_steamcmd_folder() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("steamcmd");
        std::fs::create_dir_all(dir.join("linux32")).unwrap();
        std::fs::write(root.path().join("keep.txt"), "x").unwrap();
        assert!(remove(&dir).is_err());
        assert!(dir.exists());
        std::fs::write(dir.join(EXE_NAME), "x").unwrap();
        remove(&dir).unwrap();
        assert!(!dir.exists() && root.path().join("keep.txt").exists());
    }

    #[test]
    fn phone_confirmation_is_noticed_before_the_line_ends() {
        let mut s = Screen::default();
        assert_eq!(s.feed(b"Waiting for confirmation..."), [Item::ConfirmOnPhone]);
        assert_eq!(s.feed(b"."), []);
        assert_eq!(s.feed(b"OK\n"), [Item::Line("Waiting for confirmation....OK".into())]);
    }

    #[test]
    fn line_colours() {
        let level = |line| Verdict::default().see(line);
        assert_eq!(level("Please confirm the login in the Steam Mobile app on your phone."), Level::Ask);
        assert_eq!(level("Waiting for confirmation...OK"), Level::Info);
        assert_eq!(level("Warning! Application info is very large"), Level::Warn);
        assert_eq!(level("ERROR! Not logged on"), Level::Bad);
        assert_eq!(level("Successfully finished AppID 480 build preview."), Level::Good);
        assert_eq!(level("Building depot 481..."), Level::Info);
    }

    #[test]
    fn verdicts() {
        let judge = |lines: &[&str], build, code| {
            let mut v = Verdict::default();
            lines.iter().for_each(|l| {
                v.see(l);
            });
            v.finish(build, code)
        };
        assert_eq!(
            judge(&["[2026-01-02 03:04:05]: Successfully finished AppID 480 build (BuildID 1234567)."], true, 0),
            Outcome::Uploaded { build_id: "1234567".into() }
        );
        assert_eq!(judge(&["Successfully finished AppID 480 build preview."], true, 0), Outcome::Previewed);
        assert!(matches!(judge(&[], true, 0), Outcome::Failed(_)));
        assert_eq!(
            judge(&["Logging in user 'x' [U:1:0] to Steam Public...ERROR (Invalid Password)"], true, 5),
            Outcome::Failed("Steam rejected the username or password.".into())
        );
        let commit = judge(&["ERROR! Failed to commit build for AppID 480 : Failure"], true, 6);
        assert!(matches!(commit, Outcome::Failed(why) if why.contains("beta branch")));
        assert_eq!(judge(&[], false, 0), Outcome::Done);
        assert!(matches!(judge(&[], false, 1), Outcome::Failed(_)));
    }

    #[cfg(unix)]
    mod fake {
        use super::*;
        use std::os::unix::fs::PermissionsExt;
        use std::sync::mpsc::Receiver;

        fn script(dir: &Path, body: &str) -> PathBuf {
            let exe = dir.join("steam cmd.sh");
            std::fs::write(&exe, format!("#!/usr/bin/env bash\n{body}\n")).unwrap();
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
            exe
        }

        fn next(rx: &Receiver<Event>) -> Event {
            rx.recv_timeout(Duration::from_secs(10)).expect("no event in time")
        }

        #[test]
        fn full_login_and_upload_without_leaking_the_password() {
            let dir = tempfile::tempdir().unwrap();
            let exe = script(
                dir.path(),
                r#"echo "args: $*"
printf 'password: '; read -r p; [ "$p" = hunter2 ] || { echo "ERROR (Invalid Password)"; exit 5; }
printf 'Two-factor code:'; read -r c; echo "code was $c"
echo "Successfully finished AppID 480 build (BuildID 77).""#,
            );
            let (tx, rx) = channel();
            let args = ["+login", "me", "+run_app_build", "/a b/app.vdf"].map(String::from);
            let run = Run::start(&exe, &args, true, tx).unwrap();
            let mut log = String::new();
            loop {
                match next(&rx) {
                    Event::Log(_, line) => log += &format!("{line}\n"),
                    Event::Prompt(Prompt::Password) => run.answer("hunter2").unwrap(),
                    Event::Prompt(_) => run.answer("ABCDE").unwrap(),
                    Event::Finished(outcome) => {
                        assert_eq!(outcome, Outcome::Uploaded { build_id: "77".into() }, "{log}");
                        break;
                    }
                    other => panic!("{other:?}"),
                }
            }
            assert!(log.contains("args: +login me +run_app_build /a b/app.vdf"), "{log}");
            assert!(!log.contains("hunter2") && !log.contains("ABCDE"), "{log}");
        }

        #[test]
        fn cancel_also_stops_grandchildren() {
            let dir = tempfile::tempdir().unwrap();
            let exe = script(dir.path(), "sleep 60 &\necho \"pid $!\"\nwait");
            let (tx, rx) = channel();
            let run = Run::start(&exe, &[], true, tx).unwrap();
            let Event::Log(_, line) = next(&rx) else { panic!() };
            let pid: i32 = line.strip_prefix("pid ").unwrap().parse().unwrap();
            run.cancel();
            assert!(matches!(next(&rx), Event::Finished(Outcome::Cancelled)));
            std::thread::sleep(Duration::from_millis(300));
            let state = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
            assert!(state.is_empty() || state.contains(") Z "), "still running: {state}");
        }
    }
}
