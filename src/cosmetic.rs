//! What a web view's page is given as it starts, before any of its own scripts run (in its
//! page process: browser.rs's on_context_created): scriptlets (uBlock Origin's way of
//! changing what a page does: a YouTube player's response with its ads taken out) and
//! elements hidden (a stylesheet of the site's selectors). From a JSON file the app makes
//! (web.rs's "cosmetic" option, its path given to the page's process with each page: extra_info):
//!
//!   { "code": {name: source},          a scriptlet's functions (and its helpers'), by name
//!     "deps": {name: [name]},          the helpers each needs
//!     "fn": {name: "jsonPrune"},       the function a scriptlet is called by
//!     "aliases": {"rpnt": name},
//!     "js": {host: [[name, [args], [not]]]},   a site's scriptlets ("youtube.com", or
//!                                      "youtube.*": any of its domains); `not`: hosts it isn't for
//!     "jsGeneric": [[name, [args], [not]]],
//!     "jsExcept": {host: ["name\targs…" | ""]},  not done there ("": none at all)
//!     "css": {host: [selector]}, "cssExcept": {host: [selector]} }
//!
//! A host is matched by itself and each domain it's under (www.youtube.com: youtube.com, com),
//! and as an entity: youtube.*

use serde_json::value::RawValue;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::time::SystemTime;

pub const SWITCH: &str = "salir-cosmetic";

// The file as read: each part's entries by key, an entry's text as it's written, made a value only
// when it's looked up (a page's few hosts). Read whole into values, megabytes of them (every site's
// selectors), it took each page process's start that long, and its memory, for a handful used.
type Raw = HashMap<String, Box<RawValue>>;
#[derive(Default)]
struct Data {
    code: Raw,
    deps: Raw,
    func: Raw,
    aliases: Raw,
    js: Raw,
    js_generic: Vec<Value>,
    js_except: Raw,
    css: Raw,
    css_except: Raw,
}

impl Data {
    fn read(text: &str) -> Option<Data> {
        let top: Raw = serde_json::from_str(text).ok()?;
        let part = |k: &str| top.get(k).and_then(|r| serde_json::from_str::<Raw>(r.get()).ok()).unwrap_or_default();
        Some(Data {
            code: part("code"),
            deps: part("deps"),
            func: part("fn"),
            aliases: part("aliases"),
            js: part("js"),
            js_generic: top.get("jsGeneric").and_then(|r| serde_json::from_str(r.get()).ok()).unwrap_or_default(),
            js_except: part("jsExcept"),
            css: part("css"),
            css_except: part("cssExcept"),
        })
    }
}

// An entry, as a value.
fn at(part: &Raw, key: &str) -> Option<Value> {
    part.get(key).and_then(|r| serde_json::from_str(r.get()).ok())
}

thread_local! {
    // The file's contents, read once a process (again if it's changed): path, when, what.
    static DATA: RefCell<Option<(String, Option<SystemTime>, std::rc::Rc<Data>)>> = const { RefCell::new(None) };
}

fn data(path: &str) -> Option<std::rc::Rc<Data>> {
    let mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    DATA.with(|d| {
        if let Some((p, t, v)) = &*d.borrow()
            && p == path
            && *t == mtime
        {
            return Some(v.clone());
        }
        let value = std::rc::Rc::new(Data::read(&std::fs::read_to_string(path).ok()?)?);
        *d.borrow_mut() = Some((path.to_string(), mtime, value.clone()));
        Some(value)
    })
}

