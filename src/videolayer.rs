//! Video Chromium can't play (H.264, AAC, HEVC: CEF's builds have no such codecs), played by mpv
//! in salir's own process and drawn by salir where the page's <video> is: not through the page.
//! (A page's thread, busy with its scripts — Twitch's, 30 to 300 ms at a time — held each frame
//! given to it; a browser's own video doesn't wait on it either.)
//!
//! The page's <video> (video.js, mpvvideo.rs: the page's side) shows one frame of the key colour,
//! KEY, and says where it is; salir draws mpv's picture there, under the page, and the page's
//! pixels there of that colour are drawn as clear (gpu.rs: a layer's keys): the site's controls
//! over the video still drawn over it, its grey see-through ones (a control bar's shadow, white
//! icons, text) blended with it as they'd be. mpv renders with OpenGL in salir's context (gl.rs),
//! into buffers wgpu draws from (no copy), at each screen refresh it has a new frame for.
//!
//! The page asks (process messages, MESSAGE: create, command, set, place, destroy) and is told
//! mpv's state (STATE, every 100 ms) by the web view whose page it is (web.rs: WebState.videos).
//! mpv opens http(s) addresses only (no files, no scripts, no config, no yt-dlp).

use cef::rc::Rc as _;
use cef::{wrap_cookie_visitor, CookieVisitor, ImplCookieVisitor, WrapCookieVisitor};
use crate::gl::{Buffer, Gl};
use crate::gpu::{Gpu, Layer};
use std::collections::VecDeque;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Page → salir: [op, id, a, b, c, d] (create: url, referrer, user agent, languages; command: its JSON list;
/// set: name, value; place: JSON {video, clip} or ""; destroy).
pub const MESSAGE: &str = "salir-mpv";
/// salir → page: [id, state JSON, stats JSON].
pub const STATE: &str = "salir-mpv-state";
/// The key colour the page's <video> shows where mpv's picture goes (RGB, 0–255): magenta.
// (The key colour: magenta, 255, 0, 255: video.js shows it, gpu.rs makes it clear.)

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
    wakeup: unsafe extern "C" fn(*mut c_void),
    terminate_destroy: unsafe extern "C" fn(*mut c_void),
    render_context_create: unsafe extern "C" fn(*mut *mut c_void, *mut c_void, *mut RenderParam) -> c_int,
    render_context_set_update_callback: unsafe extern "C" fn(*mut c_void, Option<unsafe extern "C" fn(*mut c_void)>, *mut c_void),
    render_context_update: unsafe extern "C" fn(*mut c_void) -> u64,
    render_context_render: unsafe extern "C" fn(*mut c_void, *mut RenderParam) -> c_int,
    render_context_report_swap: unsafe extern "C" fn(*mut c_void),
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

#[repr(C)]
struct GlInitParams {
    get_proc_address: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
    ctx: *mut c_void,
}

#[repr(C)]
struct GlFbo {
    fbo: c_int,
    w: c_int,
    h: c_int,
    internal_format: c_int,
}

const PARAM_API_TYPE: c_int = 1;
const PARAM_OPENGL_INIT_PARAMS: c_int = 2;
const PARAM_OPENGL_FBO: c_int = 3;
const PARAM_FLIP_Y: c_int = 4;
const PARAM_BLOCK_FOR_TARGET_TIME: c_int = 12;
const UPDATE_FRAME: u64 = 1;
const EVENT_SHUTDOWN: c_int = 1;
const EVENT_END_FILE: c_int = 7;
const EVENT_FILE_LOADED: c_int = 8;
const END_FILE_ERROR: c_int = 4;
const GL_RGBA8: c_int = 0x8058;
// How many buffers a video's drawn into in turn (one shown, one maybe still read, one drawn).
const BUFFERS: usize = 3;

unsafe extern "C" fn gl_proc(_: *mut c_void, name: *const c_char) -> *mut c_void {
    let name = unsafe { CStr::from_ptr(name) }.to_string_lossy();
    crate::gl::proc_address(&name) as *mut c_void
}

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
            wakeup: sym!("mpv_wakeup"),
            terminate_destroy: sym!("mpv_terminate_destroy"),
            render_context_create: sym!("mpv_render_context_create"),
            render_context_set_update_callback: sym!("mpv_render_context_set_update_callback"),
            render_context_update: sym!("mpv_render_context_update"),
            render_context_render: sym!("mpv_render_context_render"),
            render_context_report_swap: sym!("mpv_render_context_report_swap"),
            render_context_free: sym!("mpv_render_context_free"),
        })
    })
    .as_ref()
}

/// libmpv's there (web views' pages are told to give their video to mpv only then).
pub fn available() -> bool {
    lib().is_some()
}

