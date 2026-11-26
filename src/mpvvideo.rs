//! Video Chromium can't play (H.264, AAC, HEVC: CEF's builds have no such codecs) played by
//! mpv, into the page's own <video> (its controls, captions, CSS all the site's still): in a
//! web view's page process, libmpv (loaded when first needed) decodes and renders each frame
//! into memory (decoded on the GPU, NVDEC's, VA-API's, where there's one; rendered by OpenGL,
//! read back: see GpuOut; its software renderer, "rgb0", with SALIR_MPV_GPU=0), and video.js (run in the page before its own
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
use std::sync::{Arc, Condvar, Mutex, OnceLock};

pub const SWITCH: &str = "salir-mpv-video";
/// A video's address, to the browser process: the context menu about to come is over it.
pub const NOTE: &str = "salir-video-note";
/// To a page's frames: the stats overlay of the video last right-clicked, shown or hidden (video.js).
pub const STATS: &str = "salir-video-stats";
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
    render_context_report_swap: unsafe extern "C" fn(*mut c_void),
    render_context_get_info: unsafe extern "C" fn(*mut c_void, RenderParam) -> c_int,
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
const PARAM_OPENGL_INIT_PARAMS: c_int = 2;
const PARAM_OPENGL_FBO: c_int = 3;
const PARAM_FLIP_Y: c_int = 4;
const PARAM_BLOCK_FOR_TARGET_TIME: c_int = 12;
const PARAM_NEXT_FRAME_INFO: c_int = 11;
const FRAME_INFO_REPEAT: u64 = 1 << 2;

#[repr(C)]
#[derive(Default)]
struct FrameInfo {
    flags: u64,
    target_time: i64,
}
// The page's refreshes stop coming this long (a hidden tab): mpv's own clock again.
const TICK_LAPSE: std::time::Duration = std::time::Duration::from_millis(150);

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

unsafe extern "C" fn gl_proc(_: *mut c_void, name: *const c_char) -> *mut c_void {
    let name = unsafe { CStr::from_ptr(name) }.to_string_lossy();
    crate::gl::proc_address(&name) as *mut c_void
}
const PARAM_SW_SIZE: c_int = 17;
const PARAM_SW_FORMAT: c_int = 18;
const PARAM_SW_STRIDE: c_int = 19;
const PARAM_SW_POINTER: c_int = 20;
const UPDATE_FRAME: u64 = 1;
const EVENT_END_FILE: c_int = 7;
const EVENT_FILE_LOADED: c_int = 8;
const END_FILE_ERROR: c_int = 4;

// Rendering paced by the page's refreshes (mpv's display sync: SALIR_MPV_SYNC=display), or (else) by
// mpv's own clock, the sound's: each frame rendered as it's due, the page showing the newest at each
// refresh.
fn display_sync() -> bool {
    std::env::var("SALIR_MPV_SYNC").as_deref() == Ok("display")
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
            terminate_destroy: sym!("mpv_terminate_destroy"),
            render_context_create: sym!("mpv_render_context_create"),
            render_context_set_update_callback: sym!("mpv_render_context_set_update_callback"),
            render_context_update: sym!("mpv_render_context_update"),
            render_context_render: sym!("mpv_render_context_render"),
            render_context_free: sym!("mpv_render_context_free"),
            render_context_report_swap: sym!("mpv_render_context_report_swap"),
            render_context_get_info: sym!("mpv_render_context_get_info"),
        })
    })
    .as_ref()
}

/// libmpv's there (the page's script is given these functions only then).
pub fn available() -> bool {
    lib().is_some()
}

// What a player's render thread and the page's share.
struct Shared {
    inner: Mutex<Inner>,
    wake: Condvar,
}

#[derive(Default)]
struct Inner {
    dirty: bool, // mpv has a new frame for the render thread
    tick: bool, // the page's screen refreshed (vsync): a frame for it to be rendered
    last_tick: Option<std::time::Instant>,
    quit: bool,
    max: (i32, i32), // the element's size on screen (pixels): frames no bigger
    // The frames rendered, not yet taken, oldest first (queue_len() at most: the oldest given up past it).
    // (Not just the newest: two ready within one screen refresh, the page took the second, and the
    // first, never shown, was a stutter: often at 1080p, where rendering's less even.)
    queue: std::collections::VecDeque<Rendered>,
    spare: Vec<Vec<u8>>, // buffers to render into again
    posted: bool, // the page told of a frame (its task posted), not yet taken
    rendered: u64,
    render_us: u64, // the render thread's time, all frames
    skipped: u64, // frames rendered and replaced before the page took them
    repeats: u64, // refreshes mpv repeated a frame at (display sync), not rendered again
    gpu: bool, // rendered on the GPU
    last_ready: Option<std::time::Instant>,
    max_render_gap_us: u64, // the longest time between two frames ready (since stats were last read)
    max_wait_us: u64, // the longest a frame waited for the page to take it
    // mpv's state and stats as the page asks for them, kept by the state thread (the page's thread
    // never waits on mpv: its lock, held while it works, cost the page refreshes).
    state_json: String,
    stats_json: String,
}

