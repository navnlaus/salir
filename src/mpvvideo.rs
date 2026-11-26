//! Video Chromium can't play (H.264, AAC, HEVC: CEF's builds have no such codecs) played by
//! mpv, into the page's own <video> (its controls, captions, CSS all the site's still): in a
//! web view's page process, libmpv (loaded when first needed) decodes and renders each frame
//! into memory (its software renderer: "rgb0"), and video.js (run in the page before its own
//! scripts) gives the frames to the element through a generated video track
//! (MediaStreamTrackGenerator), mpv playing the sound, and makes the element behave as if
//! Chromium played it (play, pause, currentTime, duration, its events: mpv's).
//!
//! The page's script gets a few native functions (here), which video.js takes and removes
//! from the page's reach before the page's own scripts run. mpv opens http(s) addresses only
//! (no files, no scripts, no config, no yt-dlp).

use cef::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

pub const SWITCH: &str = "salir-mpv-video";
/// A video's address, to the browser process: the context menu about to come is over it.
pub const NOTE: &str = "salir-video-note";
pub const VIDEO_JS: &str = include_str!("video.js");

// libmpv's functions (client.h, render.h), loaded at run time: salir needs no libmpv to build.
struct Lib {
    create: unsafe extern "C" fn() -> *mut c_void,
    set_option_string: unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int,
    initialize: unsafe extern "C" fn(*mut c_void) -> c_int,
    command: unsafe extern "C" fn(*mut c_void, *const *const c_char) -> c_int,
    set_property_string: unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int,
    get_property_string: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_char,
    free: unsafe extern "C" fn(*mut c_void),
    wait_event: unsafe extern "C" fn(*mut c_void, f64) -> *mut Event,
    terminate_destroy: unsafe extern "C" fn(*mut c_void),
    render_context_create: unsafe extern "C" fn(*mut *mut c_void, *mut c_void, *mut RenderParam) -> c_int,
    render_context_set_update_callback: unsafe extern "C" fn(*mut c_void, Option<unsafe extern "C" fn(*mut c_void)>, *mut c_void),
    render_context_update: unsafe extern "C" fn(*mut c_void) -> u64,
    render_context_render: unsafe extern "C" fn(*mut c_void, *mut RenderParam) -> c_int,
    render_context_free: unsafe extern "C" fn(*mut c_void),
}

