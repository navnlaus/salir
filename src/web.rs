//! Web views: web pages in an app's page (salir.embed(element, "web", options)), each
//! a page of its own, off screen, drawn where its element is. Not the app's: no
//! window.salir in them; what happens in them (where they are, their title, a
//! download...) comes to the app's page as the embed's messages, and the app's
//! page drives them with its own (go, back, find...). A browser's tabs.
//!
//! Options (all but url optional):
//!   url        where it starts
//!   profile    its cookies, storage and cache: kept in the app's data under that name
//!              ("default" if none); a name starting with "private": only in memory, gone
//!              with the app (every view of that name sharing it till then)
//!   adopt      a page another view opened (a "popup" message's id), shown in this one
//!   keys       the keys that go to the app's page while the view has the keyboard, as
//!              ["Ctrl+L", "Ctrl+Shift+Tab", "Alt+ArrowLeft", "F5"]: a {"key": "Ctrl+L"} message
//!   downloads  the folder downloads are saved in (else ~/Downloads)
//!   blocklist  a file of hosts whose requests are refused, but a page's own address (a
//!              hosts file: "0.0.0.0 ads.example.com", or a host a line, "||host^" too;
//!              every view's, the last one given): a host's subdomains with it
//!   filters    a filter list's file (Adblock Plus / uBlock Origin syntax: EasyList's,
//!              uBlock's; their !#include and !#if done already): its network rules
//!              decide which requests are refused (Brave's engine, adblock-rust); read in
//!              the background, every view's, the last one given
//!   cosmetic   what pages are given as they start (cosmetic.rs: scriptlets, elements
//!              hidden), a JSON file: every view's
//!   unblocked  a file of sites left as they are, a JSON array of hosts ("boards.4chan.org"):
//!              nothing refused in their pages (blocklist, filters, popup rules), nothing put
//!              in them or their frames (salir's scripts, scriptlets, elements hidden); every
//!              view's, read again when it's given again (an option, or a message: a page
//!              loaded after it, as it is now)
//!   userscripts the app's userscripts, a JSON file: [{name, matches: [pattern], frames, code}]: each
//!              run in the pages it matches as they start ("*": anything; userscripts.rs); every
//!              view's, read again in a page's process when it's changed
//!
//! Messages from the view: {"address": url} {"title": text} {"icons": [url]}
//! {"loading": bool, "back": bool, "forward": bool} {"progress": 0..1} {"status": text}
//! (a link's address, hovered) {"error": {code, text, url}} {"fullscreen": bool}
//! {"found": {count, active, final}} {"menu": {x, y, link, src, media, selection,
//! editable, page, frame, misspelled, suggestions}} (its context menu: the app's to show; a
//! misspelled word right-clicked: it, and the dictionary's suggestions) {"dialog": {id, type,
//! message, value, origin}} (alert/confirm/prompt: answered with "dialog")
//! {"files": {id, mode, accept}} (a page's file dialog: answered with "files")
//! {"download": {id, url, name, path, received, total, speed, state}} {"popup": {id, url,
//! disposition}} (a page it opened: adopted by another view, or closed with "close" on
//! one that adopts it) {"pdf": {path, ok}} {"key": "Ctrl+L"} {"pointerdown": button}
//! (a click in it) {"focused": bool} (it has the keyboard) {"closed": true} (the page
//! closed itself: window.close())
//!
//! To the view: {"go": url} {"back": true} {"forward": true} {"reload": ignore_cache}
//! {"stop": true} {"zoom": level} (Chromium's: 0 is 100 %, each step ×1.2)
//! {"find": {text, forward, matchCase, next}} {"findStop": true} {"edit": "undo" |
//! "redo" | "cut" | "copy" | "paste" | "selectAll"} {"focus": bool} (the keyboard to it,
//! or back to the app's page) {"input": bool} (the pointer to it where it is: false while
//! the app's page shows something over it) {"dialog": {id, ok, text}} {"files": {id, paths}}
//! {"download": url} {"downloadControl": {id, action: "cancel" | "pause" | "resume"}}
//! {"pdf": path} {"mute": bool} {"keys": [...]} {"devtools": true|false} {"windowFullscreen": bool}
//! {"discardPopup": id} (a popup it opened, not adopted: closed)
//! {"replaceMisspelling": word} (the misspelled word right-clicked, replaced) {"addToDictionary": word}
//! {"release": true} (its page let go of, not closed: the view gone from its window, the page
//! waiting for a view (another window's) to adopt it, by the number told: {"released": id})
//! {"volume": 0..1} (its sound: its pages' media; with "mute", every view's own)
//! {"unblocked": path} (the file of sites left as they are, changed: read again)
//! {"cdp": {method, params}} (a DevTools call to its page, Network.setCookies say: its answer not told)
//! {"notifications": {origin: bool | null}} {"notificationEvent": {id, type}} (web
//! notifications: notify.rs; and "notifications" as it's made, the decisions kept)
//! (handOff: true, as it's made: its downloads, and magnet: links, the app's: {"handOff": {url,
//! name, mime, size}}, not downloaded here; {download: url}, one the app asks for, is.)
//! {"process": {pid}} (its page's process, a renderer: as it starts, and when it's another)
//! (A link it opens elsewhere, middle- or Ctrl-clicked: {"openUrl": {url, disposition}}, the app's to open.)
//! (the window's: for a page's fullscreen, the app's page laid out for it)

use crate::browser::{PageState, Shared};
use cef::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::time::{Duration, Instant};

/// A view's own (in its PageState), beside what every page has.
#[derive(Default)]
pub struct WebState {
    /// What's happened in it, to tell the app's page.
    pub events: Vec<Value>,
    /// Its DevTools answers' observer, once it's had a call with an id (cdp): kept registered.
    pub cdp_observer: Option<Registration>,
    /// Its address, loaded once it's made (it's made blank: created()).
    pub start: Option<String>,
    /// The address of the video a right-click was just over, where Chromium has none (media.js: its
    /// page's playlist), and when.
    pub video_note: Option<(String, Instant)>,
    /// Downloads handed to the app ("handOff"), and those it's asked for here itself ({download}).
    pub hand_off: bool,
    pub downloading: HashSet<String>,
    /// Web notifications shown: by id, the frame each is from (notify.rs: its click told there).
    pub notified: HashMap<String, String>,
    /// A popup the app didn't want (discard()): closed as it's made.
    pub discarded: bool,
    /// The page that opened it, if it's a popup (its address: the lists' popup rules, as it goes on).
    pub opened_by: Option<String>,
    /// When the app last asked for its selection ({"copy"}): what it then says it copied is taken.
    pub copy_asked: Option<Instant>,
    /// Its volume, 0 to 1 (None: 1), and muted: the app's ({"volume"}, {"mute"}); Chromium's sound
    /// and its pages' media (volume.js).
    pub volume: Option<f64>,
    pub muted: bool,
    /// Its page's process (the renderer's pid), as last told the app ({"process": {pid}}).
    pub process: Option<i32>,
    pub keys: HashSet<String>,
    pub downloads_dir: Option<PathBuf>,
    pub(crate) dialogs: HashMap<u64, JsdialogCallback>,
    pub(crate) file_dialogs: HashMap<u64, FileDialogCallback>,
    // Each download's last told: when, and in what state (progress told 4 times a second at most).
    told: HashMap<u32, (Instant, String)>,
    next: u64,
}

impl WebState {
    fn next_id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }
}

fn push(shared: &Shared, event: Value) {
    if let Some(web) = &mut shared.state.borrow_mut().web {
        web.events.push(event);
    }
}

// ---------------------------------------------------------------- profiles

pub const COPY: &str = "salir-copy";
pub const COPIED: &str = "salir-copied";

/// In every web page before its own scripts: navigator.doNotTrack, globalPrivacyControl (the headers' DNT, Sec-GPC).
/// What every web page and frame is given first (page.js: native-looking replacements, popunders
/// refused); and its report of a popup it refused, to the browser process ([url]).
pub const PAGE_JS: &str = include_str!("page.js");
pub const POPUP_BLOCKED: &str = "salir-popup-blocked";
/// A page's login (page.js: one submitted, its username and password; or a login field clicked):
/// to the app, its frame's origin with it (not the page's word for it).
pub const LOGIN: &str = "salir-login";

pub const PRIVACY_JS: &str = "(() => { try { const nat = Function.prototype[Symbol.for('salir.native')] ?? ((f) => f); const d = (o, k, v) => Object.defineProperty(o, k, { get: nat(function () { return v; }, 'get ' + k), configurable: true, enumerable: true }); d(Navigator.prototype, 'doNotTrack', '1'); d(Navigator.prototype, 'globalPrivacyControl', true); } catch (e) {} })();";

// What web views say they are (the app's: Chrome's DevTools Emulation.setUserAgentOverride's params,
// the User-Agent header, its client hints and navigator's with it), every view's.
static IDENTITY: RwLock<Option<Value>> = RwLock::new(None);

pub fn set_identity(params: Value) {
    *IDENTITY.write().unwrap() = Some(params);
}

/// A web view made: its identity, its profile's privacy settings, then its address (made blank for this).
pub fn created(shared: &Shared, browser: &Browser) {
    if shared.state.borrow().web.as_ref().is_some_and(|w| w.discarded) {
        if let Some(h) = browser.host() {
            h.close_browser(1);
        }
        return;
    }
    if let Some(h) = browser.host() {
        if shared.state.borrow().hidden {
            h.was_hidden(1); // (made while its element isn't shown: a tab opened behind)
        }
        if let Some(params) = IDENTITY.read().unwrap().clone() {
            let message = json!({ "id": 1, "method": "Emulation.setUserAgentOverride", "params": params }).to_string();
            h.send_dev_tools_message(Some(message.as_bytes()));
        }
        if let Some(ctx) = h.request_context() {
            privacy_prefs(&ctx);
        }
    }
    let start = shared.state.borrow_mut().web.as_mut().and_then(|w| w.start.take());
    if let (Some(url), Some(frame)) = (start, browser.main_frame()) {
        frame.load_url(Some(&url.as_str().into()));
    }
}

