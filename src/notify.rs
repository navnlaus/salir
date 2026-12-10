//! Web notifications (notify.js, in web views' pages): the page's side, a few native functions
//! (decided, send); salir's, its messages to the app and the answers back into the page's frames.
//!
//! Page → app: {"notificationAsk": {origin}} (Notification.requestPermission: ask the user),
//! {"notification": {id, origin, title, body, icon, tag, silent, requireInteraction}} (one to
//! show: the desktop's), {"notificationClose": {id}}.
//! App → view: {"notifications": {origin: true | false | null}} (decisions, kept by salir for
//! every page made after, and told to this view's pages now: an answer to an ask, or the ones
//! kept from before, at the start), {"notificationEvent": {id, type: "click" | "close"}}.

use cef::*;
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::RwLock;

/// Page → salir: [op, json].
pub const MESSAGE: &str = "salir-notify";
/// salir → a page's process: the decisions as they are now (json), for its pages made after.
pub const DECIDED: &str = "salir-notify-decided";
/// In extra_info: the decisions when the view's made.
pub const SWITCH: &str = "salir-notify";
pub const NOTIFY_JS: &str = include_str!("notify.js");

// The app's decisions, by origin (every view's: one app's).
static DECISIONS: RwLock<Option<Map<String, Value>>> = RwLock::new(None);

/// The decisions as JSON (an object: origin -> bool).
pub fn decided() -> String {
    Value::Object(DECISIONS.read().unwrap().clone().unwrap_or_default()).to_string()
}

// ---------------------------------------------------------------- the page's process

thread_local! {
    // By browser: the decisions, as last told (extra_info, then DECIDED).
    static PAGE_DECIDED: RefCell<HashMap<i32, String>> = RefCell::new(HashMap::new());
}

pub fn page_created(browser: i32, decided: String) {
    PAGE_DECIDED.with(|d| d.borrow_mut().insert(browser, decided));
}
pub fn page_destroyed(browser: i32) {
    PAGE_DECIDED.with(|d| d.borrow_mut().remove(&browser));
}
pub fn page_decided(browser: i32, decided: String) {
    page_created(browser, decided);
}

wrap_v8_handler! {
    pub struct NotifyFn;

    impl V8Handler {
        fn execute(&self, name: Option<&CefString>, _object: Option<&mut V8Value>, arguments: Option<&[Option<V8Value>]>, retval: Option<&mut Option<V8Value>>, _exception: Option<&mut CefString>) -> ::std::os::raw::c_int {
            let name = name.map(|n| n.to_string()).unwrap_or_default();
            let args = arguments.unwrap_or(&[]);
            let s = |i: usize| args.get(i).and_then(|a| a.as_ref()).map(|v| CefString::from(&v.string_value()).to_string()).unwrap_or_default();
            let Some(context) = v8_context_get_current_context() else { return 0 };
            let result = match name.as_str() {
                "decided" => {
                    let id = context.browser().map(|b| b.identifier()).unwrap_or(0);
                    let d = PAGE_DECIDED.with(|d| d.borrow().get(&id).cloned()).unwrap_or_else(|| "{}".into());
                    v8_value_create_string(Some(&d.as_str().into()))
                }
                "send" => {
                    if let (Some(frame), Some(mut msg)) = (context.frame(), process_message_create(Some(&MESSAGE.into()))) {
                        if let Some(a) = msg.argument_list() {
                            a.set_string(0, Some(&s(0).as_str().into()));
                            a.set_string(1, Some(&s(1).as_str().into()));
                        }
                        frame.send_process_message(ProcessId::BROWSER, Some(&mut msg));
                    }
                    v8_value_create_null()
                }
                _ => return 0,
            };
            if let Some(r) = retval {
                *r = result;
            }
            1
        }
    }
}

/// In a web page's context, after page.js: the native functions, then notify.js (which takes them).
pub fn install(context: &V8Context) {
    let Some(global) = context.global() else { return };
    let Some(obj) = v8_value_create_object(None, None) else { return };
    for name in ["decided", "send"] {
        if let Some(mut f) = v8_value_create_function(Some(&name.into()), Some(&mut NotifyFn::new())) {
            obj.set_value_bykey(Some(&name.into()), Some(&mut f), V8Propertyattribute::default());
        }
    }
    global.set_value_bykey(Some(&"__salirNotify".into()), Some(&mut obj.clone()), V8Propertyattribute::default());
    let (mut retval, mut exception) = (None, None);
    context.eval(Some(&NOTIFY_JS.into()), Some(&"salir://notify.js".into()), 1, Some(&mut retval), Some(&mut exception));
}