// mpv's handle, given to the render thread (its render context is made and used there).
struct Handles(*mut c_void);
unsafe impl Send for Handles {}

// A frame rendered: RGBX, tight, w×h; its number, when it was ready, and the time since the one before.
struct Rendered {
    data: Vec<u8>,
    w: i32,
    h: i32,
    seq: u64,
    ready: std::time::Instant,
    gap_us: u64,
}

// (SALIR_MPV_QUEUE: another length, to compare; 1, only the newest kept.)
fn queue_len() -> usize {
    static N: OnceLock<usize> = OnceLock::new();
    *N.get_or_init(|| std::env::var("SALIR_MPV_QUEUE").ok().and_then(|v| v.parse().ok()).unwrap_or(3).max(1))
}

struct Player {
    mpv: *mut c_void,
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
    state_thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shared.inner.lock().unwrap().quit = true;
        self.shared.wake.notify_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        if let Some(t) = self.state_thread.take() {
            let _ = t.join();
        }
        if let Some(l) = lib() {
            unsafe { (l.terminate_destroy)(self.mpv) };
        }
    }
}

unsafe extern "C" fn on_update(shared: *mut c_void) {
    let shared = unsafe { &*(shared as *const Shared) };
    shared.inner.lock().unwrap().dirty = true;
    shared.wake.notify_one();
}