#[repr(C)]
struct RenderParam {
    kind: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct Event {
    event_id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct EndFile {
    reason: c_int,
    error: c_int,
}

const PARAM_API_TYPE: c_int = 1;
const PARAM_SW_SIZE: c_int = 17;
const PARAM_SW_FORMAT: c_int = 18;
const PARAM_SW_STRIDE: c_int = 19;
const PARAM_SW_POINTER: c_int = 20;
const UPDATE_FRAME: u64 = 1;
const EVENT_END_FILE: c_int = 7;
const EVENT_FILE_LOADED: c_int = 8;
const END_FILE_ERROR: c_int = 4;

fn lib() -> Option<&'static Lib> {
    static LIB: OnceLock<Option<Lib>> = OnceLock::new();
    LIB.get_or_init(|| unsafe {
        let h = libc::dlopen(c"libmpv.so.2".as_ptr(), libc::RTLD_NOW);
        if h.is_null() {
            return None;
        }
        macro_rules! sym {
            ($name:literal) => {{
                let p = libc::dlsym(h, concat!($name, "\0").as_ptr() as *const c_char);
                if p.is_null() {
                    return None;
                }
                std::mem::transmute::<*mut c_void, _>(p)
            }};
        }
        Some(Lib {
            create: sym!("mpv_create"),
            set_option_string: sym!("mpv_set_option_string"),
            initialize: sym!("mpv_initialize"),
            command: sym!("mpv_command"),
            set_property_string: sym!("mpv_set_property_string"),
            get_property_string: sym!("mpv_get_property_string"),
            free: sym!("mpv_free"),
            wait_event: sym!("mpv_wait_event"),
            terminate_destroy: sym!("mpv_terminate_destroy"),
            render_context_create: sym!("mpv_render_context_create"),
            render_context_set_update_callback: sym!("mpv_render_context_set_update_callback"),
            render_context_update: sym!("mpv_render_context_update"),
            render_context_render: sym!("mpv_render_context_render"),
            render_context_free: sym!("mpv_render_context_free"),
        })
    })
    .as_ref()
}

/// libmpv's there (the page's script is given these functions only then).
pub fn available() -> bool {
    lib().is_some()
}

struct Player {
    mpv: *mut c_void,
    render: *mut c_void,
    // Set by mpv (its thread) when there's a new frame to render; boxed: its address is mpv's.
    update: Box<Arc<AtomicBool>>,
    buffer: Vec<u8>,
    loaded: bool,
    error: Option<String>,
}

impl Drop for Player {
    fn drop(&mut self) {
        if let Some(l) = lib() {
            unsafe {
                (l.render_context_free)(self.render);
                (l.terminate_destroy)(self.mpv);
            }
        }
    }
}

thread_local! {
    static PLAYERS: RefCell<HashMap<i32, Player>> = RefCell::new(HashMap::new());
    static NEXT: RefCell<i32> = const { RefCell::new(1) };
}

unsafe extern "C" fn on_update(flag: *mut c_void) {
    let flag = unsafe { &*(flag as *const Arc<AtomicBool>) };
    flag.store(true, Ordering::Release);
}

fn cstr(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

fn create(url: &str, referrer: &str, agent: &str) -> Option<i32> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }
    let l = lib()?;
    unsafe {
        let mpv = (l.create)();
        if mpv.is_null() {
            return None;
        }
        let opt = |k: &str, v: &str| (l.set_option_string)(mpv, cstr(k).as_ptr(), cstr(v).as_ptr());
        // (Nothing of the user's mpv: no config, scripts, yt-dlp; the network's protocols only.)
        for (k, v) in [
            ("config", "no"), ("load-scripts", "no"), ("ytdl", "no"), ("osc", "no"), ("terminal", "no"), ("msg-level", "all=no"),
            ("input-default-bindings", "no"), ("input-vo-keyboard", "no"), ("vo", "libmpv"), ("hwdec", "auto-copy"), ("keep-open", "yes"),
            ("idle", "yes"), ("pause", "yes"), ("audio-client-name", "Browser"), ("cache", "yes"), ("demuxer-max-bytes", "64MiB"),
            ("demuxer-lavf-o", "protocol_whitelist=[http,https,tls,tcp,crypto,hls,httpproxy]"), ("load-unsafe-playlists", "no"), // (an HLS playlist's segments: references it follows, by these protocols only)
        ] {
            opt(k, v);
        }
        if !agent.is_empty() {
            opt("user-agent", agent);
        }
        // SALIR_MPV_AO=null: no sound (tests).
        if let Ok(ao) = std::env::var("SALIR_MPV_AO") {
            opt("ao", &ao);
        }
        if !referrer.is_empty() {
            opt("referrer", referrer);
        }
        if (l.initialize)(mpv) < 0 {
            (l.terminate_destroy)(mpv);
            return None;
        }
        let sw = c"sw";
        let mut params = [RenderParam { kind: PARAM_API_TYPE, data: sw.as_ptr() as *mut c_void }, RenderParam { kind: 0, data: std::ptr::null_mut() }];
        let mut render = std::ptr::null_mut();
        if (l.render_context_create)(&mut render, mpv, params.as_mut_ptr()) < 0 {
            (l.terminate_destroy)(mpv);
            return None;
        }
        let update = Box::new(Arc::new(AtomicBool::new(false)));
        (l.render_context_set_update_callback)(render, Some(on_update), &*update as *const Arc<AtomicBool> as *mut c_void);
        let args = [cstr("loadfile"), cstr(url)];
        let ptrs: Vec<*const c_char> = args.iter().map(|a| a.as_ptr()).chain([std::ptr::null()]).collect();
        (l.command)(mpv, ptrs.as_ptr());
        let id = NEXT.with(|n| {
            let id = *n.borrow();
            *n.borrow_mut() += 1;
            id
        });
        PLAYERS.with(|p| p.borrow_mut().insert(id, Player { mpv, render, update, buffer: vec![], loaded: false, error: None }));
        trace!("mpv video {id}: {url}");
        Some(id)
    }
}