/// A direct window's web page made: its profile's privacy settings, as a view's (it may be the
/// profile's first page in this salir, a private one's).
pub fn direct_created(browser: &Browser) {
    if let Some(ctx) = browser.host().and_then(|h| h.request_context()) {
        privacy_prefs(&ctx);
    }
}

// A profile's: Do Not Track; third parties' cookies refused; WebRTC by the public address only
// (not the machine's local ones); English (US) asked for, as most do.
fn privacy_prefs(ctx: &RequestContext) {
    let set = |name: &str, v: Option<cef::Value>| {
        let (Some(mut v), name) = (v, CefString::from(name)) else { return };
        let mut error = CefString::default();
        if ctx.can_set_preference(Some(&name)) == 1 && ctx.set_preference(Some(&name), Some(&mut v), Some(&mut error)) != 1 {
            trace!("preference {name}: {error}");
        }
    };
    let b = |x: bool| value_create().inspect(|v| { v.set_bool(x as i32); });
    let i = |x: i32| value_create().inspect(|v| { v.set_int(x); });
    let s = |x: &str| value_create().inspect(|v| { v.set_string(Some(&x.into())); });
    set("enable_do_not_track", b(true));
    set("profile.cookie_controls_mode", i(1));
    set("profile.block_third_party_cookies", b(true));
    set("webrtc.ip_handling_policy", s("default_public_interface_only"));
    set("intl.accept_languages", s("en-US,en"));
}

thread_local! {
    static FLUSH_AT: RefCell<Option<Instant>> = const { RefCell::new(None) };
}

/// Cookies written to disk in a moment (pages loading one after another: once).
pub fn flush_soon() {
    FLUSH_AT.with(|f| {
        f.borrow_mut().get_or_insert(Instant::now() + Duration::from_secs(2));
    });
}

// Web views closing (their unload handlers run first): when each was asked to.
thread_local! {
    static CLOSING: RefCell<Vec<(Instant, Shared)>> = const { RefCell::new(Vec::new()) };
}
/// A web view closing that hasn't closed this long is closed without its page's say (a page
/// hung, or holding on in its unload handlers: its sound still playing, the tab gone): Chromium
/// closes it at once, and its page's process with it, if no other page's in it.
const CLOSE_WAIT: Duration = Duration::from_secs(5);

/// `shared`'s view asked to close: closed by force, if it hasn't, in a while (close_due).
pub fn closing(shared: &Shared) {
    CLOSING.with(|c| c.borrow_mut().push((Instant::now(), shared.clone())));
}

/// The web views closing too long, closed (app.rs: every turn).
pub fn close_due() {
    CLOSING.with(|c| {
        c.borrow_mut().retain(|(at, shared)| {
            let s = shared.state.borrow();
            if s.closed || s.browser.is_none() {
                return false;
            }
            if at.elapsed() < CLOSE_WAIT {
                return true;
            }
            trace!("a web view not closed in {} s: closed by force", CLOSE_WAIT.as_secs());
            let host = s.browser.as_ref().and_then(|b| b.host());
            drop(s);
            if let Some(h) = host {
                h.close_browser(1);
            }
            false
        });
    });
}

/// Cookies written if it's time (app.rs: every turn): soon after a page loaded, and every 30 s.
pub fn flush_if_due() {
    thread_local! {
        static LAST: RefCell<Instant> = RefCell::new(Instant::now());
    }
    let now = Instant::now();
    let due = FLUSH_AT.with(|f| f.borrow().is_some_and(|at| at <= now)) || LAST.with(|l| now - *l.borrow() > Duration::from_secs(30));
    if due {
        FLUSH_AT.with(|f| *f.borrow_mut() = None);
        LAST.with(|l| *l.borrow_mut() = now);
        flush_cookies();
    }
}

/// Every profile's cookies written to disk now (else Chromium writes them every 30 s or so, and a
/// login just made is gone with a power cut, a shutdown that doesn't wait).
pub fn flush_cookies() {
    CONTEXTS.with(|c| {
        for ctx in c.borrow().values() {
            if let Some(m) = ctx.cookie_manager(None) {
                m.flush_store(None);
            }
        }
    });
}

thread_local! {
    static DOWNLOADS: RefCell<HashMap<u32, DownloadItemCallback>> = RefCell::new(HashMap::new());
    static CONTEXTS: RefCell<HashMap<String, RequestContext>> = RefCell::new(HashMap::new());
    // Pages views opened (window.open, a link to a new tab), till a view adopts them: by id,
    // with when they came (closed if none does soon).
    static PENDING: RefCell<HashMap<u64, (Shared, Instant)>> = RefCell::new(HashMap::new());
    static NEXT_POPUP: RefCell<u64> = const { RefCell::new(0) };
}

static ROOT: RwLock<Option<PathBuf>> = RwLock::new(None);

// ---------------------------------------------------------------- light or dark

trait ParentDeath {
    fn pre_exec_parent_death(&mut self) -> &mut Self;
}
impl ParentDeath for std::process::Command {
    fn pre_exec_parent_death(&mut self) -> &mut Self {
        use std::os::unix::process::CommandExt;
        // SAFETY: prctl only, async-signal-safe.
        unsafe { self.pre_exec(|| { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM); Ok(()) }) }
    }
}

// The desktop's light or dark (GNOME's color-scheme, as Omarchy's themes set it; $SALIR_COLOR_SCHEME:
// "dark", "light"), given to every profile (pages' prefers-color-scheme, Chrome's own UI), and
// again as it changes. (A Chromium built without GTK (Arch's CEF) doesn't follow it itself.)
// 0: not known (Chromium's own guess left), 1: light, 2: dark.
static SCHEME: AtomicU8 = AtomicU8::new(0);
static SCHEME_CHANGED: AtomicBool = AtomicBool::new(false);

fn scheme_of(text: &str) -> u8 {
    if text.contains("dark") { 2 } else if text.contains("light") || text.contains("default") { 1 } else { 0 }
}

/// The desktop's scheme read (now, for the first pages), then followed (gsettings monitor).
pub fn watch_color_scheme() {
    if let Ok(s) = std::env::var("SALIR_COLOR_SCHEME") {
        SCHEME.store(scheme_of(&s), Ordering::Relaxed);
        return;
    }
    let read = std::process::Command::new("gsettings").args(["get", "org.gnome.desktop.interface", "color-scheme"]).output();
    if let Ok(out) = read.as_ref() && out.status.success() {
        SCHEME.store(scheme_of(&String::from_utf8_lossy(&out.stdout)), Ordering::Relaxed);
    }
    eprintln!("salir: light or dark: {} (the desktop's)", ["not known", "light", "dark"][SCHEME.load(Ordering::Relaxed) as usize]);
    std::thread::spawn(|| {
        use std::io::BufRead;
        let Ok(mut child) = std::process::Command::new("gsettings")
            .args(["monitor", "org.gnome.desktop.interface", "color-scheme"])
            .stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null())
            // (Gone with salir: it never notices by itself.)
            .pre_exec_parent_death()
            .spawn() else { return };
        let Some(out) = child.stdout.take() else { return };
        for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
            let s = scheme_of(&line);
            if s != 0 && SCHEME.swap(s, Ordering::Relaxed) != s {
                SCHEME_CHANGED.store(true, Ordering::Relaxed);
            }
        }
    });
}

/// Whether the desktop's dark (as it was read).
pub fn desktop_dark() -> bool {
    SCHEME.load(Ordering::Relaxed) == 2
}

/// `ctx` given the desktop's scheme (if known).
pub fn color_scheme(ctx: &RequestContext) {
    let variant = match SCHEME.load(Ordering::Relaxed) {
        1 => ColorVariant::LIGHT,
        2 => ColorVariant::DARK,
        _ => return,
    };
    // (Set even if it says it has it: its mode may be the portal's, its pages' still light.)
    let was = ctx.chrome_color_scheme_mode();
    if was != variant {
        eprintln!("salir: light or dark: a profile's {:?} made {:?}", was.as_ref(), variant.as_ref());
    } else {
        // (It says it has it (the portal's, in a desktop session) and its pages are light all the
        // same; set to it, nothing's done: the other first, so it's set, its pages told.)
        ctx.set_chrome_color_scheme(if variant == ColorVariant::DARK { ColorVariant::LIGHT } else { ColorVariant::DARK }, 0);
    }
    ctx.set_chrome_color_scheme(variant, 0);
}

/// (UI thread, each turn of the loop:) the desktop's scheme changed: every profile given it.
pub fn color_scheme_changed() {
    if !SCHEME_CHANGED.swap(false, Ordering::Relaxed) {
        return;
    }
    eprintln!("salir: light or dark: now {} (the desktop's changed)", ["not known", "light", "dark"][SCHEME.load(Ordering::Relaxed) as usize]);
    if let Some(ctx) = request_context_get_global_context() {
        color_scheme(&ctx);
    }
    CONTEXTS.with(|c| c.borrow().values().for_each(color_scheme));
}

/// The app's data's folder (CEF's root cache path): where profiles are kept.
pub fn set_root(path: &Path) {
    *ROOT.write().unwrap() = Some(path.to_path_buf());
}