// A player's render thread: each new frame of mpv's rendered (converted, scaled to the element's
// size) off the page's thread, the newest kept for the page to take. On the GPU where it can be
// (an EGL context of its own: mpv's OpenGL renderer, the decoder's frames on the GPU too, NVDEC's,
// VA-API's: only the finished frame read back); else by mpv's software renderer.
fn render_thread(id: i32, mpv: Handles, shared: Arc<Shared>, url: CString) {
    let Some(l) = lib() else { return };
    let mpv = mpv.0;
    let gpu = GpuOut::new();
    let render = unsafe {
        let mut render = std::ptr::null_mut();
        let made = match &gpu {
            Some(_) => {
                let mut init = GlInitParams { get_proc_address: gl_proc, ctx: std::ptr::null_mut() };
                let api = c"opengl";
                let mut params = [RenderParam { kind: PARAM_API_TYPE, data: api.as_ptr() as *mut c_void }, RenderParam { kind: PARAM_OPENGL_INIT_PARAMS, data: &mut init as *mut GlInitParams as *mut c_void }, RenderParam { kind: 0, data: std::ptr::null_mut() }];
                (l.render_context_create)(&mut render, mpv, params.as_mut_ptr()) >= 0
            }
            None => false,
        };
        let gpu_ok = made;
        if !made {
            let sw = c"sw";
            let mut params = [RenderParam { kind: PARAM_API_TYPE, data: sw.as_ptr() as *mut c_void }, RenderParam { kind: 0, data: std::ptr::null_mut() }];
            if (l.render_context_create)(&mut render, mpv, params.as_mut_ptr()) < 0 {
                return;
            }
        }
        // (Decoded on the GPU and kept there for its renderer; or decoded on it and copied back for the CPU's.)
        let hwdec = std::env::var("SALIR_MPV_HWDEC").ok().map(|h| cstr(&h)); // (tests: another way to decode)
        (l.set_property_string)(mpv, c"hwdec".as_ptr(), hwdec.as_ref().map_or(if gpu_ok { c"auto".as_ptr() } else { c"auto-copy".as_ptr() }, |h| h.as_ptr()));
        shared.inner.lock().unwrap().gpu = gpu_ok;
        trace!("mpv video {id}: rendered {}", if gpu_ok { "on the GPU (OpenGL)" } else { "by the CPU" });
        (l.render_context_set_update_callback)(render, Some(on_update), Arc::as_ptr(&shared) as *mut c_void);
        // Its address loaded once there's a renderer (before, mpv finds no video output: sound only).
        let args = [c"loadfile".as_ptr(), url.as_ptr(), std::ptr::null()];
        (l.command)(mpv, args.as_ptr());
        render
    };
    let mut gpu = gpu.filter(|_| shared.inner.lock().unwrap().gpu);
    let mut tiny = Vec::new(); // (a repeated frame's render: 16×16, thrown away)
    loop {
        // Driven by the page's screen refreshes while they come (mpv's display sync: each refresh,
        // the frame for it, as mpv's own window has it, never two at one refresh, none missed); else
        // (a hidden tab: no refreshes) by mpv's own clock, as each frame's due.
        let (max, driven) = {
            let mut i = shared.inner.lock().unwrap();
            loop {
                let driven = display_sync() && i.last_tick.is_some_and(|t| t.elapsed() < TICK_LAPSE);
                if i.quit || i.tick || (!driven && i.dirty) {
                    break;
                }
                i = shared.wake.wait_timeout(i, TICK_LAPSE).unwrap().0;
            }
            if i.quit {
                break;
            }
            let driven = std::mem::take(&mut i.tick) && display_sync();
            i.dirty = false;
            (i.max, driven)
        };
        let started = std::time::Instant::now();
        if unsafe { (l.render_context_update)(render) } & UPDATE_FRAME == 0 {
            if driven {
                unsafe { (l.render_context_report_swap)(render) };
            }
            continue;
        }
        // The same frame again (display sync, at another refresh): mpv's to render (its timing), but
        // tiny, and the page's picture left as it is (not the whole frame converted and copied again).
        let mut info = FrameInfo::default();
        unsafe { (l.render_context_get_info)(render, RenderParam { kind: PARAM_NEXT_FRAME_INFO, data: &mut info as *mut FrameInfo as *mut c_void }) };
        if driven && gpu.is_some() && info.flags & FRAME_INFO_REPEAT != 0 {
            let mut scratch = std::mem::take(&mut tiny);
            match &mut gpu {
                Some(g) => g.repeat(l, render),
                None => {
                    render_sw(l, render, 16, 16, 64, false, &mut scratch);
                }
            }
            tiny = scratch;
            unsafe { (l.render_context_report_swap)(render) };
            shared.inner.lock().unwrap().repeats += 1;
            continue;
        }
        let size = || -> Option<(i32, i32)> { Some((get(l, mpv, "dwidth")?.parse().ok()?, get(l, mpv, "dheight")?.parse().ok()?)) };
        let Some((vw, vh)) = size().filter(|(w, h)| *w > 0 && *h > 0) else { continue };
        let scale = (max.0.max(16) as f64 / vw as f64).min(max.1.max(16) as f64 / vh as f64).min(1.0);
        // (Its width a multiple of 16: rows of a multiple of 64 bytes, tight, as mpv renders fastest.)
        let (w, h) = (((vw as f64 * scale) as i32 & !15).max(16), ((vh as f64 * scale) as i32 & !1).max(2));
        let stride = w as usize * 4;
        let mut buf = shared.inner.lock().unwrap().spare.pop().unwrap_or_default();
        let shown = match &mut gpu {
            Some(g) => g.render(l, render, w, h, !driven, &mut buf),
            None => render_sw(l, render, w, h, stride, !driven, &mut buf).then_some((w, h)),
        };
        if driven {
            unsafe { (l.render_context_report_swap)(render) }; // (its refresh: mpv's vsync)
        }
        let Some((w, h)) = shown else {
            shared.inner.lock().unwrap().spare.push(buf);
            continue;
        };
        let mut i = shared.inner.lock().unwrap();
        i.rendered += 1;
        i.render_us += started.elapsed().as_micros() as u64;
        let now = std::time::Instant::now();
        let gap_us = i.last_ready.map_or(0, |last| (now - last).as_micros() as u64);
        i.max_render_gap_us = i.max_render_gap_us.max(gap_us);
        let seq = i.rendered;
        i.queue.push_back(Rendered { data: buf, w, h, seq, ready: now, gap_us });
        while i.queue.len() > queue_len() {
            let old = i.queue.pop_front().unwrap();
            i.skipped += 1;
            if i.spare.len() < 4 {
                i.spare.push(old.data);
            }
        }
        i.last_ready = Some(now);
        // The page told at once (not at its next animation frame: a frame a refresh late, now and then).
        if !std::mem::replace(&mut i.posted, true) {
            drop(i);
            post_task(ThreadId::RENDERER, Some(&mut FrameTask::new(id)));
        }
    }
    // (Freed here, its context current: before mpv itself, which the page's thread ends.)
    unsafe { (l.render_context_free)(render) };
    drop(gpu);
}

