//! Userscripts, the app's: a JSON file, [{name, matches: [pattern], frames: bool, code}], each
//! script's code run in the pages whose address matches one of its patterns ("*" anything:
//! "https://boards.4chan.org/*/thread/*"), as their page's context is made (before the page's
//! own scripts: a script's code waits for the document itself if it wants it), in the page's own
//! world; in frames too if `frames`. The file read again in a page's process when it's changed.
//! Every web view's (the userscripts option, or {userscripts: path} to a view).

use cef::*;
use serde_json::Value;
use std::cell::RefCell;
use std::sync::RwLock;

/// In extra_info: the file's path.
pub const SWITCH: &str = "salir-userscripts";

static PATH: RwLock<Option<String>> = RwLock::new(None);

pub fn set(path: &str) {
    *PATH.write().unwrap() = Some(path.to_string());
}

pub fn path() -> Option<String> {
    PATH.read().unwrap().clone()
}

#[derive(Clone)]
struct Script {
    name: String,
    matches: Vec<String>,
    frames: bool,
    code: String,
}

fn script(v: &Value) -> Script {
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    Script {
        name: s("name"),
        matches: v.get("matches").and_then(Value::as_array).map(|a| a.iter().filter_map(|m| m.as_str().map(String::from)).collect()).unwrap_or_default(),
        frames: v.get("frames").and_then(Value::as_bool).unwrap_or(false),
        code: s("code"),
    }
}

thread_local! {
    static READ: RefCell<Option<(String, Option<std::time::SystemTime>, Vec<Script>)>> = const { RefCell::new(None) };
}

// The scripts in `file` (read again when it's changed).
fn scripts(file: &str) -> Vec<Script> {
    let mtime = std::fs::metadata(file).and_then(|m| m.modified()).ok();
    READ.with(|r| {
        let mut r = r.borrow_mut();
        if !r.as_ref().is_some_and(|(p, t, _)| p == file && *t == mtime) {
            let list = std::fs::read_to_string(file).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .and_then(|v| v.as_array().map(|a| a.iter().map(script).collect())).unwrap_or_default();
            *r = Some((file.to_string(), mtime, list));
        }
        r.as_ref().map(|(_, _, s)| s.clone()).unwrap_or_default()
    })
}

/// Whether `text` matches `pattern`, "*" in it anything (none too).
fn matches(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) || !text[first.len()..].ends_with(last) || text.len() < first.len() + last.len() {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    for part in &parts[1..parts.len() - 1] {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    true
}

/// The scripts of `file` matching `url` run in `context` (a main frame's, or a frame's: `main`).
pub fn run(context: &V8Context, file: &str, url: &str, main: bool) {
    for s in scripts(file) {
        if (!main && !s.frames) || !s.matches.iter().any(|m| matches(m, url)) {
            continue;
        }
        let (mut retval, mut exception) = (None, None);
        let source = format!("salir-userscript://{}", s.name.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "-"));
        context.eval(Some(&s.code.as_str().into()), Some(&source.as_str().into()), 1, Some(&mut retval), Some(&mut exception));
    }
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn patterns() {
        assert!(matches("https://boards.4chan.org/*/thread/*", "https://boards.4chan.org/g/thread/123/vcg"));
        assert!(!matches("https://boards.4chan.org/*/thread/*", "https://boards.4chan.org/g/"));
        assert!(matches("*://*.example.com/*", "https://www.example.com/a"));
        assert!(matches("https://a.com/", "https://a.com/"));
        assert!(!matches("https://a.com/", "https://a.com/b"));
        assert!(matches("https://a.com/*", "https://a.com/"));
    }
}