/// Whether `browser`'s profile is one in memory (a private window's: nothing of it kept).
pub fn in_memory(browser: Option<&Browser>) -> bool {
    browser.and_then(|b| b.host()).and_then(|h| h.request_context()).is_some_and(|c| CefString::from(&c.cache_path()).to_string().is_empty())
}

/// The request context (cookies, storage, cache) of profile `name`.
pub fn context(name: &str) -> Option<RequestContext> {
    let name = if name.is_empty() { "default" } else { name };
    CONTEXTS.with(|c| {
        if let Some(ctx) = c.borrow().get(name) {
            return Some(ctx.clone());
        }
        let private = name.starts_with("private");
        let safe: String = name.chars().map(|ch| if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' { ch } else { '_' }).collect();
        let path = if private { String::new() } else { ROOT.read().unwrap().as_ref().map(|r| r.join(format!("web-{safe}")).to_string_lossy().into_owned()).unwrap_or_default() };
        let settings = RequestContextSettings { cache_path: path.as_str().into(), persist_session_cookies: (!private) as _, ..Default::default() };
        let ctx = request_context_create_context(Some(&settings), None)?;
        trace!("web profile {name}{}", if private { " (in memory)" } else { "" });
        c.borrow_mut().insert(name.to_string(), ctx.clone());
        Some(ctx)
    })
}

thread_local! {
    // Each profile's pages (views, the pages they opened, direct windows'): how many, and since
    // when none.
    static PROFILE_PAGES: RefCell<HashMap<String, (usize, Option<Instant>)>> = RefCell::new(HashMap::new());
}

/// `shared`'s page is one of profile `name`'s (kept in its state, till it's closed: profile_left).
pub fn profile_taken(shared: &Shared, name: &str) {
    let name = if name.is_empty() { "default" } else { name };
    shared.state.borrow_mut().profile = Some(name.to_string());
    PROFILE_PAGES.with(|p| {
        let mut p = p.borrow_mut();
        let entry = p.entry(name.to_string()).or_default();
        *entry = (entry.0 + 1, None);
    });
}

/// A page of profile `name` closed.
pub fn profile_left(name: &str) {
    PROFILE_PAGES.with(|p| {
        if let Some(entry) = p.borrow_mut().get_mut(name) {
            entry.0 = entry.0.saturating_sub(1);
            if entry.0 == 0 {
                entry.1 = Some(Instant::now());
            }
        }
    });
}

// A profile in memory (a private window's) with no page left for a while: let go, its cookies and
// storage with it. (Kept by name, it lasted as long as salir: a private window closed, another
// opened hours later under the same name, had the first one's logins.) Not at once: the app's page
// loading again has its views back in a moment.
fn release_profiles() {
    PROFILE_PAGES.with(|p| {
        p.borrow_mut().retain(|name, (pages, since)| {
            let over = *pages == 0 && since.is_some_and(|t| t.elapsed() > Duration::from_secs(30));
            if over && name.starts_with("private") {
                trace!("web profile {name}: let go");
                CONTEXTS.with(|c| c.borrow_mut().remove(name));
            }
            !over
        });
    });
}

/// A browser gone: what was kept for its view to take (logins asked for, videos found), no one's now.
/// (Left, each was looked through for every view, every turn.)
pub fn browser_gone(browser: i32) {
    AUTH_ASKS.lock().unwrap().retain(|(b, _)| *b != browser);
    MEDIA_FOUND.lock().unwrap().retain(|(b, _)| *b != browser);
    media_gone(browser);
}

/// A page a view opened, for a view to adopt (`id` its "popup" message's).
pub fn adopt(id: u64) -> Option<Shared> {
    PENDING.with(|p| p.borrow_mut().remove(&id)).map(|(shared, _)| shared)
}

/// A view's page let go of by its view (its tab dragged to another window), not closed: waiting,
/// as a page a view opened does, for a view to adopt it (its number: what's returned), closed if
/// none does soon. Live as it was: its scroll, what's typed in it, its video playing, its history.
pub fn park(shared: &Shared) -> u64 {
    let id = NEXT_POPUP.with(|n| {
        *n.borrow_mut() += 1;
        *n.borrow()
    });
    PENDING.with(|p| p.borrow_mut().insert(id, (shared.clone(), Instant::now())));
    id
}

/// A page a view opened, not wanted (`id` its "popup" message's: the app's done something else
/// with its address): closed, as soon as it's made if it isn't yet.
pub fn discard(id: u64) {
    let Some((shared, _)) = PENDING.with(|p| p.borrow_mut().remove(&id)) else { return };
    if let Some(web) = &mut shared.state.borrow_mut().web {
        web.discarded = true;
    }
    let browser = shared.state.borrow().browser.clone();
    if let Some(h) = browser.and_then(|b| b.host()) {
        h.close_browser(1);
    }
}

/// Pages opened that no view adopted in time: closed.
pub fn close_unadopted() {
    release_profiles();
    let stale: Vec<Shared> = PENDING.with(|p| {
        let mut p = p.borrow_mut();
        let old: Vec<u64> = p.iter().filter(|(_, (_, at))| at.elapsed() > Duration::from_secs(30)).map(|(id, _)| *id).collect();
        old.into_iter().filter_map(|id| p.remove(&id)).map(|(s, _)| s).collect()
    });
    for shared in stale {
        let browser = shared.state.borrow().browser.clone();
        if let Some(h) = browser.and_then(|b| b.host()) {
            h.close_browser(1);
        }
    }
}

/// A page a view opens: off screen too, its own state (its size its opener's till it's shown).
pub fn popup(opener: &Shared, url: &str, opener_url: &str, disposition: WindowOpenDisposition) -> Shared {
    let (shared, id) = pending(opener);
    if let Some(web) = &mut shared.state.borrow_mut().web {
        web.opened_by = Some(opener_url.to_string());
    }
    let how = match disposition {
        WindowOpenDisposition::NEW_BACKGROUND_TAB => "background",
        WindowOpenDisposition::NEW_POPUP => "popup",
        WindowOpenDisposition::NEW_WINDOW => "window",
        _ => "tab",
    };
    push(opener, json!({ "popup": { "id": id, "url": url, "disposition": how } }));
    shared
}

// A page a view opened (a popup, its developer tools), off screen, for a view to adopt: its state
// (as its opener's: its size, scale, keys kept, downloads' place), and its number.
fn pending(opener: &Shared) -> (Shared, u64) {
    let (size, scale, frame_rate) = {
        let s = opener.state.borrow();
        (s.size, s.scale, s.frame_rate)
    };
    let shared = Shared { state: std::rc::Rc::new(RefCell::new(PageState { size, scale, frame_rate, web: Some(WebState::default()), ..Default::default() })), gpu: opener.gpu.clone() };
    if let (Some(from), Some(to)) = (&opener.state.borrow().web, &mut shared.state.borrow_mut().web) {
        to.keys = from.keys.clone();
        to.downloads_dir = from.downloads_dir.clone();
    }
    let profile = opener.state.borrow().profile.clone();
    if let Some(profile) = profile {
        profile_taken(&shared, &profile); // (its opener's)
    }
    let id = NEXT_POPUP.with(|n| {
        *n.borrow_mut() += 1;
        *n.borrow()
    });
    PENDING.with(|p| p.borrow_mut().insert(id, (shared.clone(), Instant::now())));
    (shared, id)
}

/// What's passed to a view's page's process with it: it's a web page (no window.salir there), where
/// its scriptlets are. (With the page, not on the process's command
/// line: a process Chromium started before, a spare one, would have none of it.)
/// `profile`: its profile's name (one in memory, a private window's: its pages' addresses not in
/// its process's note). `direct`: a direct window's page, with no view's app to hear what the
/// scripts for one would say (notify.js: Chromium's own answer there).
pub fn extra_info(profile: Option<&str>, direct: bool) -> Option<DictionaryValue> {
    let d = dictionary_value_create()?;
    d.set_bool(Some(&WEB_MARK.into()), 1);
    if profile.is_some_and(|p| p.starts_with("private")) {
        d.set_bool(Some(&PRIVATE_MARK.into()), 1);
    }
    if direct {
        d.set_bool(Some(&DIRECT_MARK.into()), 1);
    }
    if let Some(path) = cosmetic_path() {
        d.set_string(Some(&crate::cosmetic::SWITCH.into()), Some(&path.as_str().into()));
    }
    d.set_string(Some(&crate::notify::SWITCH.into()), Some(&crate::notify::decided().as_str().into()));
    if let Some(path) = unblocked_path() {
        d.set_string(Some(&UNBLOCKED_SWITCH.into()), Some(&path.as_str().into()));
    }
    if let Some(path) = crate::userscripts::path() {
        d.set_string(Some(&crate::userscripts::SWITCH.into()), Some(&path.as_str().into()));
    }
    Some(d)
}

pub const WEB_MARK: &str = "salir-web";
pub const PRIVATE_MARK: &str = "salir-private";
pub const DIRECT_MARK: &str = "salir-direct";
/// A tab's volume in its pages (a function of the scale): volume.js.
pub const VOLUME_JS: &str = include_str!("volume.js");
/// salir → a page's process: its view's volume (a string, 0..1), for its pages made after.
pub const VOLUME: &str = "salir-volume";
/// In extra_info: the file of sites left as they are.
pub const UNBLOCKED_SWITCH: &str = "salir-unblocked";

// ---------------------------------------------------------------- blocking

static BLOCKLIST: RwLock<Option<(PathBuf, Arc<HashSet<String>>)>> = RwLock::new(None);
// The filter list's rules (adblock-rust's engine): from which file, as it was then.
type Filters = (PathBuf, Option<std::time::SystemTime>, Arc<std::sync::Mutex<adblock::Engine>>);
static FILTERS: RwLock<Option<Filters>> = RwLock::new(None);
// The same lists' popup rules (popups.rs: adblock-rust leaves them out).
static POPUPS: RwLock<Option<Arc<crate::popups::Rules>>> = RwLock::new(None);

/// Why a popup to `url`, opened by a page at `opener`, isn't to be opened (the lists' popup rules), or None.
pub fn popup_refused(url: &str, opener: &str) -> Option<&'static str> {
    if unblocked(opener) {
        return None;
    }
    POPUPS.read().unwrap().as_ref()?.refuses(url, opener)
}
static FILTERS_LOADING: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);
static COSMETIC: RwLock<Option<String>> = RwLock::new(None);