// mpv's software renderer into `buf` (RGBX, tight, made opaque).
fn render_sw(l: &Lib, render: *mut c_void, w: i32, h: i32, stride: usize, block: bool, buf: &mut Vec<u8>) -> bool {
    buf.resize(stride * h as usize + 64, 0);
    let off = buf.as_ptr().align_offset(64);
    let ptr = unsafe { buf.as_mut_ptr().add(off) };
    let mut size = [w, h];
    let mut stride_v = stride;
    let format = c"rgb0";
    let mut block: c_int = block as c_int;
    let mut params = [
        RenderParam { kind: PARAM_SW_SIZE, data: size.as_mut_ptr() as *mut c_void },
        RenderParam { kind: PARAM_SW_FORMAT, data: format.as_ptr() as *mut c_void },
        RenderParam { kind: PARAM_SW_STRIDE, data: &mut stride_v as *mut usize as *mut c_void },
        RenderParam { kind: PARAM_SW_POINTER, data: ptr as *mut c_void },
        RenderParam { kind: PARAM_BLOCK_FOR_TARGET_TIME, data: &mut block as *mut c_int as *mut c_void },
        RenderParam { kind: 0, data: std::ptr::null_mut() },
    ];
    if unsafe { (l.render_context_render)(render, params.as_mut_ptr()) } < 0 {
        return false;
    }
    // Tight, from its start; its "0" bytes made opaque (Chromium takes RGBX's fourth byte as alpha).
    if off > 0 {
        buf.copy_within(off..off + stride * h as usize, 0);
    }
    buf.truncate(stride * h as usize);
    for px in buf.chunks_exact_mut(4) {
        px[3] = 255;
    }
    true
}

// The GPU's way: an EGL context (salir's gl.rs) and a framebuffer mpv renders into, read back.
#[allow(non_snake_case)]
struct GpuOut {
    #[allow(dead_code)] // (kept: its context, current on this thread)
    gl: crate::gl::Gl,
    fbo: u32,
    tex: u32,
    size: (i32, i32),
    // Frames read back without waiting: into one of two pixel buffers, collected a frame later
    // (waiting for the GPU there and then stalled it now and then, a frame 2 or 3 refreshes late).
    pbos: [u32; 2],
    next: usize,
    pending: Option<(usize, *const c_void, i32, i32)>, // (its buffer, its fence, size)
    GenBuffers: unsafe extern "C" fn(i32, *mut u32),
    DeleteBuffers: unsafe extern "C" fn(i32, *const u32),
    BindBuffer: unsafe extern "C" fn(u32, u32),
    BufferData: unsafe extern "C" fn(u32, isize, *const c_void, u32),
    MapBufferRange: unsafe extern "C" fn(u32, isize, isize, u32) -> *mut c_void,
    UnmapBuffer: unsafe extern "C" fn(u32) -> u8,
    FenceSync: unsafe extern "C" fn(u32, u32) -> *const c_void,
    ClientWaitSync: unsafe extern "C" fn(*const c_void, u32, u64) -> u32,
    DeleteSync: unsafe extern "C" fn(*const c_void),
    GenTextures: unsafe extern "C" fn(i32, *mut u32),
    DeleteTextures: unsafe extern "C" fn(i32, *const u32),
    BindTexture: unsafe extern "C" fn(u32, u32),
    TexImage2D: unsafe extern "C" fn(u32, i32, i32, i32, i32, i32, u32, u32, *const c_void),
    GenFramebuffers: unsafe extern "C" fn(i32, *mut u32),
    DeleteFramebuffers: unsafe extern "C" fn(i32, *const u32),
    BindFramebuffer: unsafe extern "C" fn(u32, u32),
    FramebufferTexture2D: unsafe extern "C" fn(u32, u32, u32, u32, i32),
    ReadPixels: unsafe extern "C" fn(i32, i32, i32, i32, u32, u32, *mut c_void),
    PixelStorei: unsafe extern "C" fn(u32, i32),
}

const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_FRAMEBUFFER: u32 = 0x8D40;
const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
const GL_RGBA: u32 = 0x1908;
const GL_RGBA8: i32 = 0x8058;
const GL_UNSIGNED_BYTE: u32 = 0x1401;
const GL_PACK_ALIGNMENT: u32 = 0x0D05;
const GL_PIXEL_PACK_BUFFER: u32 = 0x88EB;
const GL_STREAM_READ: u32 = 0x88E1;
const GL_MAP_READ_BIT: u32 = 0x0001;
const GL_SYNC_GPU_COMMANDS_COMPLETE: u32 = 0x9117;
const GL_SYNC_FLUSH_COMMANDS_BIT: u32 = 0x0001;
const GL_TIMEOUT_EXPIRED: u32 = 0x911B;
const GL_WAIT_FAILED: u32 = 0x911D;