fn cstr(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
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

// What a video's mpv threads (its update callback, its state thread) and salir's share.
#[derive(Default)]
struct Inner {
    quit: bool,
    frame: bool,     // mpv has a new frame to render (its update callback)
    version: u64,    // the state's, each time it's read again
    state: String,   // mpv's state, as the page has it (JSON)
    stats: String,   // its numbers, for the page's stats overlay (JSON)
    rendered: u64,   // frames drawn
    shown: VecDeque<Instant>, // when the last second's were drawn
    // Stutters: a new frame later than the video's cadence allows (how long ago, how long).
    stutters: VecDeque<(Instant, f64)>,
}

struct Shared {
    inner: Mutex<Inner>,
}

// mpv's handle, given to the state thread.
struct Handle(*mut c_void);
unsafe impl Send for Handle {}

unsafe extern "C" fn on_update(shared: *mut c_void) {
    let shared = unsafe { &*(shared as *const Shared) };
    shared.inner.lock().unwrap().frame = true;
    crate::app::schedule_pump(0); // (salir's loop woken: read_pages draws the window again)
}

/// Where a video goes in its web view, in the page's pixels (CSS pixels times its
/// devicePixelRatio: the screen's scale, the page's zoom): the picture (`video`: x, y, w, h, the
/// element's object-fit applied) and what it's cut to (`clip`: the element's box, and its frames';
/// where the page's key colour is made clear); and the page's scroll as they were measured (None:
/// it stays put as the page scrolls, fixed): drawn moved by as much as the page has scrolled since
/// (its scroll's the compositor's, at once; the page's script measures it a frame or two later).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Place {
    pub video: [f32; 4],
    pub clip: [f32; 4],
    pub scroll: Option<[f32; 2]>,
}

/// A video, a web view's page's (its frame's, the page's number for it).
pub struct Video {
    pub frame: String,
    pub id: i32,
    mpv: *mut c_void,
    url: CString,
    render: *mut c_void, // (made in draw(), salir's GL context current: then the address loaded)
    gl: Option<Rc<Gl>>,
    shared: Arc<Shared>,
    state_thread: Option<std::thread::JoinHandle<()>>,
    pub place: Option<Place>,
    buffers: Vec<(Buffer, Layer)>,
    next: usize,
    shown: Option<usize>,
    sent: u64,
    last_frame: Option<Instant>,
    fps: f64, // the video's, for its cadence (stutters)
    // Its sound: the page's volume (0..100) and mute, and its tab's (web.rs: a scale, muted).
    page_volume: f64,
    page_mute: bool,
    tab_volume: f64,
    tab_muted: bool,
    /// Its window's screen's time between refreshes (ms): a frame's held a whole number of them.
    pub refresh_ms: f64,
    error: Option<String>,
    // Its key colour's edges in its page's last frame (found()): top, bottom (page pixels), and
    // whether each is the frame's own edge (cut there: not the element's).
    edges: Option<(f32, f32, bool, bool)>,
    // Its page's cookies, for mpv (cookies()): loaded once they're there (or a moment's gone).
    cookies: Option<Arc<CookieJar>>,
    made: Instant,
}

// A page's profile's cookies, all of them (ffmpeg gives a request only those of its domain, as a
// browser does: a video's server's, its segments' others'), in a file mpv reads (Netscape's form:
// cookies-file), yours alone, in the runtime folder, gone with its video. Sites whose videos need
// the page's cookies (TikTok's: 403 without its token; a logged-in site's) play.
pub struct CookieJar {
    lines: Mutex<Vec<String>>,
    ready: std::sync::atomic::AtomicBool,
    path: std::path::PathBuf,
}

impl CookieJar {
    fn write(&self) {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let lines = self.lines.lock().unwrap();
        let ok = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&self.path).and_then(|mut f| {
            f.write_all(b"# Netscape HTTP Cookie File\n")?;
            for l in lines.iter() {
                f.write_all(l.as_bytes())?;
            }
            Ok(())
        });
        if ok.is_ok() {
            self.ready.store(true, std::sync::atomic::Ordering::Release);
        }
    }
}