fn get(l: &Lib, mpv: *mut c_void, name: &str) -> Option<String> {
    unsafe {
        let p = (l.get_property_string)(mpv, cstr(name).as_ptr());
        if p.is_null() {
            return None;
        }
        let s = CStr::from_ptr(p).to_string_lossy().into_owned();
        (l.free)(p as *mut c_void);
        Some(s)
    }
}

// What the page's script asks of a player: its state, as JSON.
fn state(id: i32) -> String {
    let Some(l) = lib() else { return "null".into() };
    PLAYERS.with(|p| {
        let mut p = p.borrow_mut();
        let Some(pl) = p.get_mut(&id) else { return "null".into() };
        unsafe {
            loop {
                let e = &*(l.wait_event)(pl.mpv, 0.0);
                match e.event_id {
                    0 => break,
                    EVENT_FILE_LOADED => pl.loaded = true,
                    EVENT_END_FILE if !e.data.is_null() => {
                        let end = &*(e.data as *const EndFile);
                        if end.reason == END_FILE_ERROR {
                            pl.error = Some(format!("mpv couldn't play it ({})", end.error));
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut out = serde_json::Map::new();
        for name in ["time-pos", "duration", "pause", "eof-reached", "dwidth", "dheight", "paused-for-cache", "seeking", "demuxer-cache-time", "core-idle"] {
            if let Some(v) = get(l, pl.mpv, name) {
                out.insert(name.to_string(), serde_json::Value::String(v));
            }
        }
        out.insert("loaded".into(), pl.loaded.into());
        if let Some(e) = &pl.error {
            out.insert("error".into(), e.clone().into());
        }
        serde_json::Value::Object(out).to_string()
    })
}

// A new frame, if there's one: rendered at the video's size, no bigger than max_w × max_h
// (the element's on screen), as {w, h, data}.
fn frame(id: i32, max_w: i32, max_h: i32) -> Option<V8Value> {
    let l = lib()?;
    PLAYERS.with(|p| {
        let mut p = p.borrow_mut();
        let pl = p.get_mut(&id)?;
        if !pl.update.swap(false, Ordering::AcqRel) {
            return None;
        }
        let flags = unsafe { (l.render_context_update)(pl.render) };
        if flags & UPDATE_FRAME == 0 {
            return None;
        }
        let vw: i32 = get(l, pl.mpv, "dwidth")?.parse().ok()?;
        let vh: i32 = get(l, pl.mpv, "dheight")?.parse().ok()?;
        if vw <= 0 || vh <= 0 {
            return None;
        }
        let scale = (max_w.max(16) as f64 / vw as f64).min(max_h.max(16) as f64 / vh as f64).min(1.0);
        let (w, h) = (((vw as f64 * scale) as i32).max(2) & !1, ((vh as f64 * scale) as i32).max(2) & !1);
        let stride = ((w as usize * 4) + 63) & !63;
        let need = stride * h as usize + 64;
        if pl.buffer.len() < need {
            pl.buffer = vec![0; need];
        }
        let base = pl.buffer.as_mut_ptr();
        let ptr = unsafe { base.add(base.align_offset(64)) };
        let mut size = [w, h];
        let mut stride_v = stride;
        let format = c"rgb0";
        let mut params = [
            RenderParam { kind: PARAM_SW_SIZE, data: size.as_mut_ptr() as *mut c_void },
            RenderParam { kind: PARAM_SW_FORMAT, data: format.as_ptr() as *mut c_void },
            RenderParam { kind: PARAM_SW_STRIDE, data: &mut stride_v as *mut usize as *mut c_void },
            RenderParam { kind: PARAM_SW_POINTER, data: ptr as *mut c_void },
            RenderParam { kind: 0, data: std::ptr::null_mut() },
        ];
        if unsafe { (l.render_context_render)(pl.render, params.as_mut_ptr()) } < 0 {
            return None;
        }
        // (Tightly packed for VideoFrame: each row's padding left out; the "0" byte mpv leaves as
        // it was made opaque: Chromium takes an RGBX frame's fourth byte as alpha all the same.)
        let row = w as usize * 4;
        let mut packed = Vec::with_capacity(row * h as usize);
        for y in 0..h as usize {
            packed.extend_from_slice(unsafe { std::slice::from_raw_parts(ptr.add(y * stride), row) });
        }
        for px in packed.chunks_exact_mut(4) {
            px[3] = 255;
        }
        let data = v8_value_create_array_buffer_with_copy(packed.as_mut_ptr(), packed.len())?;
        let obj = v8_value_create_object(None, None)?;
        let attr = V8Propertyattribute::default();
        obj.set_value_bykey(Some(&"w".into()), v8_value_create_int(w).as_mut(), attr);
        obj.set_value_bykey(Some(&"h".into()), v8_value_create_int(h).as_mut(), attr);
        obj.set_value_bykey(Some(&"data".into()), Some(&mut data.clone()), attr);
        Some(obj)
    })
}

fn command(id: i32, args: &[String]) -> bool {
    let Some(l) = lib() else { return false };
    // (Commands the page's player needs, nothing else: no loading files, no running programs.)
    let allowed = match args.first().map(String::as_str) {
        Some("seek") | Some("frame-step") | Some("frame-back-step") | Some("stop") => true,
        Some("loadfile") => args.get(1).is_some_and(|u| u.starts_with("http://") || u.starts_with("https://")),
        _ => false,
    };
    if !allowed {
        return false;
    }
    PLAYERS.with(|p| {
        let p = p.borrow();
        let Some(pl) = p.get(&id) else { return false };
        let c: Vec<CString> = args.iter().map(|a| cstr(a)).collect();
        let ptrs: Vec<*const c_char> = c.iter().map(|a| a.as_ptr()).chain([std::ptr::null()]).collect();
        unsafe { (l.command)(pl.mpv, ptrs.as_ptr()) >= 0 }
    })
}

fn set(id: i32, name: &str, value: &str) -> bool {
    let Some(l) = lib() else { return false };
    if !["pause", "volume", "mute", "speed", "loop-file"].contains(&name) {
        return false;
    }
    PLAYERS.with(|p| {
        let p = p.borrow();
        let Some(pl) = p.get(&id) else { return false };
        unsafe { (l.set_property_string)(pl.mpv, cstr(name).as_ptr(), cstr(value).as_ptr()) >= 0 }
    })
}

fn destroy(id: i32) {
    PLAYERS.with(|p| p.borrow_mut().remove(&id));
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
                "create" => v8_value_create_int(create(&s(0), &s(1), &s(2)).unwrap_or(-1)),
                "state" => v8_value_create_string(Some(&state(n(0)).as_str().into())),
                "frame" => frame(n(0), n(1), n(2)).or_else(v8_value_create_null),
                "command" => {
                    let list: Vec<String> = serde_json::from_str(&s(1)).unwrap_or_default();
                    v8_value_create_bool(command(n(0), &list) as i32)
                }
                "set" => v8_value_create_bool(set(n(0), &s(1), &s(2)) as i32),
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
                    destroy(n(0));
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
    if !available() {
        return;
    }
    let Some(global) = context.global() else { return };
    let Some(obj) = v8_value_create_object(None, None) else { return };
    for name in ["create", "state", "frame", "command", "set", "note", "destroy"] {
        if let Some(mut f) = v8_value_create_function(Some(&name.into()), Some(&mut MpvFn::new())) {
            obj.set_value_bykey(Some(&name.into()), Some(&mut f), V8Propertyattribute::default());
        }
    }
    global.set_value_bykey(Some(&"__salirMpv".into()), Some(&mut obj.clone()), V8Propertyattribute::default());
    let (mut retval, mut exception) = (None, None);
    context.eval(Some(&VIDEO_JS.into()), Some(&"salir://video.js".into()), 1, Some(&mut retval), Some(&mut exception));
}