impl GpuOut {
    fn new() -> Option<GpuOut> {
        // (SALIR_MPV_GPU=0: mpv's software renderer, to compare. The GPU's is smooth since the page's
        // thread stopped waiting on mpv and pages run at their screen's rate: seen so on the user's
        // 100 Hz screen; it was the CPU's while the page missed refreshes.)
        if std::env::var("SALIR_MPV_GPU").as_deref() == Ok("0") {
            return None;
        }
        let gl = crate::gl::Gl::new("").map_err(|e| trace!("mpv video: no GPU context ({e})")).ok()?;
        gl.make_current();
        let f = |name: &str| {
            let p = gl.proc_address(name);
            (!p.is_null()).then_some(p)
        };
        unsafe {
            Some(GpuOut {
                fbo: 0,
                tex: 0,
                size: (0, 0),
                pbos: [0, 0],
                next: 0,
                pending: None,
                GenBuffers: std::mem::transmute(f("glGenBuffers")?),
                DeleteBuffers: std::mem::transmute(f("glDeleteBuffers")?),
                BindBuffer: std::mem::transmute(f("glBindBuffer")?),
                BufferData: std::mem::transmute(f("glBufferData")?),
                MapBufferRange: std::mem::transmute(f("glMapBufferRange")?),
                UnmapBuffer: std::mem::transmute(f("glUnmapBuffer")?),
                FenceSync: std::mem::transmute(f("glFenceSync")?),
                ClientWaitSync: std::mem::transmute(f("glClientWaitSync")?),
                DeleteSync: std::mem::transmute(f("glDeleteSync")?),
                GenTextures: std::mem::transmute(f("glGenTextures")?),
                DeleteTextures: std::mem::transmute(f("glDeleteTextures")?),
                BindTexture: std::mem::transmute(f("glBindTexture")?),
                TexImage2D: std::mem::transmute(f("glTexImage2D")?),
                GenFramebuffers: std::mem::transmute(f("glGenFramebuffers")?),
                DeleteFramebuffers: std::mem::transmute(f("glDeleteFramebuffers")?),
                BindFramebuffer: std::mem::transmute(f("glBindFramebuffer")?),
                FramebufferTexture2D: std::mem::transmute(f("glFramebufferTexture2D")?),
                ReadPixels: std::mem::transmute(f("glReadPixels")?),
                PixelStorei: std::mem::transmute(f("glPixelStorei")?),
                gl,
            })
        }
    }

    // mpv's frame rendered (by mpv's OpenGL renderer, at w × h), its readback begun; the frame
    // before's collected into `buf` (RGBA, tight, top row first): Some((w, h)), or None (none yet).
    fn render(&mut self, l: &Lib, render: *mut c_void, w: i32, h: i32, block: bool, buf: &mut Vec<u8>) -> Option<(i32, i32)> {
        unsafe {
            if self.size != (w, h) {
                if self.fbo != 0 {
                    (self.DeleteFramebuffers)(1, &self.fbo);
                    (self.DeleteTextures)(1, &self.tex);
                }
                (self.GenTextures)(1, &mut self.tex);
                (self.BindTexture)(GL_TEXTURE_2D, self.tex);
                (self.TexImage2D)(GL_TEXTURE_2D, 0, GL_RGBA8, w, h, 0, GL_RGBA, GL_UNSIGNED_BYTE, std::ptr::null());
                (self.GenFramebuffers)(1, &mut self.fbo);
                (self.BindFramebuffer)(GL_FRAMEBUFFER, self.fbo);
                (self.FramebufferTexture2D)(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, self.tex, 0);
                self.size = (w, h);
            }
            if self.pbos[0] == 0 {
                (self.GenBuffers)(2, self.pbos.as_mut_ptr());
            }
            let mut fbo = GlFbo { fbo: self.fbo as c_int, w, h, internal_format: GL_RGBA8 };
            // (Not flipped: the image's top row is GL's row 0, the first read back.)
            let mut flip: c_int = 0;
            let mut block: c_int = block as c_int;
            let mut params = [
                RenderParam { kind: PARAM_OPENGL_FBO, data: &mut fbo as *mut GlFbo as *mut c_void },
                RenderParam { kind: PARAM_FLIP_Y, data: &mut flip as *mut c_int as *mut c_void },
                RenderParam { kind: PARAM_BLOCK_FOR_TARGET_TIME, data: &mut block as *mut c_int as *mut c_void },
                RenderParam { kind: 0, data: std::ptr::null_mut() },
            ];
            if (l.render_context_render)(render, params.as_mut_ptr()) < 0 {
                return None;
            }
            // This frame: into a pixel buffer, not waited for.
            let size = w as isize * h as isize * 4;
            let i = self.next;
            self.next = 1 - i;
            (self.BindFramebuffer)(GL_FRAMEBUFFER, self.fbo);
            (self.BindBuffer)(GL_PIXEL_PACK_BUFFER, self.pbos[i]);
            (self.BufferData)(GL_PIXEL_PACK_BUFFER, size, std::ptr::null(), GL_STREAM_READ);
            (self.PixelStorei)(GL_PACK_ALIGNMENT, 4);
            (self.ReadPixels)(0, 0, w, h, GL_RGBA, GL_UNSIGNED_BYTE, std::ptr::null_mut());
            let fence = (self.FenceSync)(GL_SYNC_GPU_COMMANDS_COMPLETE, 0);
            // The one before: done by now (a frame's time later), copied out.
            let before = self.pending.replace((i, fence, w, h));
            (self.BindBuffer)(GL_PIXEL_PACK_BUFFER, 0);
            let (j, prev_fence, pw, ph) = before?;
            let waited = (self.ClientWaitSync)(prev_fence, GL_SYNC_FLUSH_COMMANDS_BIT, 100_000_000);
            (self.DeleteSync)(prev_fence);
            if waited == GL_TIMEOUT_EXPIRED || waited == GL_WAIT_FAILED {
                return None;
            }
            let psize = pw as usize * ph as usize * 4;
            (self.BindBuffer)(GL_PIXEL_PACK_BUFFER, self.pbos[j]);
            let ptr = (self.MapBufferRange)(GL_PIXEL_PACK_BUFFER, 0, psize as isize, GL_MAP_READ_BIT);
            if ptr.is_null() {
                (self.BindBuffer)(GL_PIXEL_PACK_BUFFER, 0);
                return None;
            }
            buf.clear();
            buf.extend_from_slice(std::slice::from_raw_parts(ptr as *const u8, psize));
            (self.UnmapBuffer)(GL_PIXEL_PACK_BUFFER);
            (self.BindBuffer)(GL_PIXEL_PACK_BUFFER, 0);
            Some((pw, ph))
        }
    }
}

