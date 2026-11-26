//! Video Chromium can't play (H.264, AAC, HEVC: CEF's builds have no such codecs) played by
//! mpv: the page's side. mpv plays it in salir's own process, and salir draws it where the page's
//! <video> is (videolayer.rs); the page's own <video> (its controls, captions, CSS all the
//! site's still) is made to behave as if Chromium played it (play, pause, currentTime, duration,
//! its events: mpv's) by video.js, run in the page before its own scripts, showing a frame of the
//! key colour (videolayer::KEY), where salir's drawing shows through, and saying where it is.
//!
//! The page's script gets a few native functions (here), which video.js takes and removes from
//! the page's reach before the page's own scripts run: each a message to salir (create,
//! command, set, place, destroy), and mpv's state as salir last told it (state, stats).

use cef::*;
use std::cell::RefCell;
use std::collections::HashMap;

pub const SWITCH: &str = "salir-mpv-video";
/// A video's address, to the browser process: the context menu about to come is over it.
pub const NOTE: &str = "salir-video-note";
/// To a page's frames: the stats overlay of the video last right-clicked, shown or hidden (video.js).
pub const STATS: &str = "salir-video-stats";
/// Page → salir (videolayer::MESSAGE's), salir → page (videolayer::STATE's).
pub const MESSAGE: &str = "salir-mpv";
pub const STATE: &str = "salir-mpv-state";
pub const VIDEO_JS: &str = include_str!("video.js");

thread_local! {
    // Each video's state and stats (JSON), as salir last told them.
    static STATES: RefCell<HashMap<i32, (String, String)>> = RefCell::new(HashMap::new());
    static NEXT: RefCell<i32> = const { RefCell::new(1) };
}

// To salir: `op` for video `id` (and what it takes), from the page's frame running this script.
fn send(op: &str, id: i32, a: &str, b: &str, c: &str) {
    send4(op, id, a, b, c, "");
}

fn send4(op: &str, id: i32, a: &str, b: &str, c: &str, d: &str) {
    let Some(frame) = v8_context_get_current_context().and_then(|c| c.frame()) else { return };
    let Some(mut msg) = process_message_create(Some(&MESSAGE.into())) else { return };
    if let Some(args) = msg.argument_list() {
        args.set_string(0, Some(&op.into()));
        args.set_int(1, id);
        args.set_string(2, Some(&a.into()));
        args.set_string(3, Some(&b.into()));
        args.set_string(4, Some(&c.into()));
        args.set_string(5, Some(&d.into()));
    }
    frame.send_process_message(ProcessId::BROWSER, Some(&mut msg));
}

/// salir's news of video `id` (STATE).
pub fn received(id: i32, state: &str, stats: &str) {
    STATES.with(|s| {
        if let Some(e) = s.borrow_mut().get_mut(&id) {
            *e = (state.to_string(), stats.to_string());
        }
    });
}

wrap_v8_handler! {
    pub struct MpvFn;

    impl V8Handler {
        fn execute(&self, name: Option<&CefString>, _object: Option<&mut V8Value>, arguments: Option<&[Option<V8Value>]>, retval: Option<&mut Option<V8Value>>, _exception: Option<&mut CefString>) -> ::std::os::raw::c_int {
            let name = name.map(|n| n.to_string()).unwrap_or_default();
            let args = arguments.unwrap_or(&[]);
            let s = |i: usize| args.get(i).and_then(|a| a.as_ref()).map(|v| CefString::from(&v.string_value()).to_string()).unwrap_or_default();
            let n = |i: usize| args.get(i).and_then(|a| a.as_ref()).map(|v| v.int_value()).unwrap_or(0);
            let result = match name.as_str() {
                "create" => {
                    let url = s(0);
                    if !(url.starts_with("http://") || url.starts_with("https://")) {
                        v8_value_create_int(-1)
                    } else {
                        let id = NEXT.with(|n| {
                            let id = *n.borrow();
                            *n.borrow_mut() += 1;
                            id
                        });
                        STATES.with(|st| st.borrow_mut().insert(id, ("null".into(), "{}".into())));
                        send4("create", id, &url, &s(1), &s(2), &s(3)); // (and its languages)
                        v8_value_create_int(id)
                    }
                }
                "state" => v8_value_create_string(Some(&STATES.with(|st| st.borrow().get(&n(0)).map(|e| e.0.clone())).unwrap_or_else(|| "null".into()).as_str().into())),
                "stats" => v8_value_create_string(Some(&STATES.with(|st| st.borrow().get(&n(0)).map(|e| e.1.clone())).unwrap_or_else(|| "{}".into()).as_str().into())),
                "command" => {
                    send("command", n(0), &s(1), "", "");
                    v8_value_create_bool(1)
                }
                "set" => {
                    send("set", n(0), &s(1), &s(2), "");
                    v8_value_create_bool(1)
                }
                "place" => {
                    send("place", n(0), &s(1), "", "");
                    v8_value_create_null()
                }
                "note" => {
                    if let Some(frame) = v8_context_get_current_context().and_then(|c| c.frame())
                        && let Some(mut msg) = process_message_create(Some(&NOTE.into()))
                    {
                        if let Some(a) = msg.argument_list() {
                            a.set_string(0, Some(&s(0).as_str().into()));
                        }
                        frame.send_process_message(ProcessId::BROWSER, Some(&mut msg));
                    }
                    v8_value_create_null()
                }
                "destroy" => {
                    STATES.with(|st| st.borrow_mut().remove(&n(0)));
                    send("destroy", n(0), "", "", "");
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

/// In a web page's context before its scripts: the native functions, then video.js (which takes them).
pub fn install(context: &V8Context) {
    let Some(global) = context.global() else { return };
    let Some(obj) = v8_value_create_object(None, None) else { return };
    for name in ["create", "state", "stats", "command", "set", "place", "note", "destroy"] {
        if let Some(mut f) = v8_value_create_function(Some(&name.into()), Some(&mut MpvFn::new())) {
            obj.set_value_bykey(Some(&name.into()), Some(&mut f), V8Propertyattribute::default());
        }
    }
    global.set_value_bykey(Some(&"__salirMpv".into()), Some(&mut obj.clone()), V8Propertyattribute::default());
    let (mut retval, mut exception) = (None, None);
    context.eval(Some(&VIDEO_JS.into()), Some(&"salir://video.js".into()), 1, Some(&mut retval), Some(&mut exception));
}
