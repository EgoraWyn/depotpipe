//! Windows terminals do not wait for window programs or show their output. This
//! small console program starts DepotPipe.exe next to it and passes everything on.
//! It has no logic of its own, so it keeps working when DepotPipe updates itself.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio, exit};

/// Whole lines, because Windows terminals refuse half a letter.
fn forward(from: impl Read, mut to: impl Write) {
    let mut from = BufReader::new(from);
    let mut line = Vec::new();
    while from.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
        let _ = to.write_all(String::from_utf8_lossy(&line).as_bytes()).and_then(|()| to.flush());
        line.clear();
    }
}

fn main() {
    let mut args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.is_empty() {
        args.push("--help".into());
    }
    let program = std::env::current_exe().unwrap_or_default().with_file_name(format!("depotpipe{}", std::env::consts::EXE_SUFFIX));
    let child = Command::new(&program)
        .args(args)
        .env("DEPOTPIPE_CLI", "1")
        // Never written to. It closes when this program is stopped, and DepotPipe then stops as well.
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(e) => {
            eprintln!("Could not start {}: {e}. Keep both programs in the same folder.", program.display());
            exit(1);
        }
    };
    let input = child.stdin.take();
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let errors = std::thread::spawn(move || forward(err.expect("piped"), std::io::stderr()));
    forward(out.expect("piped"), std::io::stdout());
    let _ = errors.join();
    let code = child.wait().ok().and_then(|status| status.code()).unwrap_or(1);
    drop(input);
    exit(code);
}