impl GpuOut {
    // A repeated frame: rendered (mpv's timing) into the framebuffer it has, not read back.
    fn repeat(&mut self, l: &Lib, render: *mut c_void) {
        if self.fbo == 0 {
            return;
        }
        let mut fbo = GlFbo { fbo: self.fbo as c_int, w: self.size.0, h: self.size.1, internal_format: GL_RGBA8 };
        let mut block: c_int = 0;
        let mut params = [
            RenderParam { kind: PARAM_OPENGL_FBO, data: &mut fbo as *mut GlFbo as *mut c_void },
            RenderParam { kind: PARAM_BLOCK_FOR_TARGET_TIME, data: &mut block as *mut c_int as *mut c_void },
            RenderParam { kind: 0, data: std::ptr::null_mut() },
        ];
        unsafe { (l.render_context_render)(render, params.as_mut_ptr()) };
    }
}

impl Drop for GpuOut {
    fn drop(&mut self) {
        unsafe {
            if let Some((_, fence, _, _)) = self.pending.take() {
                (self.DeleteSync)(fence);
            }
            if self.pbos[0] != 0 {
                (self.DeleteBuffers)(2, self.pbos.as_ptr());
            }
            if self.fbo != 0 {
                (self.DeleteFramebuffers)(1, &self.fbo);
                (self.DeleteTextures)(1, &self.tex);
            }
        }
    }
}

