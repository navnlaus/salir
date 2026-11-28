//! The videos a web page plays, found (media.js, run in the page before its own scripts): told the
//! app as each frame finds them ({media: {frame, url, main, items}}), for it to offer to save. The
//! page's script gets two native functions (here), which media.js takes and removes from the
//! page's reach before its own scripts run: found (a frame's list, JSON), note (the video
//! right-clicked's address: the context menu's, where Chromium has none) and audible (whether the
//! frame's making a sound: {audible: {frame, on}}, the app's tab's speaker).
use cef::*;

/// A frame's videos found, to the browser process: [JSON list].
pub const FOUND: &str = "salir-media";
/// Whether a frame's making a sound ("1" or ""), to the browser process.
pub const AUDIBLE: &str = "salir-audible";
/// A video's address, to the browser process: the context menu about to come is over it.
pub const NOTE: &str = "salir-video-note";
/// To a page's frames: the stats overlay of the video last right-clicked, shown or hidden.
pub const STATS: &str = "salir-video-stats";

pub const MEDIA_JS: &str = include_str!("media.js");

fn send(name: &str, text: &str) {
    let Some(frame) = v8_context_get_current_context().and_then(|c| c.frame()) else { return };
    let Some(mut msg) = process_message_create(Some(&name.into())) else { return };
    if let Some(args) = msg.argument_list() {
        args.set_string(0, Some(&text.into()));
    }
    frame.send_process_message(ProcessId::BROWSER, Some(&mut msg));
}

wrap_v8_handler! {
    pub struct MediaFn;

    impl V8Handler {
        fn execute(&self, name: Option<&CefString>, _object: Option<&mut V8Value>, arguments: Option<&[Option<V8Value>]>, retval: Option<&mut Option<V8Value>>, _exception: Option<&mut CefString>) -> ::std::os::raw::c_int {
            let name = name.map(|n| n.to_string()).unwrap_or_default();
            let text = arguments.unwrap_or(&[]).first().and_then(|a| a.as_ref()).map(|v| CefString::from(&v.string_value()).to_string()).unwrap_or_default();
            match name.as_str() {
                "found" => send(FOUND, &text),
                "note" => send(NOTE, &text),
                "audible" => send(AUDIBLE, &text),
                _ => return 0,
            }
            if let Some(r) = retval {
                *r = v8_value_create_null();
            }
            1
        }
    }
}

/// In a web page's context before its scripts: the native functions, then media.js (which takes them).
pub fn install(context: &V8Context) {
    let Some(global) = context.global() else { return };
    let Some(obj) = v8_value_create_object(None, None) else { return };
    for name in ["found", "note", "audible"] {
        if let Some(mut f) = v8_value_create_function(Some(&name.into()), Some(&mut MediaFn::new())) {
            obj.set_value_bykey(Some(&name.into()), Some(&mut f), V8Propertyattribute::default());
        }
    }
    global.set_value_bykey(Some(&"__salirMedia".into()), Some(&mut obj.clone()), V8Propertyattribute::default());
    let (mut retval, mut exception) = (None, None);
    context.eval(Some(&MEDIA_JS.into()), Some(&"salir://media.js".into()), 1, Some(&mut retval), Some(&mut exception));
}