impl Drop for CookieJar {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

wrap_cookie_visitor! {
    struct CollectCookies {
        jar: Arc<CookieJar>,
    }

    impl CookieVisitor {
        fn visit(&self, cookie: Option<&cef::Cookie>, count: ::std::os::raw::c_int, total: ::std::os::raw::c_int, _delete: Option<&mut ::std::os::raw::c_int>) -> ::std::os::raw::c_int {
            if let Some(c) = cookie {
                let domain = c.domain.to_string();
                let clean = |t: String| t.replace(['\t', '\n', '\r'], "");
                // (Seconds since 1970: CEF's are microseconds since 1601. None: the session's, 0.)
                let expires = if c.has_expires != 0 { (c.expires.val / 1_000_000 - 11_644_473_600).max(1) } else { 0 };
                let line = format!("{}\t{}\t{}\t{}\t{}\t{}\t{}\n", clean(domain.clone()), if domain.starts_with('.') { "TRUE" } else { "FALSE" }, clean(c.path.to_string()), if c.secure != 0 { "TRUE" } else { "FALSE" }, expires, clean(c.name.to_string()), clean(c.value.to_string()));
                self.jar.lines.lock().unwrap().push(line);
            }
            if count + 1 >= total {
                self.jar.write();
            }
            1
        }
    }
}

impl Video {
    /// Its page's cookies (its view's browser's profile's) asked for, for mpv (see CookieJar).
    pub fn cookies(&mut self, browser: Option<&cef::Browser>) {
        use cef::{ImplBrowser, ImplBrowserHost, ImplCookieManager, ImplRequestContext};
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let Some(manager) = browser.and_then(|b| b.host()).and_then(|h| h.request_context()).and_then(|c| c.cookie_manager(None)) else { return };
        let dir = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        // (Those a salir that's gone left (killed: not tidied), taken away, once.)
        static TIDIED: std::sync::Once = std::sync::Once::new();
        TIDIED.call_once(|| {
            for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let Some(pid) = name.strip_prefix("salir-mpv-cookies-").and_then(|r| r.split('-').next()).and_then(|p| p.parse::<u32>().ok()) else { continue };
                if pid != std::process::id() && !std::path::Path::new(&format!("/proc/{pid}")).exists() {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        });
        let path = dir.join(format!("salir-mpv-cookies-{}-{}.txt", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        let jar = Arc::new(CookieJar { lines: Mutex::new(vec![]), ready: false.into(), path });
        let mut visitor = CollectCookies::new(jar.clone());
        if manager.visit_all_cookies(Some(&mut visitor)) != 0 {
            self.cookies = Some(jar);
        }
    }
    /// mpv for `url` (http(s) only), its sound playing from here, its picture drawn once there's a
    /// GL context (draw()).
    pub fn new(frame: &str, id: i32, url: &str, referrer: &str, agent: &str, languages: &str) -> Option<Video> {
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
                ("input-default-bindings", "no"), ("input-vo-keyboard", "no"), ("vo", "libmpv"), ("keep-open", "yes"),
                ("idle", "yes"), ("pause", "yes"), ("audio-client-name", "Browser"), ("cache", "yes"), ("demuxer-max-bytes", "64MiB"),
                ("hwdec", "auto"), // (decoded on the GPU, kept there for the renderer: NVDEC's, VA-API's)
                // (An HLS playlist's segments: by these protocols only, a file of any name: some are
                // disguised, ".image" on an image host. Its protocols are the network's: no file of
                // the machine's, which the names' check guards against.)
                ("demuxer-lavf-o", "protocol_whitelist=[http,https,tls,tcp,crypto,hls,httpproxy],allowed_segment_extensions=ALL,extension_picky=0"), ("load-unsafe-playlists", "no"),
            ] {
                opt(k, v);
            }
            if !agent.is_empty() {
                opt("user-agent", agent);
            }
            if !referrer.is_empty() {
                opt("referrer", referrer);
            }
            // The page's languages, as a browser asks for them (some servers refuse a request
            // without: a bot's): "en-US,en;q=0.9".
            // (Each with a region followed by its language, as Chrome has them: "en-US" is "en-US,en".)
            let mut langs: Vec<String> = vec![];
            for l in languages.split(',').map(str::trim).filter(|l| !l.is_empty() && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')).take(6) {
                for l in [Some(l), l.split_once('-').map(|(base, _)| base)].into_iter().flatten() {
                    if !langs.iter().any(|x| x.eq_ignore_ascii_case(l)) {
                        langs.push(l.to_string());
                    }
                }
            }
            let header = langs.iter().enumerate().map(|(i, l)| if i == 0 { l.to_string() } else { format!("{l};q={:.1}", 1.0 - 0.1 * i as f64) }).collect::<Vec<_>>().join(",");
            // ("-append": one header, as it is; the list's own form splits at its commas.)
            let header = format!("Accept-Language: {}", if header.is_empty() { "en-US,en;q=0.9" } else { &header });
            trace!("mpv video {id}: {header} (the page's: {languages:?})");
            // SALIR_MPV_LOG=path: mpv's log there (verbose). SALIR_MPV_AO=null: no sound (tests).
            // SALIR_MPV_HWDEC: another way to decode. SALIR_MPV_SYNC=display: frames timed by the
            // screen's refreshes (mpv's display sync), not by the sound.
            if let Ok(path) = std::env::var("SALIR_MPV_LOG") {
                opt("log-file", &path);
                opt("msg-level", "all=v");
            }
            if let Ok(ao) = std::env::var("SALIR_MPV_AO") {
                opt("ao", &ao);
            }
            if let Ok(h) = std::env::var("SALIR_MPV_HWDEC") {
                opt("hwdec", &h);
            }
            if std::env::var("SALIR_MPV_SYNC").as_deref() == Ok("display") {
                opt("video-sync", "display-resample");
            }
            if (l.initialize)(mpv) < 0 {
                (l.terminate_destroy)(mpv);
                return None;
            }
            // ("change-list": one header, as it is; the option's own form splits at its commas, and
            // its "-append" isn't libmpv's.)
            let (cl, name, add, h) = (cstr("change-list"), cstr("http-header-fields"), cstr("append"), cstr(&header));
            let args = [cl.as_ptr(), name.as_ptr(), add.as_ptr(), h.as_ptr(), std::ptr::null()];
            (l.command)(mpv, args.as_ptr());
            trace!("mpv video {id}: headers {:?}", get(l, mpv, "http-header-fields"));
            let shared = Arc::new(Shared { inner: Mutex::new(Inner::default()) });
            let state_thread = {
                let (h, shared) = (Handle(mpv), shared.clone());
                std::thread::Builder::new().name("salir-mpv-state".into()).spawn(move || state_thread(h, shared)).ok()
            };
            trace!("mpv video {id}: {url}");
            Some(Video { frame: frame.to_string(), id, mpv, url: cstr(url), render: std::ptr::null_mut(), gl: None, shared, state_thread, place: None, buffers: vec![], next: 0, shown: None, sent: 0, last_frame: None, fps: 0.0, page_volume: 100.0, page_mute: false, tab_volume: 1.0, tab_muted: false, refresh_ms: 1000.0 / 60.0, error: None, edges: None, cookies: None, made: Instant::now() })
        }
    }

    /// A command the page's player needs (seek, frame steps, stop, another http(s) address), nothing else.
    pub fn command(&self, args: &[String]) {
        let Some(l) = lib() else { return };
        let allowed = match args.first().map(String::as_str) {
            Some("seek") | Some("frame-step") | Some("frame-back-step") | Some("stop") => true,
            Some("loadfile") => args.get(1).is_some_and(|u| u.starts_with("http://") || u.starts_with("https://")),
            _ => false,
        };
        if !allowed {
            return;
        }
        let c: Vec<CString> = args.iter().map(|a| cstr(a)).collect();
        let ptrs: Vec<*const c_char> = c.iter().map(|a| a.as_ptr()).chain([std::ptr::null()]).collect();
        unsafe { (l.command)(self.mpv, ptrs.as_ptr()) };
    }

    /// A property the page's player sets (pause, volume, mute, speed, loop), nothing else. (Its
    /// volume and mute: as its tab's allow.)
    pub fn set(&mut self, name: &str, value: &str) {
        match name {
            "volume" => {
                self.page_volume = value.parse().unwrap_or(100.0);
                self.sound();
            }
            "mute" => {
                self.page_mute = value == "yes";
                self.sound();
            }
            "pause" | "speed" | "loop-file" => self.property(name, value),
            _ => {}
        }
    }

    /// Its tab's volume (0..1) and mute.
    pub fn tab_audio(&mut self, volume: f64, muted: bool) {
        (self.tab_volume, self.tab_muted) = (volume, muted);
        self.sound();
    }

    fn sound(&self) {
        self.property("volume", &format!("{:.1}", self.page_volume * self.tab_volume));
        self.property("mute", if self.page_mute || self.tab_muted { "yes" } else { "no" });
    }

    fn property(&self, name: &str, value: &str) {
        let Some(l) = lib() else { return };
        unsafe { (l.set_property_string)(self.mpv, cstr(name).as_ptr(), cstr(value).as_ptr()) };
    }

    /// Its new state, if there's one the page hasn't been told: (state, stats).
    pub fn news(&mut self) -> Option<(String, String)> {
        let i = self.shared.inner.lock().unwrap();
        if i.version == self.sent || i.state.is_empty() {
            return None;
        }
        self.sent = i.version;
        let mut stats: serde_json::Map<String, serde_json::Value> = serde_json::from_str(&i.stats).unwrap_or_default();
        let now = Instant::now();
        stats.insert("rendered".into(), i.rendered.into());
        stats.insert("shown_fps".into(), i.shown.iter().filter(|t| now - **t < Duration::from_secs(1)).count().into());
        let stutters: Vec<serde_json::Value> = i.stutters.iter().map(|(at, gap)| serde_json::json!([(now - *at).as_secs_f64(), gap])).collect();
        stats.insert("stutters".into(), stutters.into());
        stats.insert("renderer".into(), "salir (OpenGL)".into());
        if let Some(e) = &self.error {
            stats.insert("error".into(), e.clone().into());
        }
        Some((i.state.clone(), serde_json::Value::Object(stats).to_string()))
    }

    /// mpv has a frame to draw (the window's to be drawn again).
    pub fn wants_frame(&self) -> bool {
        self.render.is_null() && self.error.is_none() || self.shared.inner.lock().unwrap().frame
    }

    /// Drawn: its render context made (`gl` current), its new frame rendered at its place's size
    /// (`view`: its web view's, window pixels; `scroll`: its page's now, in its pixels), and its
    /// layer put where it goes, cut to its element and its web view. Its keys (where its page's
    /// key colour goes clear), in the page's texture's coordinates (0–1), to `keys`.
    /// (`moving`: its page scrolled lately: where its key colour was found in the page's frame
    /// is where it's drawn; else where its page's script said.)
    #[allow(clippy::too_many_arguments)]
    pub fn draw(&mut self, gl: &Rc<Gl>, gpu: &Gpu, view: Option<[f32; 4]>, page: (u32, u32), scroll: (f32, f32), moving: bool, window: (u32, u32), keys: &mut Vec<[f32; 4]>) {
        let Some(l) = lib() else { return };
        if self.render.is_null() {
            if self.error.is_some() {
                return;
            }
            // (Its page's cookies first (see CookieJar), for a moment at most: none, none come.)
            if let Some(jar) = &self.cookies {
                let ready = jar.ready.load(std::sync::atomic::Ordering::Acquire);
                if !ready && self.made.elapsed() < Duration::from_millis(500) {
                    return;
                }
                if ready {
                    let path = jar.path.to_string_lossy().into_owned();
                    unsafe {
                        (l.set_option_string)(self.mpv, c"cookies".as_ptr(), c"yes".as_ptr());
                        (l.set_option_string)(self.mpv, c"cookies-file".as_ptr(), cstr(&path).as_ptr());
                    }
                }
            }
            gl.make_current();
            let mut init = GlInitParams { get_proc_address: gl_proc, ctx: std::ptr::null_mut() };
            let api = c"opengl";
            let mut params = [RenderParam { kind: PARAM_API_TYPE, data: api.as_ptr() as *mut c_void }, RenderParam { kind: PARAM_OPENGL_INIT_PARAMS, data: &mut init as *mut GlInitParams as *mut c_void }, RenderParam { kind: 0, data: std::ptr::null_mut() }];
            let mut render = std::ptr::null_mut();
            if unsafe { (l.render_context_create)(&mut render, self.mpv, params.as_mut_ptr()) } < 0 {
                self.error = Some("mpv's OpenGL renderer couldn't start".into());
                return;
            }
            self.render = render;
            self.gl = Some(gl.clone());
            unsafe {
                (l.render_context_set_update_callback)(render, Some(on_update), Arc::as_ptr(&self.shared) as *mut c_void);
                // (Its address loaded once there's a renderer: before, mpv has no video output.)
                let args = [c"loadfile".as_ptr(), self.url.as_ptr(), std::ptr::null()];
                (l.command)(self.mpv, args.as_ptr());
            }
            trace!("mpv video {}: drawn by salir (OpenGL)", self.id);
        }
        // Where it goes: its picture, cut to its element and its web view (window pixels).
        let at = self.place.zip(view).and_then(|(p, v)| {
            let (dx, dy) = self.shift(scroll, moving);
            let px = |r: [f32; 4]| [v[0] + r[0] + dx, v[1] + r[1] + dy, r[2], r[3]];
            let (video, clip) = (px(p.video), px(p.clip));
            let cut = intersect(intersect(video, clip)?, v)?;
            Some((video, clip, cut))
        });
        let size = match at {
            Some((video, ..)) => ((video[2].round() as u32).clamp(2, 4096), (video[3].round() as u32).clamp(2, 4096)),
            None => self.buffers.first().map_or((64, 36), |(b, _)| (b.width, b.height)),
        };
        let fresh = std::mem::take(&mut self.shared.inner.lock().unwrap().frame);
        let flags = if fresh { unsafe { (l.render_context_update)(self.render) } } else { 0 };
        if self.buffers.first().is_none_or(|(b, _)| (b.width, b.height) != size) {
            for (mut b, _) in self.buffers.drain(..) {
                gl.drop_buffer(&mut b);
            }
            for _ in 0..BUFFERS {
                match gl.buffer(&gpu.device, size.0, size.1) {
                    Ok(b) => {
                        let layer = gpu.layer(&b.wgpu.as_ref().unwrap().create_view(&Default::default()));
                        self.buffers.push((b, layer));
                    }
                    Err(e) => {
                        eprintln!("salir: a video's buffer: {e}");
                        break;
                    }
                }
            }
            (self.next, self.shown) = (0, None);
        }
        if self.buffers.is_empty() {
            return;
        }
        // A new frame (or a new size: the last one again, at that size).
        if flags & UPDATE_FRAME != 0 || self.shown.is_none() {
            let i = self.next % self.buffers.len();
            let b = &self.buffers[i].0;
            gl.bind(b);
            let mut fbo = GlFbo { fbo: b.fbo as c_int, w: b.width as c_int, h: b.height as c_int, internal_format: GL_RGBA8 };
            let (mut flip, mut block): (c_int, c_int) = (0, 0);
            let mut params = [
                RenderParam { kind: PARAM_OPENGL_FBO, data: &mut fbo as *mut GlFbo as *mut c_void },
                RenderParam { kind: PARAM_FLIP_Y, data: &mut flip as *mut c_int as *mut c_void },
                RenderParam { kind: PARAM_BLOCK_FOR_TARGET_TIME, data: &mut block as *mut c_int as *mut c_void },
                RenderParam { kind: 0, data: std::ptr::null_mut() },
            ];
            unsafe { (l.render_context_render)(self.render, params.as_mut_ptr()) };
            gl.finish();
            (self.shown, self.next) = (Some(i), i + 1);
            if flags & UPDATE_FRAME != 0 {
                self.count_frame();
            }
        }
        // Its layer: the part of its picture that's in its element and its web view.
        let shown = self.shown;
        for (i, (_, layer)) in self.buffers.iter_mut().enumerate() {
            let put = at.filter(|_| Some(i) == shown).map(|(video, _, cut)| {
                let uv = [(cut[0] - video[0]) / video[2], (cut[1] - video[1]) / video[3], (cut[0] + cut[2] - video[0]) / video[2], (cut[1] + cut[3] - video[1]) / video[3]];
                (cut, uv)
            });
            match put {
                // (Not flipped: mpv draws a framebuffer's first row as the picture's top.)
                Some((cut, uv)) => layer.put_cut(&gpu.queue, Some(cut), uv, window, false),
                None => layer.put(&gpu.queue, None, window, false),
            }
        }
        if let (Some((_, clip, _)), Some(v)) = (at, view) {
            let (pw, ph) = (page.0.max(1) as f32, page.1.max(1) as f32);
            // (2 pixels more each way: an edge between pixels, Chromium paints the pixel it's in a
            // mix of the key colour, left showing: a pink line down the video's side.)
            const EDGE: f32 = 2.0;
            keys.push([(clip[0] - v[0] - EDGE) / pw, (clip[1] - v[1] - EDGE) / ph, (clip[0] + clip[2] - v[0] + EDGE) / pw, (clip[1] + clip[3] - v[1] + EDGE) / ph]);
        }
    }

    // How far it's moved from where its page's script measured it (page pixels): as far as its
    // page has scrolled since (`scroll`: as its last frame shows it), and, while it's scrolling,
    // to where its key colour's edges were found in that frame (the scroll as CEF tells it and
    // the frame it's in don't always come in the same order).
    fn shift(&self, scroll: (f32, f32), moving: bool) -> (f32, f32) {
        let Some(p) = self.place else { return (0.0, 0.0) };
        let (dx, dy) = p.scroll.map_or((0.0, 0.0), |s| (s[0] - scroll.0, s[1] - scroll.1));
        let Some((top, bottom, cut_top, cut_bottom)) = self.edges.filter(|_| moving) else { return (dx, dy) };
        let (t, b) = (p.clip[1] + dy, p.clip[1] + p.clip[3] + dy);
        let fix = match ((!cut_top).then_some(top - t), (!cut_bottom).then_some(bottom - b)) {
            (Some(a), Some(b)) if (a - b).abs() <= 3.0 => a,
            (Some(a), None) | (None, Some(a)) => a,
            _ => 0.0, // (they don't agree: something over an edge, or the element cut by a box)
        };
        (dx, dy + if fix.abs() < 400.0 { fix } else { 0.0 })
    }

    /// Where to look for its key colour in its page's frame (page pixels across: columns through
    /// its element), as it's thought to be (`scroll`: as that frame shows it).
    pub fn columns(&self, scroll: (f32, f32), width: u32) -> Vec<u32> {
        let Some(p) = self.place else { return vec![] };
        let (dx, _) = self.shift(scroll, false);
        let (x0, x1) = ((p.clip[0] + dx).max(0.0), (p.clip[0] + p.clip[2] + dx).min(width as f32 - 1.0));
        if x1 <= x0 {
            return vec![];
        }
        [0.2, 0.5, 0.8].iter().map(|f| (x0 + (x1 - x0) * f) as u32).collect()
    }

    /// Its key colour's edges in its page's frame: `columns` (each at its x, top to bottom), near
    /// where it's thought to be (`scroll`: as that frame shows it).
    pub fn found(&mut self, columns: &[(u32, &[[u8; 4]])], scroll: (f32, f32)) {
        self.edges = None;
        let Some(p) = self.place else { return };
        let (_, dy) = self.shift(scroll, false);
        let (mut top, mut bottom) = (f32::MAX, f32::MIN);
        let mut h = 0;
        for (_, col) in columns {
            h = col.len();
            let (from, to) = (((p.clip[1] + dy - 600.0).max(0.0)) as usize, ((p.clip[1] + p.clip[3] + dy + 600.0) as usize).min(col.len()));
            // (The key colour, or a see-through grey over it: a control bar's shadow. BGRA.)
            let key = |c: &[u8; 4]| c[2] >= 150 && c[0] >= 150 && c[2].abs_diff(c[0]) <= 16 && c[2].saturating_sub(c[1]) >= 120;
            if let Some(y) = (from..to).find(|&y| key(&col[y])) {
                top = top.min(y as f32);
            }
            if let Some(y) = (from..to).rev().find(|&y| key(&col[y])) {
                bottom = bottom.max(y as f32 + 1.0);
            }
        }
        if top <= bottom {
            self.edges = Some((top, bottom, top <= 0.0, bottom >= h as f32));
        }
    }

    /// After the window's frame was shown with it (mpv's timing: the screen's refreshes).
    pub fn swapped(&self) {
        if let Some(l) = lib()
            && !self.render.is_null()
        {
            unsafe { (l.render_context_report_swap)(self.render) };
        }
    }

    // A frame drawn: counted; a stutter if it came later than the video's cadence allows.
    fn count_frame(&mut self) {
        let now = Instant::now();
        let mut i = self.shared.inner.lock().unwrap();
        i.rendered += 1;
        i.shown.push_back(now);
        while i.shown.front().is_some_and(|t| now - *t > Duration::from_secs(1)) {
            i.shown.pop_front();
        }
        if let Some(last) = self.last_frame {
            let gap = (now - last).as_secs_f64() * 1000.0;
            // (A frame's held a whole number of refreshes: its time, rounded up to them, is as long as
            // it's ever due to be (60 fps on 100 Hz: 20 ms; 24 fps on 60 Hz: 50); a refresh more is seen.)
            let cadence = if self.fps > 1.0 { 1000.0 / self.fps } else { 0.0 };
            let due = (cadence / self.refresh_ms).ceil() * self.refresh_ms;
            if cadence > 0.0 && gap > due + self.refresh_ms * 0.5 && gap < 2000.0 {
                i.stutters.push_back((now, gap));
                if std::env::var_os("SALIR_MPV_DEBUG").is_some() {
                    eprintln!("salir: mpv video {}: a stutter, {gap:.0} ms", self.id);
                }
            }
        }
        if std::env::var_os("SALIR_MPV_DEBUG").is_some() && i.rendered % 300 == 0 {
            eprintln!("salir: mpv video {}: {} frames drawn, {} in the last second, its fps {:.2}, {} stutters in the last minute", self.id, i.rendered, i.shown.len(), self.fps, i.stutters.len());
        }
        while i.stutters.front().is_some_and(|(t, _)| now - *t > Duration::from_secs(60)) {
            i.stutters.pop_front();
        }
        if let Some(fps) = serde_json::from_str::<serde_json::Value>(&i.stats).ok().and_then(|s| s["container-fps"].as_str().and_then(|f| f.parse::<f64>().ok())) {
            let speed = serde_json::from_str::<serde_json::Value>(&i.stats).ok().and_then(|s| s["speed"].as_str().and_then(|f| f.parse::<f64>().ok())).unwrap_or(1.0);
            self.fps = fps * speed;
        }
        let paused = i.state.contains("\"pause\":\"yes\"") || i.state.contains("\"paused-for-cache\":\"yes\"") || i.state.contains("\"seeking\":\"yes\"");
        self.last_frame = (!paused).then_some(now);
    }

    /// Its layers, to compose (under its page's).
    pub fn layers(&self) -> impl Iterator<Item = &Layer> {
        self.buffers.iter().map(|(_, l)| l)
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        let Some(l) = lib() else { return };
        self.shared.inner.lock().unwrap().quit = true;
        unsafe { (l.wakeup)(self.mpv) };
        if let Some(t) = self.state_thread.take() {
            let _ = t.join();
        }
        if let Some(gl) = &self.gl {
            gl.make_current();
            for (mut b, _) in self.buffers.drain(..) {
                gl.drop_buffer(&mut b);
            }
            if !self.render.is_null() {
                unsafe { (l.render_context_free)(self.render) };
            }
        }
        unsafe { (l.terminate_destroy)(self.mpv) };
        trace!("mpv video {}: closed", self.id);
    }
}

fn intersect(a: [f32; 4], b: [f32; 4]) -> Option<[f32; 4]> {
    let (x0, y0) = (a[0].max(b[0]), a[1].max(b[1]));
    let (x1, y1) = ((a[0] + a[2]).min(b[0] + b[2]), (a[1] + a[3]).min(b[1] + b[3]));
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1 - x0, y1 - y0])
}