// A player's state thread: mpv's events (file loaded, failed), its state every 100 ms and its stats
// every 500 ms, kept for the page.
fn state_thread(mpv: Handles, shared: Arc<Shared>) {
    let Some(l) = lib() else { return };
    let mpv = mpv.0;
    let (mut loaded, mut error, mut stats_at) = (false, None::<String>, std::time::Instant::now());
    loop {
        if shared.inner.lock().unwrap().quit {
            return;
        }
        // (Its events: waited for, 100 ms at most, then its state.)
        unsafe {
            let mut wait = 0.1;
            loop {
                let e = &*(l.wait_event)(mpv, wait);
                wait = 0.0;
                match e.event_id {
                    0 => break,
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
        let mut out = serde_json::Map::new();
        for name in ["time-pos", "duration", "pause", "eof-reached", "dwidth", "dheight", "paused-for-cache", "seeking", "demuxer-cache-time", "core-idle", "seekable", "frame-drop-count", "decoder-frame-drop-count"] {
            if let Some(v) = get(l, mpv, name) {
                out.insert(name.to_string(), serde_json::Value::String(v));
            }
        }
        out.insert("loaded".into(), loaded.into());
        if std::env::var_os("SALIR_MPV_DEBUG").is_some() {
            out.insert("debug".into(), true.into()); // (the page's console told of each stutter)
        }
        if let Some(e) = &error {
            out.insert("error".into(), e.clone().into());
        }
        let state = serde_json::Value::Object(out).to_string();
        let stats = (stats_at.elapsed() >= std::time::Duration::from_millis(500)).then(|| {
            stats_at = std::time::Instant::now();
            let mut out = serde_json::Map::new();
            for name in ["video-codec", "audio-codec-name", "hwdec-current", "video-params/w", "video-params/h", "container-fps", "estimated-vf-fps", "video-bitrate", "audio-bitrate", "frame-drop-count", "decoder-frame-drop-count", "demuxer-cache-duration", "avsync", "video-params/pixelformat", "file-format", "speed", "display-fps", "mistimed-frame-count", "vo-delayed-frame-count"] {
                if let Some(v) = get(l, mpv, name) {
                    out.insert(name.to_string(), v.into());
                }
            }
            out
        });
        let mut i = shared.inner.lock().unwrap();
        i.state_json = state;
        if let Some(mut out) = stats {
            out.insert("rendered".into(), i.rendered.into());
            out.insert("gpu".into(), i.gpu.into());
            out.insert("skipped".into(), i.skipped.into());
            out.insert("repeats".into(), i.repeats.into());
            out.insert("render_ms".into(), (i.render_us as f64 / 1000.0 / i.rendered.max(1) as f64).into());
            out.insert("render_gap_ms".into(), (std::mem::take(&mut i.max_render_gap_us) as f64 / 1000.0).into());
            out.insert("wait_ms".into(), (std::mem::take(&mut i.max_wait_us) as f64 / 1000.0).into());
            i.stats_json = serde_json::Value::Object(out).to_string();
        }
    }
}

thread_local! {
    // Each player's page: its context and the function told of a new frame (onframe).
    static CALLBACKS: RefCell<HashMap<i32, (V8Context, V8Value)>> = RefCell::new(HashMap::new());
}

wrap_task! {
    struct FrameTask {
        id: i32,
    }

    impl Task {
        // (On the page's thread.)
        fn execute(&self) {
            let found = PLAYERS.with(|p| p.borrow().get(&self.id).map(|pl| pl.shared.clone()));
            let Some(shared) = found else { return };
            shared.inner.lock().unwrap().posted = false;
            let Some((context, callback)) = CALLBACKS.with(|c| c.borrow().get(&self.id).cloned()) else { return };
            if context.is_valid() == 1 {
                let mut ctx = context.clone();
                callback.execute_function_with_context(Some(&mut ctx), None, None);
            }
        }
    }
}

thread_local! {
    static PLAYERS: RefCell<HashMap<i32, Player>> = RefCell::new(HashMap::new());
    static NEXT: RefCell<i32> = const { RefCell::new(1) };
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
            ("input-default-bindings", "no"), ("input-vo-keyboard", "no"), ("vo", "libmpv"), ("keep-open", "yes"),
            ("idle", "yes"), ("pause", "yes"), ("audio-client-name", "Browser"), ("display-fps-override", "60"), ("cache", "yes"), ("demuxer-max-bytes", "64MiB"),
            ("demuxer-lavf-o", "protocol_whitelist=[http,https,tls,tcp,crypto,hls,httpproxy]"), ("load-unsafe-playlists", "no"), // (an HLS playlist's segments: references it follows, by these protocols only)
        ] {
            opt(k, v);
        }
        if !agent.is_empty() {
            opt("user-agent", agent);
        }
        // SALIR_MPV_LOG=path: mpv's log there (its messages, verbose).
        if let Ok(path) = std::env::var("SALIR_MPV_LOG") {
            opt("log-file", &path);
            opt("msg-level", "all=v");
        }
        // SALIR_MPV_AO=null: no sound (tests).
        if let Ok(ao) = std::env::var("SALIR_MPV_AO") {
            opt("ao", &ao);
        }
        if !referrer.is_empty() {
            opt("referrer", referrer);
        }
        if display_sync() {
            opt("video-sync", "display-resample");
        }
        if (l.initialize)(mpv) < 0 {
            (l.terminate_destroy)(mpv);
            return None;
        }
        let shared = Arc::new(Shared { inner: Mutex::new(Inner { max: (1920, 1080), ..Default::default() }), wake: Condvar::new() });
        let thread = {
            let (h, shared, url) = (Handles(mpv), shared.clone(), cstr(url));
            let id = NEXT.with(|n| *n.borrow());
            std::thread::Builder::new().name("salir-mpv-render".into()).spawn(move || render_thread(id, h, shared, url)).ok()
        };
        let id = NEXT.with(|n| {
            let id = *n.borrow();
            *n.borrow_mut() += 1;
            id
        });
        let state_thread = {
            let (h, shared) = (Handles(mpv), shared.clone());
            std::thread::Builder::new().name("salir-mpv-state".into()).spawn(move || state_thread(h, shared)).ok()
        };
        PLAYERS.with(|p| p.borrow_mut().insert(id, Player { mpv, shared, thread, state_thread }));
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
    PLAYERS.with(|p| p.borrow().get(&id).map(|pl| pl.shared.inner.lock().unwrap().state_json.clone()).filter(|s| !s.is_empty()).unwrap_or_else(|| "null".into()))
}

// The newest frame, if there's a new one (rendered by its thread at the video's size, no bigger
// than max_w × max_h: the element's on screen), as {w, h, data}.
fn frame(id: i32, max_w: i32, max_h: i32) -> Option<V8Value> {
    PLAYERS.with(|p| {
        let p = p.borrow();
        let pl = p.get(&id)?;
        let (Rendered { mut data, w, h, seq, gap_us, ready }, age_us) = {
            let mut i = pl.shared.inner.lock().unwrap();
            i.max = (max_w, max_h);
            let frame = i.queue.pop_front()?;
            let age = frame.ready.elapsed().as_micros() as u64;
            i.max_wait_us = i.max_wait_us.max(age);
            (frame, age)
        };
        let _ = ready;
        let buffer = v8_value_create_array_buffer_with_copy(data.as_mut_ptr(), data.len());
        {
            let mut i = pl.shared.inner.lock().unwrap();
            if i.spare.len() < 4 {
                i.spare.push(data);
            }
        }
        let obj = v8_value_create_object(None, None)?;
        let attr = V8Propertyattribute::default();
        obj.set_value_bykey(Some(&"w".into()), v8_value_create_int(w).as_mut(), attr);
        obj.set_value_bykey(Some(&"h".into()), v8_value_create_int(h).as_mut(), attr);
        obj.set_value_bykey(Some(&"data".into()), buffer.clone().as_mut(), attr);
        // (Its number, the time since the one before it was ready, its wait for the page: where a
        // stutter came from.)
        obj.set_value_bykey(Some(&"seq".into()), v8_value_create_double(seq as f64).as_mut(), attr);
        obj.set_value_bykey(Some(&"gap".into()), v8_value_create_double(gap_us as f64 / 1000.0).as_mut(), attr);
        obj.set_value_bykey(Some(&"age".into()), v8_value_create_double(age_us as f64 / 1000.0).as_mut(), attr);
        Some(obj)
    })
}

// A player's numbers, for the page's stats overlay: mpv's, and its render thread's (kept by its state thread).
fn stats(id: i32) -> String {
    PLAYERS.with(|p| p.borrow().get(&id).map(|pl| pl.shared.inner.lock().unwrap().stats_json.clone()).filter(|s| !s.is_empty()).unwrap_or_else(|| "{}".into()))
}

// The page's screen refreshed: the render thread renders the frame for it.
fn vsync(id: i32) {
    PLAYERS.with(|p| {
        if let Some(pl) = p.borrow().get(&id) {
            let mut i = pl.shared.inner.lock().unwrap();
            i.tick = true;
            i.last_tick = Some(std::time::Instant::now());
            pl.shared.wake.notify_one();
        }
    });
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
        // (A seek, another file: the frames queued before it not shown after.)
        if args[0] != "frame-step" {
            let mut i = pl.shared.inner.lock().unwrap();
            let old: Vec<Rendered> = i.queue.drain(..).collect();
            i.spare.extend(old.into_iter().map(|f| f.data).take(4));
        }
        unsafe { (l.command)(pl.mpv, ptrs.as_ptr()) >= 0 }
    })
}

