//! `salir -- COMMAND`: the command run, the first address it prints opened, and the command ended
//! with salir.
//!
//! It's a process group of its own (a shell's, npm's children too), ended by a process of salir's
//! that waits for salir's end on a pipe: salir closing, a signal, a crash, SIGKILL. (Not a process
//! of CEF's: that pipe isn't theirs, close-on-exec.) SIGTERM, then SIGKILL 3 s on.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, ExitCode, Stdio};
use std::sync::mpsc;

/// The address the command printed, its output passed on as it comes (its stdout to salir's, or to
/// stderr with --control: that's salir's to the app). Err: it ended first, or didn't start.
pub fn run(command: &[String], env: Vec<(OsString, OsString)>, control: bool) -> Result<String, ExitCode> {
    use std::os::unix::process::CommandExt;
    let mut child = match Command::new(&command[0]).args(&command[1..]).env_clear().envs(env).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0).spawn() {
        Ok(child) => child,
        Err(e) => {
            eprintln!("salir: {}: {e}", command[0]);
            return Err(ExitCode::from(127));
        }
    };
    guard(child.id() as libc::pid_t);
    let (tx, rx) = mpsc::channel();
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let tx2 = tx.clone();
    std::thread::spawn(move || pass_on(stdout, !control, tx2));
    std::thread::spawn(move || pass_on(stderr, false, tx));
    // (Both ended without one: the command has, or closed them.)
    match rx.recv() {
        Ok(url) => {
            // Its end noted while salir goes on (its window left as it is: what the page says).
            let name = command[0].clone();
            std::thread::spawn(move || {
                if let Ok(status) = child.wait() {
                    eprintln!("salir: {name} ended ({status})");
                }
            });
            Ok(url)
        }
        Err(_) => {
            let status = child.wait();
            eprintln!("salir: the command ended without an http:// address{}", status.as_ref().map(|s| format!(" ({s})")).unwrap_or_default());
            Err(ExitCode::from(status.ok().and_then(|s| s.code()).filter(|&c| c != 0).unwrap_or(1) as u8))
        }
    }
}

// Its lines passed on, and the first address in them sent (once).
fn pass_on(from: impl Read, stdout: bool, tx: mpsc::Sender<String>) {
    let mut from = BufReader::new(from);
    let mut tx = Some(tx);
    let mut line = Vec::new();
    while from.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
        let _ = if stdout { std::io::stdout().lock().write_all(&line) } else { std::io::stderr().lock().write_all(&line) };
        if tx.is_some() {
            if let Some(url) = address(&String::from_utf8_lossy(&line)) {
                let _ = tx.take().unwrap().send(url);
            }
        }
        line.clear();
    }
}

/// The first http(s) address in a line of a server's: its colours left out (vite's port is bold),
/// "all addresses" (0.0.0.0, [::]) as this machine's, Chromium not going to those.
pub fn address(line: &str) -> Option<String> {
    let mut plain = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.next_if_eq(&'[').is_some() {
                while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {}
            }
            continue;
        }
        plain.push(c);
    }
    let start = [plain.find("http://"), plain.find("https://")].into_iter().flatten().min()?;
    let url: String = plain[start..].chars().take_while(|c| !c.is_whitespace() && !"'\"<>`".contains(*c)).collect();
    let url = url.trim_end_matches(['.', ',', ';', ':', ')', ']', '}', '!', '?']);
    let (scheme, rest) = url.split_once("://")?;
    if rest.is_empty() {
        return None;
    }
    let rest = rest.strip_prefix("0.0.0.0").or_else(|| rest.strip_prefix("[::]")).map(|r| format!("localhost{r}")).unwrap_or_else(|| rest.to_owned());
    Some(format!("{scheme}://{rest}"))
}

// A process (forked: no threads yet, it does only what's safe after a fork) that waits for salir's
// end, then ends the group.
fn guard(group: libc::pid_t) {
    let mut fds = [0; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return;
    }
    match unsafe { libc::fork() } {
        0 => unsafe {
            libc::close(fds[1]);
            // (A terminal's ^C and hangup are salir's to take: this one waits for it to end.)
            for sig in [libc::SIGINT, libc::SIGHUP, libc::SIGTERM, libc::SIGQUIT, libc::SIGTSTP] {
                libc::signal(sig, libc::SIG_IGN);
            }
            libc::prctl(libc::PR_SET_NAME, c"salir-command".as_ptr());
            let mut byte = 0u8;
            while libc::read(fds[0], (&raw mut byte).cast(), 1) != 0 {}
            if libc::kill(-group, libc::SIGTERM) == 0 {
                for _ in 0..30 {
                    libc::usleep(100_000);
                    if libc::kill(-group, 0) != 0 {
                        libc::_exit(0);
                    }
                }
                libc::kill(-group, libc::SIGKILL);
            }
            libc::_exit(0);
        },
        -1 => unsafe {
            libc::close(fds[0]);
            libc::close(fds[1]);
        },
        _ => unsafe {
            // (Its end kept open as long as salir is: never written to.)
            libc::close(fds[0]);
        },
    }
}

#[cfg(test)]
mod tests {
    use super::address;

    #[test]
    fn addresses() {
        assert_eq!(address("Server running at http://localhost:3000/").as_deref(), Some("http://localhost:3000/"));
        assert_eq!(address("  \x1b[32m➜\x1b[39m  \x1b[1mLocal\x1b[22m:   \x1b[36mhttp://localhost:\x1b[1m5173\x1b[22m/\x1b[39m").as_deref(), Some("http://localhost:5173/"));
        assert_eq!(address("Serving HTTP on 0.0.0.0 port 8000 (http://0.0.0.0:8000/) ...").as_deref(), Some("http://localhost:8000/"));
        assert_eq!(address("listening on https://[::]:8443.").as_deref(), Some("https://localhost:8443"));
        assert_eq!(address("see 'http://127.0.0.1:8080/app'").as_deref(), Some("http://127.0.0.1:8080/app"));
        assert_eq!(address("no address, http:// alone"), None);
        assert_eq!(address("compiled in 3 ms"), None);
    }
}
