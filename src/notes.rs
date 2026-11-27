//! Process notes: what a process of salir's is, said by the process itself, for whoever lists
//! processes (phil's System load page). One file a process, `$XDG_RUNTIME_DIR/process-notes/
//! <pid>.json`: {pid, start, by, title, text, pages?}, `start` the process's start time as
//! /proc/<pid>/stat has it (its 22nd field, clock ticks since boot): a reader takes a note only if
//! the process at that pid started then, so a note left by one gone (killed: no time to take it
//! away) never describes another given its pid later. Written whole (a file beside it, renamed).
//!
//! salir's own process notes itself as it starts; each renderer (a page's process: zygote-forked,
//! its command line the zygote's, nothing in it saying what it runs) the pages it runs, as they
//! start and go.

use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// A page's process → salir: its pid (a web view's page, as it starts: the app told, {"process": {pid}}).
pub const PROCESS: &str = "salir-process";

fn dir() -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    Some(PathBuf::from(runtime).join("process-notes"))
}

// This process's start (/proc/self/stat's 22nd field).
fn start() -> Option<u64> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    let rest = &stat[stat.rfind(')')? + 2..];
    rest.split(' ').nth(19)?.parse().ok()
}

/// This process noted: `title`, `text`, and `extra`'s fields.
pub fn note(title: &str, text: &str, extra: Value) {
    let (Some(dir), Some(start)) = (dir(), start()) else { return };
    let pid = std::process::id();
    let mut v = json!({ "pid": pid, "start": start, "by": "salir", "title": title, "text": text });
    if let (Some(o), Value::Object(e)) = (v.as_object_mut(), extra) {
        o.extend(e);
    }
    let _ = std::fs::create_dir_all(&dir);
    let file = dir.join(format!("{pid}.json"));
    let tmp = dir.join(format!(".{pid}.json.tmp"));
    if std::fs::write(&tmp, v.to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, &file);
    }
}

// ---------------------------------------------------------------- a renderer's pages

thread_local! {
    // By browser: its page's address, and whether it's a web view's (else the app's own page).
    static PAGES: RefCell<BTreeMap<i32, (String, bool)>> = const { RefCell::new(BTreeMap::new()) };
}

/// A page started in this (renderer's) process: browser `id`'s main frame at `url`.
pub fn page(id: i32, url: &str, web: bool) {
    // (The app's page: its address without its query: a session's token may have been there.)
    let url = if web { url.to_string() } else { url.split(['?', '#']).next().unwrap_or("").to_string() };
    if PAGES.with(|p| p.borrow_mut().insert(id, (url.clone(), web))) == Some((url, web)) {
        return;
    }
    renderer_note();
}

/// Browser `id`'s page gone from this process.
pub fn page_gone(id: i32) {
    if PAGES.with(|p| p.borrow_mut().remove(&id)).is_some() {
        renderer_note();
    }
}

fn renderer_note() {
    let pages: Vec<Value> = PAGES.with(|p| p.borrow().values().map(|(url, web)| json!({ "url": url, "web": web })).collect());
    let text = if pages.is_empty() {
        "A page's process (Chromium's renderer), none in it now: kept ready for the next page."
    } else {
        "A page's process (Chromium's renderer): runs these pages' HTML, CSS and JavaScript (their pictures drawn by the GPU process). A site's pages share one; a tab of another site, or a frame of one, has its own."
    };
    note("Renderer", text, json!({ "pages": pages }));
}