/// The filter list at `path`'s network rules used from now on (once they're read: in the
/// background; the same file unchanged, kept).
pub fn set_filters(path: &Path) {
    let mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    if FILTERS.read().unwrap().as_ref().is_some_and(|(p, t, _)| p == path && *t == mtime) {
        return;
    }
    {
        let mut loading = FILTERS_LOADING.lock().unwrap();
        if loading.as_deref() == Some(path) {
            return;
        }
        *loading = Some(path.to_path_buf());
    }
    let path = path.to_path_buf();
    std::thread::spawn(move || {
        let started = Instant::now();
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let popups = crate::popups::Rules::parse(&text);
                trace!("filters: {} popup rules", popups.len());
                *POPUPS.write().unwrap() = Some(Arc::new(popups));
                let mut set = adblock::lists::FilterSet::new(false);
                let opts = adblock::lists::ParseOptions { rule_types: adblock::lists::RuleTypes::NetworkOnly, ..Default::default() };
                set.add_filter_list(text, opts);
                let engine = adblock::Engine::new_with_filter_set(set);
                trace!("filters {}: read in {} ms", path.display(), started.elapsed().as_millis());
                *FILTERS.write().unwrap() = Some((path.clone(), mtime, Arc::new(std::sync::Mutex::new(engine))));
            }
            Err(e) => eprintln!("salir: filters {}: {e}", path.display()),
        }
        *FILTERS_LOADING.lock().unwrap() = None;
    });
}

/// The file of what pages are given as they start (cosmetic.rs), for page processes started from
/// now on (web::extra_info: with each page).
pub fn set_cosmetic(path: &str) {
    *COSMETIC.write().unwrap() = Some(path.to_string());
}

pub fn cosmetic_path() -> Option<String> {
    COSMETIC.read().unwrap().clone()
}

// Sites left as they are (the app's file: a JSON array of hosts): nothing refused in a page there
// (the blocklist's, the filters', their popup rules), nothing put in it or its frames (page.js,
// notify.js, privacy.js, scriptlets). Read again as the app says it's changed, and by
// page processes as their pages start, if it has.
static UNBLOCKED: RwLock<Option<(String, Arc<HashSet<String>>)>> = RwLock::new(None);

fn read_hosts(path: &str) -> HashSet<String> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<String>>(&t).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|h| h.to_ascii_lowercase())
        .collect()
}

/// The sites left as they are: those in `path`, read now.
pub fn set_unblocked(path: &str) {
    *UNBLOCKED.write().unwrap() = Some((path.to_string(), Arc::new(read_hosts(path))));
}

pub fn unblocked_path() -> Option<String> {
    UNBLOCKED.read().unwrap().as_ref().map(|(p, _)| p.clone())
}

// `url`'s host, lowercased ("" if it has none).
fn host_of(url: &str) -> String {
    let Some(rest) = url.split_once("://").map(|(_, r)| r) else { return String::new() };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let host = if host.starts_with('[') { host } else { host.split(':').next().unwrap_or(host) };
    host.to_ascii_lowercase()
}

/// A page at `url` is left as it is (salir's side: its requests, its popups).
pub fn unblocked(url: &str) -> bool {
    UNBLOCKED.read().unwrap().as_ref().is_some_and(|(_, set)| !set.is_empty() && set.contains(&host_of(url)))
}

/// The same, in a page's process: the file at `path` (read again when it's changed).
pub fn unblocked_in_page(path: &str, url: &str) -> bool {
    thread_local! {
        static READ: RefCell<Option<(String, Option<std::time::SystemTime>, HashSet<String>)>> = const { RefCell::new(None) };
    }
    let mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    READ.with(|r| {
        let mut r = r.borrow_mut();
        if !r.as_ref().is_some_and(|(p, t, _)| p == path && *t == mtime) {
            *r = Some((path.to_string(), mtime, read_hosts(path)));
        }
        r.as_ref().is_some_and(|(_, _, set)| set.contains(&host_of(url)))
    })
}

// adblock-rust's names for a request's kind.
fn request_type(t: ResourceType) -> &'static str {
    match t {
        ResourceType::MAIN_FRAME => "document",
        ResourceType::SUB_FRAME => "subdocument",
        ResourceType::STYLESHEET => "stylesheet",
        ResourceType::SCRIPT | ResourceType::WORKER | ResourceType::SHARED_WORKER | ResourceType::SERVICE_WORKER => "script",
        ResourceType::IMAGE | ResourceType::FAVICON => "image",
        ResourceType::FONT_RESOURCE => "font",
        ResourceType::OBJECT | ResourceType::PLUGIN_RESOURCE => "object",
        ResourceType::MEDIA => "media",
        ResourceType::XHR => "xmlhttprequest",
        ResourceType::PING => "ping",
        ResourceType::CSP_REPORT => "csp_report",
        _ => "other",
    }
}

// Refused by the filter list's rules: a request for `url`, of kind `kind`, from a page at `source`.
fn filtered(url: &str, source: &str, kind: &str, method: &str) -> bool {
    let Some(engine) = FILTERS.read().unwrap().as_ref().map(|(_, _, e)| e.clone()) else { return false };
    let Ok(request) = adblock::request::Request::new(url, source, kind, method) else { return false };
    engine.lock().unwrap().check_network_request(&request).should_block()
}

/// Requests to the hosts in `path` refused from now on (read once: the same path again, kept).
pub fn set_blocklist(path: &Path) {
    if BLOCKLIST.read().unwrap().as_ref().is_some_and(|(p, _)| p == path) {
        return;
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        eprintln!("salir: blocklist {}: not read", path.display());
        return;
    };
    let mut hosts = HashSet::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() || line.starts_with('!') || line.starts_with('[') {
            continue;
        }
        let host = if let Some(rule) = line.strip_prefix("||") {
            match rule.strip_suffix('^') {
                Some(h) if !h.contains(['/', '*', '$']) => h,
                _ => continue,
            }
        } else {
            let mut parts = line.split_whitespace();
            let first = parts.next().unwrap_or("");
            match parts.next() {
                Some(h) if first.parse::<std::net::IpAddr>().is_ok() => h,
                Some(_) => continue,
                None => first,
            }
        };
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        if host.contains('.') && !matches!(host.as_str(), "localhost" | "localhost.localdomain" | "local" | "broadcasthost") {
            hosts.insert(host);
        }
    }
    trace!("blocklist {}: {} hosts", path.display(), hosts.len());
    *BLOCKLIST.write().unwrap() = Some((path.to_path_buf(), Arc::new(hosts)));
}

fn blocked(url: &str) -> bool {
    let Some(list) = BLOCKLIST.read().unwrap().as_ref().map(|(_, l)| l.clone()) else { return false };
    let Some(rest) = url.split_once("://").map(|(_, r)| r) else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let host = if host.starts_with('[') { host } else { host.split(':').next().unwrap_or(host) };
    let host = host.to_ascii_lowercase();
    let mut h = host.as_str();
    loop {
        if list.contains(h) {
            return true;
        }
        match h.split_once('.') {
            Some((_, parent)) if parent.contains('.') => h = parent,
            _ => return false,
        }
    }
}

// ---------------------------------------------------------------- a site's login (HTTP auth)

// A site's login asked for (CEF's GetAuthCredentials, on its IO thread: nothing of the views'
// state touched there): kept here, by the view's browser, its callback with it; the asks taken on
// the UI thread with the view's events ({"auth": {id, origin, host, port, realm, scheme, proxy}}:
// take_auth_asks); the app's answer ("auth": command) given to the callback (CEF's, any thread's).
struct AuthWaiting(AuthCallback);
// SAFETY: CEF's callbacks are reference-counted on its side and may be called on any thread.
unsafe impl Send for AuthWaiting {}
static AUTH_ASKS: Mutex<Vec<(i32, Value)>> = Mutex::new(Vec::new());
static AUTH_WAITING: Mutex<Vec<(u64, AuthWaiting)>> = Mutex::new(Vec::new());
static AUTH_NEXT: AtomicU64 = AtomicU64::new(1);

/// (IO thread) A login asked of the app for `browser`'s page: `ask` (its id added), `callback`
/// answered as it answers.
pub fn ask_auth(browser: i32, mut ask: Value, callback: AuthCallback) {
    let id = AUTH_NEXT.fetch_add(1, Ordering::Relaxed);
    if let Some(o) = ask.as_object_mut() {
        o.insert("id".into(), id.into());
    }
    AUTH_WAITING.lock().unwrap().push((id, AuthWaiting(callback)));
    AUTH_ASKS.lock().unwrap().push((browser, json!({ "auth": ask })));
}