// The keys a host is looked up by: itself, the domains it's under, and as entities (youtube.*).
fn keys(host: &str) -> Vec<String> {
    let labels: Vec<&str> = host.split('.').collect();
    let mut out = vec![];
    for i in 0..labels.len() {
        out.push(labels[i..].join("."));
    }
    // Entities: the host without its last one or two labels (youtube.com, youtube.co.uk: youtube.*).
    for i in 0..labels.len() {
        for cut in [1, 2] {
            if labels.len() - i > cut {
                out.push(format!("{}.*", labels[i..labels.len() - cut].join(".")));
            }
        }
    }
    out
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

/// The script for a page at `url` (scriptlets, a stylesheet), or None: nothing for it.
pub fn script_for(path: &str, url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let host = rest.split(['/', '?', '#', ':']).next()?.to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    let d = data(path)?;
    let keys = keys(&host);
    let keyset: HashSet<&str> = keys.iter().map(String::as_str).collect();
    let applies = |not: Option<&Value>| strings(not).iter().all(|n| !keyset.contains(n.as_str()));

    // Scriptlets: the site's and every site's, but those excepted here.
    let mut excepted: HashSet<String> = HashSet::new();
    for k in &keys {
        excepted.extend(strings(at(&d.js_except, k).as_ref()));
    }
    let mut calls: Vec<(String, Vec<String>)> = vec![];
    if !excepted.contains("") {
        let sites: Vec<Value> = keys.iter().filter_map(|k| at(&d.js, k)).collect();
        let mut rules: Vec<&Value> = d.js_generic.iter().collect();
        for a in sites.iter().filter_map(Value::as_array) {
            rules.extend(a.iter());
        }
        let mut seen = HashSet::new();
        for r in rules {
            let Some(name) = r.get(0).and_then(Value::as_str) else { continue };
            let name = at(&d.aliases, name).and_then(|a| a.as_str().map(str::to_owned)).unwrap_or_else(|| name.to_string());
            let args = strings(r.get(1));
            let key = format!("{name}\t{}", args.join("\t"));
            if !applies(r.get(2)) || excepted.contains(&key) || excepted.contains(&name) || !seen.insert(key) {
                continue;
            }
            if d.func.contains_key(&name) {
                calls.push((name, args));
            }
        }
    }
    // Elements hidden: the site's selectors, but those excepted here.
    let mut css_off: HashSet<String> = HashSet::new();
    for k in &keys {
        css_off.extend(strings(at(&d.css_except, k).as_ref()));
    }
    let mut selectors: Vec<String> = vec![];
    for k in &keys {
        selectors.extend(strings(at(&d.css, k).as_ref()).into_iter().filter(|s| !css_off.contains(s)));
    }
    if calls.is_empty() && selectors.is_empty() {
        return None;
    }

    let mut out = String::from("(() => {\n");
    if !selectors.is_empty() {
        // (A constructed stylesheet: there before the page's first element, whatever its CSP.)
        let css = selectors.iter().map(|s| format!("{s} {{ display: none !important; }}")).collect::<Vec<_>>().join("\n");
        out.push_str(&format!(
            "try {{ const s = new CSSStyleSheet(); s.replaceSync({}); document.adoptedStyleSheets = [...document.adoptedStyleSheets, s]; }} catch (e) {{}}\n",
            serde_json::to_string(&css).unwrap()
        ));
    }
    if !calls.is_empty() {
        // Each scriptlet's helpers once, then each called (an error in one stops none of the others).
        let mut emitted = HashSet::new();
        let mut code = String::new();
        let mut stack: Vec<String> = calls.iter().map(|(n, _)| n.clone()).collect();
        while let Some(name) = stack.pop() {
            if !emitted.insert(name.clone()) {
                continue;
            }
            if let Some(src) = at(&d.code, &name).as_ref().and_then(Value::as_str) {
                code.push_str(src);
                code.push('\n');
            }
            stack.extend(strings(at(&d.deps, &name).as_ref()));
        }
        out.push_str("try {\nconst scriptletGlobals = {};\n");
        out.push_str(&code);
        for (name, args) in &calls {
            let f = at(&d.func, name).and_then(|f| f.as_str().map(str::to_owned)).unwrap_or_default();
            out.push_str(
&format!("try {{ {f}(...{}); }} catch (e) {{}}\n", serde_json::to_string(args).unwrap()));
        }
        out.push_str("} catch (e) {}\n");
    }
    out.push_str("})();");
    Some(out)
}