// A video's state thread: mpv's events (file loaded, failed), its state every 100 ms and its stats
// every 500 ms, kept for the page (salir's thread never waits on mpv).
fn state_thread(mpv: Handle, shared: Arc<Shared>) {
    let Some(l) = lib() else { return };
    let mpv = mpv.0;
    let (mut loaded, mut error, mut stats_at) = (false, None::<String>, Instant::now() - Duration::from_secs(1));
    loop {
        if shared.inner.lock().unwrap().quit {
            return;
        }
        unsafe {
            let mut wait = 0.1;
            loop {
                let e = &*(l.wait_event)(mpv, wait);
                wait = 0.0;
                match e.event_id {
                    0 => break,
                    EVENT_SHUTDOWN => return,
                    EVENT_FILE_LOADED => loaded = true,
                    EVENT_END_FILE if !e.data.is_null() => {
                        let end = &*(e.data as *const EndFile);
                        if end.reason == END_FILE_ERROR {
                            error = Some(format!("mpv couldn't play it ({})", end.error));
                        }
                    }
                    _ => {}
                }
            }
        }
        if shared.inner.lock().unwrap().quit {
            return;
        }
        let mut out = serde_json::Map::new();
        for name in ["time-pos", "duration", "pause", "eof-reached", "dwidth", "dheight", "paused-for-cache", "seeking", "demuxer-cache-time", "core-idle", "seekable", "frame-drop-count", "decoder-frame-drop-count"] {
            if let Some(v) = get(l, mpv, name) {
                out.insert(name.to_string(), serde_json::Value::String(v));
            }
        }
        out.insert("loaded".into(), loaded.into());
        if let Some(e) = &error {
            out.insert("error".into(), e.clone().into());
        }
        let state = serde_json::Value::Object(out).to_string();
        let stats = (stats_at.elapsed() >= Duration::from_millis(500)).then(|| {
            stats_at = Instant::now();
            let mut out = serde_json::Map::new();
            for name in ["video-codec", "audio-codec-name", "hwdec-current", "video-params/w", "video-params/h", "container-fps", "estimated-vf-fps", "video-bitrate", "audio-bitrate", "frame-drop-count", "decoder-frame-drop-count", "demuxer-cache-duration", "avsync", "video-params/pixelformat", "file-format", "speed", "display-fps", "mistimed-frame-count", "vo-delayed-frame-count"] {
                if let Some(v) = get(l, mpv, name) {
                    out.insert(name.to_string(), v.into());
                }
            }
            serde_json::Value::Object(out).to_string()
        });
        {
            let mut i = shared.inner.lock().unwrap();
            i.state = state;
            if let Some(s) = stats {
                i.stats = s;
            }
            i.version += 1;
        }
        crate::app::schedule_pump(0); // (read_pages tells the page)
    }
}