/// (UI thread) The logins asked of the app for `browser`'s page: its events.
pub fn take_auth_asks(browser: i32) -> Vec<Value> {
    let mut asks = AUTH_ASKS.lock().unwrap();
    if asks.is_empty() {
        return vec![];
    }
    let (mine, rest): (Vec<_>, Vec<_>) = asks.drain(..).partition(|(b, _)| *b == browser);
    *asks = rest;
    mine.into_iter().map(|(_, v)| v).collect()
}

// ---------------------------------------------------------------- videos found on the network

// The videos a page plays, as its requests bring them (any of its frames', its workers' too: a
// player fetching its playlists in a worker, Twitch's, unseen by media.js): an HLS playlist (its
// text read as it comes, passed on as it is: a master's variants, the best first; a media
// playlist no master named), a DASH manifest, a whole media file (by its type; not a range's
// piece). Found on CEF's IO thread: kept by browser (MEDIA_FOUND), taken with its view's events
// on the UI thread ({media: {frame: "network", items}}, media.rs's form).
static MEDIA_FOUND: Mutex<Vec<(i32, Value)>> = Mutex::new(Vec::new());
// A playlist's text as it comes, by request (its filter's; read as it completes).
static MEDIA_TEXT: Mutex<Option<HashMap<u64, Arc<Mutex<Vec<u8>>>>>> = Mutex::new(None);
// Each browser's: a master's parts (its variants', renditions'), not offered alone; what's been told.
static MEDIA_SEEN: Mutex<Option<HashMap<i32, (HashSet<String>, HashSet<String>)>>> = Mutex::new(None);

fn playlist_like(url: &str, mime: &str) -> Option<&'static str> {
    let path = url.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
    let mime = mime.to_ascii_lowercase();
    if mime.contains("mpegurl") || path.ends_with(".m3u8") {
        Some("hls")
    } else if mime.contains("dash+xml") || path.ends_with(".mpd") {
        Some("dash")
    } else {
        None
    }
}

fn media_file(url: &str, mime: &str) -> bool {
    let mime = mime.to_ascii_lowercase();
    let path = url.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
    ["video/mp4", "video/webm", "video/x-matroska", "video/quicktime", "video/x-m4v", "video/ogg"].iter().any(|m| mime.starts_with(m))
        || [".mp4", ".m4v", ".webm", ".mkv", ".mov"].iter().any(|e| path.ends_with(e))
}

// (Told the app, once each.)
fn media_found(browser: i32, item: Value) {
    let url = item["url"].as_str().unwrap_or_default().to_string();
    let mut seen = MEDIA_SEEN.lock().unwrap();
    let (parts, told) = seen.get_or_insert_with(HashMap::new).entry(browser).or_default();
    // (A page that plays on for days, each piece under a new address: not all of them kept; one
    // told again after that, at worst.)
    if told.len() > 2000 {
        told.clear();
    }
    if parts.len() > 2000 {
        parts.clear();
    }
    if parts.contains(&url) || !told.insert(url) {
        return;
    }
    MEDIA_FOUND.lock().unwrap().push((browser, item));
}

// An HLS playlist's text: a master's variants (and its parts noted), or a media playlist.
fn hls_found(browser: i32, url: &str, text: &str) {
    if !text.starts_with("#EXTM3U") {
        return;
    }
    if !text.contains("#EXT-X-STREAM-INF") {
        return media_found(browser, json!({ "url": url, "kind": "hls", "at": now_ms() }));
    }
    let abs = |u: &str| join_url(url, u.trim());
    let lines: Vec<&str> = text.lines().collect();
    let mut variants = vec![];
    let mut parts = vec![];
    for (i, line) in lines.iter().enumerate() {
        if line.starts_with("#EXT-X-MEDIA:")
            && let Some(u) = line.split("URI=\"").nth(1).and_then(|r| r.split('"').next()).and_then(abs)
        {
            parts.push(u);
        }
        if !line.starts_with("#EXT-X-STREAM-INF:") {
            continue;
        }
        let Some(u) = lines[i + 1..].iter().find(|l| !l.trim().is_empty() && !l.starts_with('#')).and_then(|l| abs(l)) else { continue };
        let attr = |k: &str| line.split([':', ',']).find_map(|a| a.strip_prefix(k)).map(str::to_string);
        let (w, h) = attr("RESOLUTION=").and_then(|r| r.split_once('x').map(|(w, h)| (w.parse().unwrap_or(0), h.parse().unwrap_or(0)))).unwrap_or((0u32, 0u32));
        variants.push(json!({ "url": u, "bandwidth": attr("BANDWIDTH=").and_then(|b| b.parse::<u64>().ok()).unwrap_or(0), "width": w, "height": h }));
        parts.push(u);
    }
    variants.sort_by_key(|v| std::cmp::Reverse((v["height"].as_u64().unwrap_or(0), v["bandwidth"].as_u64().unwrap_or(0))));
    {
        let mut seen = MEDIA_SEEN.lock().unwrap();
        let (known, _) = seen.get_or_insert_with(HashMap::new).entry(browser).or_default();
        known.extend(parts);
    }
    media_found(browser, json!({ "url": url, "kind": "hls", "variants": variants, "at": now_ms() }));
}

// `u` as an address, against `base` (a playlist's: its entries, absolute, rooted, or beside it).
fn join_url(base: &str, u: &str) -> Option<String> {
    if u.is_empty() {
        return None;
    }
    if u.starts_with("http://") || u.starts_with("https://") {
        return Some(u.to_string());
    }
    let (scheme, rest) = base.split_once("://")?;
    if let Some(r) = u.strip_prefix("//") {
        return Some(format!("{scheme}://{r}"));
    }
    let host = rest.split('/').next()?;
    if u.starts_with('/') {
        return Some(format!("{scheme}://{host}{u}"));
    }
    let path = rest.split(['?', '#']).next()?;
    let dir = &path[..path.rfind('/').map_or(path.len(), |i| i + 1)];
    let dir = if dir.contains('/') { dir.to_string() } else { format!("{dir}/") };
    // ("../" and "./" in it gone up and through, as an address has them: "../audio/a.m3u8" was
    // left in, and matched no request for the playlist it names.)
    let (way, query) = u.find(['?', '#']).map_or((u, ""), |i| u.split_at(i));
    if !way.split('/').any(|s| s == ".." || s == ".") {
        return Some(format!("{scheme}://{dir}{u}"));
    }
    let (host, under) = dir.split_once('/')?;
    let mut segments: Vec<&str> = under.split('/').filter(|s| !s.is_empty()).collect();
    let last = way.rsplit('/').next().unwrap_or("");
    for s in way.split('/') {
        match s {
            ".." => {
                segments.pop();
            }
            "." | "" => {}
            s => segments.push(s),
        }
    }
    let slash = if matches!(last, "" | "." | "..") && !segments.is_empty() { "/" } else { "" };
    Some(format!("{scheme}://{host}/{}{slash}{query}", segments.join("/")))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// The videos browser `browser`'s requests brought, since last asked (its view's events).
pub fn take_media(browser: i32) -> Vec<Value> {
    let mut found = MEDIA_FOUND.lock().unwrap();
    if found.is_empty() {
        return vec![];
    }
    let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut *found).into_iter().partition(|(b, _)| *b == browser);
    *found = rest;
    if mine.is_empty() {
        return vec![];
    }
    vec![json!({ "media": { "frame": "network", "url": "", "main": false, "items": mine.into_iter().map(|(_, v)| v).collect::<Vec<_>>() } })]
}

/// A browser's page loading again (or gone): what's been found of it, forgotten.
pub fn media_gone(browser: i32) {
    if let Some(seen) = MEDIA_SEEN.lock().unwrap().as_mut() {
        seen.remove(&browser);
    }
}

wrap_response_filter! {
    // A playlist's text kept as it passes (256 KB at most), passed on as it is.
    struct Keep {
        text: Arc<Mutex<Vec<u8>>>,
    }

    impl ResponseFilter {
        fn init_filter(&self) -> ::std::os::raw::c_int {
            1
        }

        fn filter(&self, data_in: Option<&mut Vec<u8>>, data_in_read: Option<&mut usize>, data_out: Option<&mut Vec<u8>>, data_out_written: Option<&mut usize>) -> ResponseFilterStatus {
            let Some(input) = data_in else {
                if let Some(w) = data_out_written {
                    *w = 0;
                }
                return ResponseFilterStatus::DONE;
            };
            let Some(out) = data_out else { return ResponseFilterStatus::ERROR };
            let n = input.len().min(out.len());
            out[..n].copy_from_slice(&input[..n]);
            if let Some(r) = data_in_read {
                *r = n;
            }
            if let Some(w) = data_out_written {
                *w = n;
            }
            let mut text = self.text.lock().unwrap();
            if text.len() < 256 * 1024 {
                text.extend_from_slice(&input[..n]);
            }
            ResponseFilterStatus::NEED_MORE_DATA
        }
    }
}