// ---------------------------------------------------------------- salir's

/// A page's message (MESSAGE), from frame `frame`: the app's event, if it's one; the frame each
/// notification's from kept in `frames` (its click told there).
///
/// `origin`: the frame's own (its address's: not the page's word for it, which a page can make
/// anything, another site's name on the question and on the notification). One's shown only where
/// the app has said yes for that origin: the page's script (notify.js) keeps to that too, but it
/// runs in the page, which can call around it. `private`: a profile in memory's, which shows none.
pub fn from_page(op: &str, data: &str, frame: &str, origin: &str, private: bool, frames: &mut HashMap<String, String>) -> Option<Value> {
    let mut v: Value = serde_json::from_str(data).ok()?;
    if !origin.starts_with("http") {
        return None;
    }
    match op {
        "ask" => Some(json!({ "notificationAsk": { "origin": origin } })),
        "show" => {
            if private || DECISIONS.read().unwrap().as_ref().and_then(|d| d.get(origin)) != Some(&Value::Bool(true)) {
                return None;
            }
            v.as_object_mut()?.insert("origin".into(), origin.into());
            let id = v.get("id")?.as_str()?.to_string();
            if frames.len() > 500 {
                frames.clear(); // (old ones: their clicks not told)
            }
            frames.insert(id, frame.to_string());
            v.as_object_mut()?.retain(|k, _| ["id", "origin", "title", "body", "icon", "tag", "silent", "requireInteraction"].contains(&k.as_str()));
            Some(json!({ "notification": v }))
        }
        "close" => Some(json!({ "notificationClose": { "id": v.get("id")? } })),
        _ => None,
    }
}

// Runs `code` in each of `browser`'s frames (a decision: every page in it, cross-site frames too).
fn in_frames(browser: &Browser, code: &str) {
    let mut ids = CefStringList::new();
    browser.frame_identifiers(Some(&mut ids));
    for id in ids.into_iter() {
        if let Some(f) = browser.frame_by_identifier(Some(&CefString::from(id.as_str()))) {
            f.execute_java_script(Some(&code.into()), None, 0);
        }
    }
}

/// The app's decisions (origin -> true, false, or null: forgotten): kept, and told to `browser`'s
/// pages (their processes, for pages made after; the pages there now).
pub fn decide(browser: Option<&Browser>, decisions: &Map<String, Value>) {
    // (A private window's answers are its own pages': not kept, where the other windows' pages
    // would have them, "no" for a site never asked about there.)
    if crate::web::in_memory(browser) {
        if let Some(browser) = browser {
            for (origin, d) in decisions {
                let d = if d.is_boolean() { d.to_string() } else { "null".into() };
                in_frames(browser, &format!("window[Symbol.for('salir.notify')]?.('decided', {}, {d})", Value::String(origin.clone())));
            }
        }
        return;
    }
    {
        let mut all = DECISIONS.write().unwrap();
        let all = all.get_or_insert_with(Map::new);
        for (origin, d) in decisions {
            match d {
                Value::Bool(_) => all.insert(origin.clone(), d.clone()),
                _ => all.remove(origin),
            };
        }
    }
    let Some(browser) = browser else { return };
    let now = decided();
    let mut ids = CefStringList::new();
    browser.frame_identifiers(Some(&mut ids));
    for id in ids.into_iter() {
        if let (Some(f), Some(mut msg)) = (browser.frame_by_identifier(Some(&CefString::from(id.as_str()))), process_message_create(Some(&DECIDED.into()))) {
            if let Some(a) = msg.argument_list() {
                a.set_string(0, Some(&now.as_str().into()));
            }
            f.send_process_message(ProcessId::RENDERER, Some(&mut msg));
        }
    }
    for (origin, d) in decisions {
        let d = if d.is_boolean() { d.to_string() } else { "null".into() };
        in_frames(browser, &format!("window[Symbol.for('salir.notify')]?.('decided', {}, {d})", Value::String(origin.clone())));
    }
}

/// A notification's click or close (the app's), told to the page that showed it.
pub fn event(browser: Option<&Browser>, id: &str, kind: &str, frames: &mut HashMap<String, String>) {
    let frame = if kind == "close" { frames.remove(id) } else { frames.get(id).cloned() };
    let (Some(browser), Some(frame)) = (browser, frame) else { return };
    if let Some(f) = browser.frame_by_identifier(Some(&CefString::from(frame.as_str()))) {
        f.execute_java_script(Some(&format!("window[Symbol.for('salir.notify')]?.('event', {}, {})", Value::String(id.into()), Value::String(kind.into())).as_str().into()), None, 0);
    }
}