fn set(id: i32, name: &str, value: &str) -> bool {
    let Some(l) = lib() else { return false };
    if !["pause", "volume", "mute", "speed", "loop-file", "display-fps-override", "audio-delay"].contains(&name) {
        return false;
    }
    PLAYERS.with(|p| {
        let p = p.borrow();
        let Some(pl) = p.get(&id) else { return false };
        unsafe { (l.set_property_string)(pl.mpv, cstr(name).as_ptr(), cstr(value).as_ptr()) >= 0 }
    })
}

fn destroy(id: i32) {
    CALLBACKS.with(|c| c.borrow_mut().remove(&id));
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
                "stats" => v8_value_create_string(Some(&stats(n(0)).as_str().into())),
                "frame" => frame(n(0), n(1), n(2)).or_else(v8_value_create_null),
                "command" => {
                    let list: Vec<String> = serde_json::from_str(&s(1)).unwrap_or_default();
                    v8_value_create_bool(command(n(0), &list) as i32)
                }
                "set" => v8_value_create_bool(set(n(0), &s(1), &s(2)) as i32),
                "vsync" => {
                    vsync(n(0));
                    v8_value_create_null()
                }
                "onframe" => {
                    if let (Some(ctx), Some(f)) = (v8_context_get_current_context(), args.get(1).and_then(|a| a.clone())) {
                        CALLBACKS.with(|c| c.borrow_mut().insert(n(0), (ctx, f)));
                    }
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
    for name in ["create", "state", "stats", "frame", "vsync", "onframe", "command", "set", "note", "destroy"] {
        if let Some(mut f) = v8_value_create_function(Some(&name.into()), Some(&mut MpvFn::new())) {
            obj.set_value_bykey(Some(&name.into()), Some(&mut f), V8Propertyattribute::default());
        }
    }
    global.set_value_bykey(Some(&"__salirMpv".into()), Some(&mut obj.clone()), V8Propertyattribute::default());
    let (mut retval, mut exception) = (None, None);
    context.eval(Some(&VIDEO_JS.into()), Some(&"salir://video.js".into()), 1, Some(&mut retval), Some(&mut exception));
}