wrap_resource_request_handler! {
    pub struct Blocker;

    impl ResourceRequestHandler {
        // (On CEF's IO thread: the list is shared, read-locked.)
        fn on_before_resource_load(&self, browser: Option<&mut Browser>, _frame: Option<&mut Frame>, request: Option<&mut Request>, _callback: Option<&mut Callback>) -> ReturnValue {
            let Some(request) = request else { return ReturnValue::CONTINUE };
            request.set_header_by_name(Some(&"DNT".into()), Some(&"1".into()), 1);
            request.set_header_by_name(Some(&"Sec-GPC".into()), Some(&"1".into()), 1);
            if request.resource_type() == ResourceType::MAIN_FRAME {
                return ReturnValue::CONTINUE; // (a page asked for itself: shown, whatever it is)
            }
            let url = CefString::from(&request.url()).to_string();
            // (The page it's for: its first party; else what asked for it.)
            let mut source = CefString::from(&request.first_party_for_cookies()).to_string();
            if source.is_empty() {
                source = CefString::from(&request.referrer_url()).to_string();
            }
            // (A site left as it is: the tab's, its address's; not the frame's the request's from,
            // nor its first party, a frame's or its site's alone.)
            let top = browser.and_then(|b| b.main_frame()).map(|f| CefString::from(&f.url()).to_string()).unwrap_or_default();
            if unblocked(&top) {
                return ReturnValue::CONTINUE;
            }
            let method = CefString::from(&request.method()).to_string();
            if blocked(&url) || filtered(&url, &source, request_type(request.resource_type()), &method) {
                trace!("blocked {url} (for {source})");
                return ReturnValue::CANCEL;
            }
            ReturnValue::CONTINUE
        }

        // A playlist's (HLS, DASH): its text kept as it comes, for when it's done (below).
        fn resource_response_filter(&self, _browser: Option<&mut Browser>, _frame: Option<&mut Frame>, request: Option<&mut Request>, response: Option<&mut Response>) -> Option<ResponseFilter> {
            let (request, response) = (request?, response?);
            if response.status() != 200 || playlist_like(&CefString::from(&request.url()).to_string(), &CefString::from(&response.mime_type()).to_string()).is_none() {
                return None;
            }
            let text = Arc::new(Mutex::new(Vec::new()));
            MEDIA_TEXT.lock().unwrap().get_or_insert_with(HashMap::new).insert(request.identifier(), text.clone());
            Some(Keep::new(text))
        }

        // Done: a video found (a playlist read, a manifest, a whole file), told its view.
        // SALIR_REQUESTS=1: each request, as it's done, on stderr (its status, size, kind).
        fn on_resource_load_complete(&self, browser: Option<&mut Browser>, _frame: Option<&mut Frame>, request: Option<&mut Request>, response: Option<&mut Response>, status: UrlrequestStatus, received: i64) {
            let Some(request) = request else { return };
            let kept = MEDIA_TEXT.lock().unwrap().as_mut().and_then(|m| m.remove(&request.identifier()));

            if let (Some(b), Some(r)) = (browser.as_ref(), response.as_ref())
                && status == UrlrequestStatus::SUCCESS
            {
                let url = CefString::from(&request.url()).to_string();
                let mime = CefString::from(&r.mime_type()).to_string();
                let ranged = !CefString::from(&request.header_by_name(Some(&"Range".into()))).to_string().is_empty();
                match playlist_like(&url, &mime) {
                    Some("hls") if r.status() == 200 => {
                        if let Some(text) = kept {
                            hls_found(b.identifier(), &url, &String::from_utf8_lossy(&text.lock().unwrap()));
                        }
                    }
                    Some("dash") if r.status() == 200 => media_found(b.identifier(), json!({ "url": url, "kind": "dash", "at": now_ms() })),
                    _ if r.status() == 200 && !ranged && media_file(&url, &mime) && url.starts_with("http") => {
                        media_found(b.identifier(), json!({ "url": url, "kind": "file", "type": mime, "size": received.max(0), "at": now_ms() }));
                    }
                    _ => {}
                }
            }
            static REQUESTS: std::sync::OnceLock<bool> = std::sync::OnceLock::new(); // (read once: not for every request)
            if !*REQUESTS.get_or_init(|| std::env::var_os("SALIR_REQUESTS").is_some()) {
                return;
            }
            let code = response.map_or(0, |r| r.status());
            eprintln!("request {} {code} {:?} {received} B {:?}: {}", CefString::from(&request.method()), status, request.resource_type(), CefString::from(&request.url()));
        }
    }
}

/// Requests' handler for views: their privacy headers, the blocklist's and the filters' refusals.
pub fn request_handler() -> Option<ResourceRequestHandler> {
    // (One a thread (CEF asks on its IO thread), handed out again: it keeps nothing; one was made for every request.)
    thread_local! {
        static HANDLER: ResourceRequestHandler = Blocker::new();
    }
    Some(HANDLER.with(|h| h.clone()))
}

// ---------------------------------------------------------------- handlers

wrap_load_handler! {
    pub struct Loads {
        shared: Shared,
    }

    impl LoadHandler {
        fn on_loading_state_change(&self, _browser: Option<&mut Browser>, is_loading: ::std::os::raw::c_int, can_go_back: ::std::os::raw::c_int, can_go_forward: ::std::os::raw::c_int) {
            if is_loading == 0 {
                flush_soon(); // (a login's cookies: on disk, not only in memory)
            }
            push(&self.shared, json!({ "loading": is_loading != 0, "back": can_go_back != 0, "forward": can_go_forward != 0 }));
        }

        // (A frame starting a page, the view's volume not 1: its media scaled, before its scripts.)
        fn on_load_start(&self, browser: Option<&mut Browser>, frame: Option<&mut Frame>, _transition_type: TransitionType) {
            // (A page loading: its videos found again, as it fetches them.)
            if let (Some(b), Some(f)) = (browser.as_ref(), frame.as_ref())
                && f.is_main() == 1
            {
                media_gone(b.identifier());
                if let Some(web) = &mut self.shared.state.borrow_mut().web {
                    web.events.push(json!({ "media": { "reset": true } }));
                }
            }
            let volume = self.shared.state.borrow().web.as_ref().and_then(|w| w.volume).filter(|v| *v < 1.0);
            // (Not in a site left as it is, the tab's: nothing's put in its pages, nor their frames.)
            let top = match (&frame, browser) {
                (Some(f), _) if f.is_main() == 1 => CefString::from(&f.url()).to_string(),
                (_, Some(b)) => b.main_frame().map(|m| CefString::from(&m.url()).to_string()).unwrap_or_default(),
                _ => String::new(),
            };
            if let (Some(volume), Some(f)) = (volume, frame)
                && !unblocked(&top)
            {
                f.execute_java_script(Some(&format!("{VOLUME_JS}({volume})").as_str().into()), None, 0);
            }
        }

        fn on_load_error(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, error_code: Errorcode, error_text: Option<&CefString>, failed_url: Option<&CefString>) {
            if frame.is_none_or(|f| f.is_main() != 1) || error_code == Errorcode::ABORTED {
                return; // (a frame's, or stopped: another address asked for, a download)
            }
            let code = format!("{error_code:?}");
            push(&self.shared, json!({ "error": { "code": code, "text": error_text.map(|t| t.to_string()).unwrap_or_default(), "url": failed_url.map(|u| u.to_string()).unwrap_or_default() } }));
        }
    }
}

wrap_find_handler! {
    pub struct Finds {
        shared: Shared,
    }

    impl FindHandler {
        fn on_find_result(&self, _browser: Option<&mut Browser>, _identifier: ::std::os::raw::c_int, count: ::std::os::raw::c_int, _selection_rect: Option<&Rect>, active_match_ordinal: ::std::os::raw::c_int, final_update: ::std::os::raw::c_int) {
            push(&self.shared, json!({ "found": { "count": count, "active": active_match_ordinal, "final": final_update != 0 } }));
        }
    }
}

wrap_jsdialog_handler! {
    pub struct JsDialogs {
        shared: Shared,
    }

    impl JsdialogHandler {
        fn on_jsdialog(&self, _browser: Option<&mut Browser>, origin_url: Option<&CefString>, dialog_type: JsdialogType, message_text: Option<&CefString>, default_prompt_text: Option<&CefString>, callback: Option<&mut JsdialogCallback>, _suppress_message: Option<&mut ::std::os::raw::c_int>) -> ::std::os::raw::c_int {
            let Some(callback) = callback else { return 0 };
            let kind = match dialog_type {
                JsdialogType::CONFIRM => "confirm",
                JsdialogType::PROMPT => "prompt",
                _ => "alert",
            };
            let mut s = self.shared.state.borrow_mut();
            let Some(web) = &mut s.web else { return 0 };
            let id = web.next_id();
            web.dialogs.insert(id, callback.clone());
            web.events.push(json!({ "dialog": { "id": id, "type": kind, "message": message_text.map(|t| t.to_string()).unwrap_or_default(), "value": default_prompt_text.map(|t| t.to_string()).unwrap_or_default(), "origin": origin_url.map(|t| t.to_string()).unwrap_or_default() } }));
            1
        }

        // "Leave the page?": it's left (the app asks, if it wants to).
        fn on_before_unload_dialog(&self, _browser: Option<&mut Browser>, _message_text: Option<&CefString>, _is_reload: ::std::os::raw::c_int, callback: Option<&mut JsdialogCallback>) -> ::std::os::raw::c_int {
            if let Some(callback) = callback {
                callback.cont(1, None);
            }
            1
        }

        fn on_reset_dialog_state(&self, _browser: Option<&mut Browser>) {
            if let Some(web) = &mut self.shared.state.borrow_mut().web {
                web.dialogs.clear();
            }
        }
    }
}