/// A message from a web view's page (its frame `frame`) about its video `id` (MESSAGE).
#[allow(clippy::too_many_arguments)]
pub fn message(shared: &crate::browser::Shared, frame: &str, op: &str, id: i32, a: &str, b: &str, c: &str, d: &str) {
    let mut st = shared.state.borrow_mut();
    let browser = st.browser.clone();
    let Some(web) = &mut st.web else { return };
    let found = web.videos.iter().position(|v| v.frame == frame && v.id == id);
    match (op, found) {
        ("create", None) => {
            if let Some(mut v) = Video::new(frame, id, a, b, c, d) {
                v.cookies(browser.as_ref());
                v.tab_audio(web.volume.unwrap_or(1.0), web.muted);
                web.videos.push(v);
                st.painted = true; // (drawn: its renderer made there)
            }
        }
        ("command", Some(i)) => web.videos[i].command(&serde_json::from_str::<Vec<String>>(a).unwrap_or_default()),
        ("set", Some(i)) => web.videos[i].set(a, b),
        ("place", Some(i)) => {
            let v: serde_json::Value = serde_json::from_str(a).unwrap_or_default();
            let rect = |k: &str| -> Option<[f32; 4]> {
                let r = v.get(k)?.as_array()?;
                let n: Vec<f32> = r.iter().filter_map(|x| x.as_f64().map(|f| f as f32)).collect();
                (n.len() == 4 && n.iter().all(|f| f.is_finite())).then(|| [n[0], n[1], n[2], n[3]])
            };
            let scroll = v.get("scroll").and_then(|s| s.as_array()).map(|s| s.iter().filter_map(|x| x.as_f64().map(|f| f as f32)).collect::<Vec<f32>>()).filter(|s| s.len() == 2 && s.iter().all(|f| f.is_finite())).map(|s| [s[0], s[1]]);
            let place = rect("video").zip(rect("clip")).map(|(video, clip)| Place { video, clip, scroll });
            if web.videos[i].place != place {
                web.videos[i].place = place;
                st.painted = true;
            }
        }
        ("destroy", Some(i)) => {
            web.videos.remove(i);
            st.painted = true;
        }
        _ => {}
    }
}