wrap_download_handler! {
    pub struct Downloads {
        shared: Shared,
    }

    impl DownloadHandler {
        fn can_download(&self, _browser: Option<&mut Browser>, _url: Option<&CefString>, _request_method: Option<&CefString>) -> ::std::os::raw::c_int {
            1
        }

        fn on_before_download(&self, _browser: Option<&mut Browser>, download_item: Option<&mut DownloadItem>, suggested_name: Option<&CefString>, callback: Option<&mut BeforeDownloadCallback>) -> ::std::os::raw::c_int {
            let (Some(item), Some(callback)) = (download_item, callback) else { return 0 };
            // Handed off (the view's "handOff"): the app's to download (a download manager's), not
            // here; but what the app itself asks for here ({download: url}: one it couldn't hand on).
            // (Asked for by the address it was: one that redirects comes here by another, and was handed
            // off after all, again and again as each answer redirected somewhere new.)
            let url = CefString::from(&item.url()).to_string();
            let original = CefString::from(&item.original_url()).to_string();
            if let Some(web) = &mut self.shared.state.borrow_mut().web
                && web.hand_off
                && (url.starts_with("http://") || url.starts_with("https://"))
                && !(web.downloading.remove(&original) | web.downloading.remove(&url))
            {
                let name = suggested_name.map(|n| n.to_string()).unwrap_or_default();
                web.events.push(json!({ "handOff": { "url": url, "name": name, "mime": CefString::from(&item.mime_type()).to_string(), "size": item.total_bytes() } }));
                return 0; // (not downloaded here: CEF's default for a view, canceled)
            }
            let dir = self.shared.state.borrow().web.as_ref().and_then(|w| w.downloads_dir.clone()).unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Downloads"));
            let _ = std::fs::create_dir_all(&dir);
            let name = suggested_name.map(|n| n.to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| "download".into());
            let name: String = name.chars().map(|c| if c == '/' || c == '\0' { '_' } else { c }).collect();
            let path = unique(&dir, &name);
            callback.cont(Some(&path.to_string_lossy().as_ref().into()), 0);
            push(&self.shared, json!({ "download": { "id": item.id(), "url": CefString::from(&item.url()).to_string(), "name": path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), "path": path.to_string_lossy(), "received": 0, "total": item.total_bytes(), "speed": 0, "state": "started" } }));
            1
        }

        fn on_download_updated(&self, _browser: Option<&mut Browser>, download_item: Option<&mut DownloadItem>, callback: Option<&mut DownloadItemCallback>) {
            let Some(item) = download_item else { return };
            let id = item.id();
            let state = if item.is_complete() == 1 {
                "complete"
            } else if item.is_canceled() == 1 {
                "canceled"
            } else if item.is_interrupted() == 1 {
                "interrupted"
            } else if item.is_paused() == 1 {
                "paused"
            } else {
                "progress"
            };
            let path = CefString::from(&item.full_path()).to_string();
            // (Its controls every view's: a download started in one tab, stopped from another.)
            DOWNLOADS.with(|d| {
                let mut d = d.borrow_mut();
                if let Some(callback) = callback {
                    d.insert(id, callback.clone());
                }
                if state != "progress" && state != "paused" {
                    d.remove(&id);
                }
            });
            let mut s = self.shared.state.borrow_mut();
            let Some(web) = &mut s.web else { return };
            // (Progress four times a second at most; a change of state at once.)
            let now = Instant::now();
            if let Some((at, last)) = web.told.get(&id)
                && last == state
                && state == "progress"
                && now - *at < Duration::from_millis(250)
            {
                return;
            }
            web.told.insert(id, (now, state.to_string()));
            web.events.push(json!({ "download": { "id": id, "url": CefString::from(&item.url()).to_string(), "name": Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), "path": path, "received": item.received_bytes(), "total": item.total_bytes(), "speed": item.current_speed(), "state": state } }));
        }
    }
}

// `name` in `dir`, or "name (2).ext"... if it's there already.
fn unique(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    (2..).map(|n| dir.join(format!("{stem} ({n}){ext}"))).find(|p| !p.exists()).unwrap()
}

wrap_pdf_print_callback! {
    struct Printed {
        shared: Shared,
    }

    impl PdfPrintCallback {
        fn on_pdf_print_finished(&self, path: Option<&CefString>, ok: ::std::os::raw::c_int) {
            push(&self.shared, json!({ "pdf": { "path": path.map(|p| p.to_string()).unwrap_or_default(), "ok": ok == 1 } }));
        }
    }
}

/// A view's context menu (CEF's own has nothing: the app's page shows one).
pub fn context_menu(shared: &Shared, params: &ContextMenuParams) {
    let s = |v: CefStringUserfree| CefString::from(&v).to_string();
    let media = match params.media_type() {
        ContextMenuMediaType::IMAGE => "image",
        ContextMenuMediaType::VIDEO => "video",
        ContextMenuMediaType::AUDIO => "audio",
        ContextMenuMediaType::CANVAS => "canvas",
        _ => "",
    };
    // (A misspelled word right-clicked: the dictionary's suggestions for it.)
    let mut list = CefStringList::new();
    params.dictionary_suggestions(Some(&mut list));
    let suggestions: Vec<String> = list.into_iter().collect();
    let video = shared.state.borrow_mut().web.as_mut().and_then(|w| w.video_note.take()).filter(|(_, at)| at.elapsed() < Duration::from_secs(3)).map(|(u, _)| u);
    push(shared, json!({ "menu": { "x": params.xcoord(), "y": params.ycoord(), "link": s(params.link_url()), "src": s(params.source_url()), "media": media, "selection": s(params.selection_text()), "editable": params.is_editable() == 1, "page": s(params.page_url()), "frame": s(params.frame_url()), "title": s(params.title_text()), "video": video, "misspelled": s(params.misspelled_word()), "suggestions": suggestions } }));
}

/// A view's page's file dialog: the app's to answer ("files").
pub fn file_dialog(shared: &Shared, mode: FileDialogMode, accept: Vec<String>, callback: &FileDialogCallback) {
    let mode = match mode {
        FileDialogMode::OPEN_MULTIPLE => "multiple",
        FileDialogMode::OPEN_FOLDER => "folder",
        FileDialogMode::SAVE => "save",
        _ => "open",
    };
    let mut s = shared.state.borrow_mut();
    let Some(web) = &mut s.web else { return };
    let id = web.next_id();
    web.file_dialogs.insert(id, callback.clone());
    web.events.push(json!({ "files": { "id": id, "mode": mode, "accept": accept } }));
}

/// The app page's message to a view: done to it.
pub fn command(shared: &Shared, browser: Option<Browser>, m: &Value) {
    let Some(browser) = browser else { return };
    let host = browser.host();
    let frame = browser.main_frame();
    let str_of = |k: &str| m.get(k).and_then(Value::as_str);
    if let Some(url) = str_of("go") {
        if let Some(f) = &frame {
            f.load_url(Some(&url.into()));
        }
    }
    if let Some(Value::Object(d)) = m.get("notifications") {
        crate::notify::decide(Some(&browser), d);
    }
    if let Some(path) = str_of("unblocked") {
        set_unblocked(path);
    }
    // The word right-clicked, misspelled: replaced by the one picked, or the dictionary's from now on.
    if let (Some(word), Some(h)) = (str_of("replaceMisspelling"), &host) {
        h.replace_misspelling(Some(&word.into()));
    }
    if let (Some(word), Some(h)) = (str_of("addToDictionary"), &host) {
        h.add_word_to_dictionary(Some(&word.into()));
    }
    if let Some(path) = str_of("userscripts") {
        crate::userscripts::set(path);
    }
    // A DevTools call to its page ({"cdp": {method, params, id?}}: Network.setCookies, say); with
    // an id (1 to 899999), its answer told: {"cdp": {id, ok, result}} (Runtime.evaluate's value,
    // say), as its other events are.
    if let (Some(cdp), Some(h)) = (m.get("cdp"), &host)
        && let Some(method) = cdp.get("method").and_then(Value::as_str)
    {
        let asked = cdp.get("id").and_then(Value::as_u64).filter(|id| (1..900_000).contains(id));
        if asked.is_some() {
            let mut st = shared.state.borrow_mut();
            if let Some(web) = &mut st.web
                && web.cdp_observer.is_none()
            {
                let mut observer = CdpAnswers::new(shared.clone());
                web.cdp_observer = h.add_dev_tools_message_observer(Some(&mut observer));
            }
        }
        let id = asked.unwrap_or(900_000 + (std::process::id() as u64 % 1000));
        let message = json!({ "id": id, "method": method, "params": cdp.get("params").cloned().unwrap_or(json!({})) }).to_string();
        h.send_dev_tools_message(Some(message.as_bytes()));
    }
    if let Some(e) = m.get("notificationEvent")
        && let (Some(id), Some(kind)) = (e.get("id").and_then(Value::as_str), e.get("type").and_then(Value::as_str))
        && let Some(web) = &mut shared.state.borrow_mut().web
    {
        crate::notify::event(Some(&browser), id, kind, &mut web.notified);
    }
    if m.get("back").is_some() {
        browser.go_back();
    }
    if m.get("forward").is_some() {
        browser.go_forward();
    }
    if let Some(r) = m.get("reload") {
        if r.as_bool() == Some(true) { browser.reload_ignore_cache() } else { browser.reload() }
    }
    if m.get("stop").is_some() {
        browser.stop_load();
    }
    if let (Some(z), Some(h)) = (m.get("zoom").and_then(Value::as_f64), &host) {
        h.set_zoom_level(z);
    }
    if let (Some(f), Some(h)) = (m.get("find"), &host) {
        let text = f.get("text").and_then(Value::as_str).unwrap_or("");
        let b = |k: &str, d: bool| f.get(k).and_then(Value::as_bool).unwrap_or(d) as i32;
        if text.is_empty() {
            h.stop_finding(1);
        } else {
            h.find(Some(&text.into()), b("forward", true), b("matchCase", false), b("next", false));
        }
    }
    if let (Some(_), Some(h)) = (m.get("findStop"), &host) {
        h.stop_finding(1);
    }
    if let (Some(what), Some(f)) = (str_of("edit"), &frame) {
        match what {
            "undo" => f.undo(),
            "redo" => f.redo(),
            "cut" => f.cut(),
            "copy" => f.copy(),
            "paste" => f.paste(),
            "selectAll" => f.select_all(),
            _ => {}
        }
    }
    if let Some(d) = m.get("dialog") {
        let id = d.get("id").and_then(Value::as_u64).unwrap_or(0);
        let callback = shared.state.borrow_mut().web.as_mut().and_then(|w| w.dialogs.remove(&id));
        if let Some(cb) = callback {
            let text = d.get("text").and_then(Value::as_str).unwrap_or("");
            cb.cont(d.get("ok").and_then(Value::as_bool).unwrap_or(false) as i32, Some(&text.into()));
        }
    }
    // A site's login answered (ask_auth): {"auth": {id, username, password}}, or {id, cancel: true}.
    if let Some(d) = m.get("auth") {
        let id = d.get("id").and_then(Value::as_u64).unwrap_or(0);
        let waiting = {
            let mut w = AUTH_WAITING.lock().unwrap();
            w.iter().position(|(i, _)| *i == id).map(|at| w.remove(at).1)
        };
        if let Some(AuthWaiting(cb)) = waiting {
            if d.get("cancel").and_then(Value::as_bool).unwrap_or(false) {
                cb.cancel();
            } else {
                let (u, p) = (d.get("username").and_then(Value::as_str).unwrap_or(""), d.get("password").and_then(Value::as_str).unwrap_or(""));
                cb.cont(Some(&u.into()), Some(&p.into()));
            }
        }
    }
    if let Some(d) = m.get("files") {
        let id = d.get("id").and_then(Value::as_u64).unwrap_or(0);
        let callback = shared.state.borrow_mut().web.as_mut().and_then(|w| w.file_dialogs.remove(&id));
        if let Some(cb) = callback {
            let paths: Vec<String> = d.get("paths").and_then(Value::as_array).map(|a| a.iter().filter_map(|p| p.as_str().map(str::to_owned)).collect()).unwrap_or_default();
            crate::browser::give_files(&cb, &paths);
        }
    }
    if let (Some(url), Some(h)) = (str_of("download"), &host) {
        // (Downloaded here, not handed off again: the app's asked for it.)
        if let Some(web) = &mut shared.state.borrow_mut().web {
            web.downloading.insert(url.to_string());
        }
        h.start_download(Some(&url.into()));
    }
    if let Some(d) = m.get("downloadControl") {
        let id = d.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let callback = DOWNLOADS.with(|d| d.borrow().get(&id).cloned());
        if let Some(cb) = callback {
            match d.get("action").and_then(Value::as_str) {
                Some("cancel") => cb.cancel(),
                Some("pause") => cb.pause(),
                Some("resume") => cb.resume(),
                _ => {}
            }
        }
    }
    if let (Some(path), Some(h)) = (str_of("pdf"), &host) {
        let settings = PdfPrintSettings { print_background: 1, ..Default::default() };
        h.print_to_pdf(Some(&path.into()), Some(&settings), Some(&mut Printed::new(shared.clone())));
    }
    if let (Some(mute), Some(h)) = (m.get("mute").and_then(Value::as_bool), &host) {
        h.set_audio_muted(mute as i32);
        if let Some(web) = &mut shared.state.borrow_mut().web {
            web.muted = mute;
        }
    }
    if let Some(volume) = m.get("volume").and_then(Value::as_f64) {
        let volume = volume.clamp(0.0, 1.0);
        if let Some(web) = &mut shared.state.borrow_mut().web {
            web.volume = Some(volume);
        }
        let code = format!("{VOLUME_JS}({volume})");
        let left = unblocked(&browser.main_frame().map(|m| CefString::from(&m.url()).to_string()).unwrap_or_default()); // (a site left as it is: nothing run in it)
        let mut ids = CefStringList::new();
        browser.frame_identifiers(Some(&mut ids));
        for id in ids.into_iter() {
            if let Some(f) = browser.frame_by_identifier(Some(&CefString::from(id.as_str()))) {
                if !left {
                    f.execute_java_script(Some(&code.as_str().into()), None, 0);
                }
                if let Some(mut msg) = process_message_create(Some(&VOLUME.into())) {
                    if let Some(a) = msg.argument_list() {
                        a.set_string(0, Some(&volume.to_string().as_str().into()));
                    }
                    f.send_process_message(ProcessId::RENDERER, Some(&mut msg));
                }
            }
        }
    }
    if let Some(keys) = m.get("keys") {
        set_keys(shared, keys);
    }
    // Copy, cut: the page's selection, read in its process (browser.rs), comes back as {copied}.
    if m.get("copy").is_some()
        && let Some(f) = browser.focused_frame().or_else(|| browser.main_frame())
        && let Some(mut msg) = process_message_create(Some(&COPY.into()))
    {
        if let Some(args) = msg.argument_list() {
            args.set_bool(0, m.get("cut").and_then(Value::as_bool).unwrap_or(false) as i32);
        }
        f.send_process_message(ProcessId::RENDERER, Some(&mut msg));
        if let Some(web) = &mut shared.state.borrow_mut().web {
            web.copy_asked = Some(Instant::now());
        }
    }
    // Paste: the text typed in where the page's caret is (the desktop's clipboard is the app's to read).
    if let (Some(text), Some(h)) = (str_of("paste"), &host) {
        h.ime_commit_text(Some(&text.into()), Some(&Range { from: u32::MAX, to: u32::MAX }), 0);
    }
    // The video last right-clicked: its stats over it, or not (every frame told: it may be in one).
    // A popup it opened, not wanted (the app's done something else with its address).
    if let Some(id) = m.get("discardPopup").and_then(Value::as_u64) {
        discard(id);
    }
    // (Tests, with SALIR_TEST_EVAL=1 only: {evalTest: {code, frame}}, a script run in the frames
    // whose address has `frame` in it, every one if none.)
    if let Some(t) = m.get("evalTest")
        && std::env::var_os("SALIR_TEST_EVAL").is_some()
    {
        let code = t.get("code").and_then(Value::as_str).unwrap_or("");
        let want = t.get("frame").and_then(Value::as_str).unwrap_or("");
        let mut ids = CefStringList::new();
        browser.frame_identifiers(Some(&mut ids));
        for id in ids {
            if let Some(f) = browser.frame_by_identifier(Some(&id.as_str().into()))
                && CefString::from(&f.url()).to_string().contains(want)
            {
                f.execute_java_script(Some(&code.into()), Some(&"salir://test.js".into()), 1);
            }
        }
    }
    if m.get("videoStats").is_some() {
        let mut ids = CefStringList::new();
        browser.frame_identifiers(Some(&mut ids));
        for id in ids {
            if let (Some(f), Some(mut msg)) = (browser.frame_by_identifier(Some(&id.as_str().into())), process_message_create(Some(&crate::media::STATS.into()))) {
                f.send_process_message(ProcessId::RENDERER, Some(&mut msg));
            }
        }
    }
    // Its developer tools: a window of Chrome's own (CEF's only kind for them: "windowless
    // rendering is not supported for this DevTools window"), a client of their own. Again: shown
    // again; false: closed.
    if let (Some(on), Some(h)) = (m.get("devtools"), &host) {
        if on.as_bool() == Some(false) {
            h.close_dev_tools();
        } else {
            h.show_dev_tools(Some(&WindowInfo::default()), Some(&mut crate::browser::DevToolsClient::new()), None, None);
        }
    }
}

/// The keys the app's page keeps while the view has the keyboard ("Ctrl+L"...).
pub fn set_keys(shared: &Shared, keys: &Value) {
    if let Some(web) = &mut shared.state.borrow_mut().web {
        web.keys = keys.as_array().map(|a| a.iter().filter_map(|k| k.as_str()).map(normal_key).collect()).unwrap_or_default();
    }
}

/// A key's name as views' keys are matched: modifiers in one order (Ctrl, Alt, Shift,
/// Super), a letter in upper case ("ctrl+shift+t" -> "Ctrl+Shift+T").
pub fn normal_key(combo: &str) -> String {
    let parts: Vec<&str> = if combo.len() > 1 && combo.ends_with("++") { combo[..combo.len() - 2].split('+').filter(|p| !p.is_empty()).chain(["+"]).collect() } else { combo.split('+').collect() };
    let (mods, key) = parts.split_at(parts.len().saturating_sub(1));
    let has = |m: &str| mods.iter().any(|p| p.eq_ignore_ascii_case(m));
    let mut out = String::new();
    for (name, alias) in [("Ctrl", "Control"), ("Alt", "Alt"), ("Shift", "Shift"), ("Super", "Meta")] {
        if has(name) || has(alias) {
            out.push_str(name);
            out.push('+');
        }
    }
    let key = key.first().copied().unwrap_or("");
    if key.chars().count() == 1 { out.push_str(&key.to_uppercase()) } else { out.push_str(key) }
    out
}

wrap_dev_tools_message_observer! {
    // A view's DevTools answers to calls the app's page made with an id (command's cdp), told it.
    struct CdpAnswers {
        shared: Shared,
    }

    impl DevToolsMessageObserver {
        fn on_dev_tools_method_result(&self, _browser: Option<&mut Browser>, message_id: ::std::os::raw::c_int, success: ::std::os::raw::c_int, result: Option<&[u8]>) {
            if !(1..900_000).contains(&message_id) {
                return;
            }
            let result: Value = result.and_then(|r| serde_json::from_slice(r).ok()).unwrap_or(Value::Null);
            let mut st = self.shared.state.borrow_mut();
            if let Some(web) = &mut st.web {
                web.events.push(json!({ "cdp": { "id": message_id, "ok": success != 0, "result": result } }));
            }
        }
    }
}
