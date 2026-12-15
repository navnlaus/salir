//! Everything that touches CEF (cef-rs's bindings to its C API: kept here, so
//! they could be swapped for others without the rest knowing).
//!
//! A page is drawn off screen, each frame handed over as a GPU texture (a dmabuf
//! on Linux) and copied into the window's own on the GPU, before CEF has its
//! buffer back. Pages talk to the app through window.salir (bridge.js): bound in
//! each page's process (the renderer: this program again), as process messages.

use crate::gpu::{Gpu, Layer, PAGE_FORMAT};
use cef::*;
use serde_json::Value;
use std::{cell::RefCell, collections::HashMap, rc::Rc};
use winit::window::CursorIcon;

const BRIDGE: &str = include_str!("bridge.js");

// How long after a frame it's copied again (PageState::settle): its drawing through by then.
const SETTLE: std::time::Duration = std::time::Duration::from_millis(40);

// Certificates trusted whatever their errors (an app's own server's, made for the run: its
// HTTPS, for HTTP/2), as DER: exactly these, nothing else.
static TRUSTED: std::sync::Mutex<Vec<Vec<u8>>> = std::sync::Mutex::new(Vec::new());

/// `pem` (one certificate) trusted from now on, for this process's pages.
pub fn trust_certificate(pem: &str) -> Result<(), String> {
    let body: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    let der = base64(body.trim()).ok_or("not a PEM certificate")?;
    let mut trusted = TRUSTED.lock().unwrap();
    if !trusted.contains(&der) {
        trusted.push(der);
    }
    Ok(())
}

fn base64(text: &str) -> Option<Vec<u8>> {
    let value = |c: u8| match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let digits: Vec<u8> = text.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=').map(value).collect::<Option<_>>()?;
    let mut out = Vec::with_capacity(digits.len() * 3 / 4);
    for chunk in digits.chunks(4) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, d)| n | (*d as u32) << (18 - 6 * i));
        out.extend_from_slice(&n.to_be_bytes()[1..chunk.len()]);
    }
    (!out.is_empty()).then_some(out)
}
const MESSAGE: &str = "salir";

/// This process, if it's one of CEF's others (a page's, the GPU's...): run as
/// that, its exit code. None: the app's (CEF's browser process).
pub fn subprocess() -> Option<i32> {
    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);
    let args = args::Args::new();
    let is_browser = args.as_cmd_line().is_none_or(|cmd| cmd.has_switch(Some(&"type".into())) != 1);
    let code = execute_process(Some(args.as_main_args()), Some(&mut SalirApp::new()), std::ptr::null_mut());
    (!is_browser).then_some(code)
}

/// CEF started, its data (cache, cookies) in `cache`.
pub fn start(cache: &std::path::Path) -> bool {
    let args = args::Args::new();
    let settings = Settings {
        windowless_rendering_enabled: 1,
        external_message_pump: 1,
        no_sandbox: 1,
        root_cache_path: cache.to_string_lossy().as_ref().into(),
        log_severity: match std::env::var("SALIR_LOG").as_deref() {
            Ok("verbose") => LogSeverity::VERBOSE,
            Ok(_) => LogSeverity::INFO,
            Err(_) => LogSeverity::ERROR,
        },
        ..Default::default()
    };
    crate::web::set_root(cache);
    crate::web::watch_color_scheme();
    initialize(Some(args.as_main_args()), Some(&settings), Some(&mut SalirApp::new()), std::ptr::null_mut()) == 1
}

/// CEF's work since last asked (when it asked for it: app::schedule_pump, and often).
pub fn work() {
    do_message_loop_work();
    // And GLib's: Chromium watches its connections to the desktop (Wayland's, D-Bus) through
    // GLib's main loop on Linux, which the app has to run when it pumps CEF itself. (Without it a
    // direct window never hears from the compositor: it's never shown.)
    #[cfg(target_os = "linux")]
    for _ in 0..64 {
        if unsafe { g_main_context_iteration(std::ptr::null_mut(), 0) } == 0 {
            break;
        }
    }
}

#[cfg(target_os = "linux")]
unsafe extern "C" {
    fn g_main_context_iteration(context: *mut std::ffi::c_void, may_block: i32) -> i32;
}

pub fn shutdown() {
    cef::shutdown();
}

wrap_app! {
    struct SalirApp;

    impl App {
        fn on_before_command_line_processing(&self, _process_type: Option<&CefStringUtf16>, command_line: Option<&mut CommandLine>) {
            let Some(command_line) = command_line else { return };
            // (And nothing to Google behind the page's back: Chrome's updates, pings, checks.)
            // (disable-chrome-login-prompt: a site's login asked of salir (auth_credentials), not
            // in Chrome's own window, which a page with a tab gets otherwise.)
            for switch in ["disable-chrome-login-prompt", "no-startup-window", "noerrdialogs", "hide-crash-restore-bubble", "disable-session-crashed-bubble", "disable-background-networking", "disable-component-update", "disable-domain-reliability", "disable-client-side-phishing-detection", "no-pings", "disable-sync"] {
                command_line.append_switch(Some(&switch.into()));
            }
            // (The desktop dark as salir starts: every page told so, whatever this Chromium's own
            // way of knowing (a build without GTK, Arch's: its pages light in a desktop session,
            // the profiles' scheme set or not).)
            if crate::web::desktop_dark() {
                command_line.append_switch(Some(&"force-dark-mode".into()));
            }
            // Chrome's features that reach Google anyway: the Optimization Guide installs its
            // on-device AI models' manifest (a component, on demand: --disable-component-update
            // doesn't stop that); the clock checked against Google's; AI Mode's eligibility asked.
            // Added to the features switched off already (CEF's): a second switch would replace them.
            let off = ["OptimizationGuideManifestBroker", "OptimizationGuideModelExecution", "OptimizationHints", "OnDeviceModelBackgroundDownload", "NetworkTimeServiceQuerying", "AimServerEligibilityEnabled", "AimServerRequestOnStartupEnabled"];
            let name: CefString = "disable-features".into();
            let already = CefString::from(&command_line.switch_value(Some(&name))).to_string();
            let all = already.split(',').filter(|f| !f.is_empty()).chain(off).collect::<Vec<_>>().join(",");
            command_line.append_switch_with_value(Some(&name), Some(&all.as_str().into()));
            // And whatever else asks the component updater for something: its server's nowhere.
            command_line.append_switch_with_value(Some(&"component-updater".into()), Some(&"url-source=http://127.0.0.1:9/".into()));
            // Cookies (and saved passwords) encrypted with Chromium's own key, not one from the
            // desktop's keyring: one that isn't open yet as salir starts (after a reboot) would
            // leave every cookie unreadable, every site logged out.
            command_line.append_switch_with_value(Some(&"password-store".into()), Some(&"basic".into()));
            // Video frames not in GPU memory buffers (dmabufs) of Chromium's own: on NVIDIA's driver
            // their mapping fails now and then ("Failed to map NvKmsKapiMemory"), and the process
            // using them dies (Chromium's GPU process: SIGTRAP; Brave's tabs did too, till this).
            command_line.append_switch(Some(&"disable-gpu-memory-buffer-video-frames".into()));
            // Every page may play sound at once (Chromium's rule is a click in the page first: a stream
            // opened again, the browser started again, began muted).
            command_line.append_switch_with_value(Some(&"autoplay-policy".into()), Some(&"no-user-gesture-required".into()));
            // SALIR_CHROMIUM_FLAGS="name=value name": Chromium's own switches, passed on. Features
            // (enable-features, disable-features) added to those already given (salir's own, an
            // earlier one's), not put in their place.
            for switch in std::env::var("SALIR_CHROMIUM_FLAGS").unwrap_or_default().split_whitespace() {
                let switch = switch.trim_start_matches('-');
                match switch.split_once('=') {
                    Some((name @ ("enable-features" | "disable-features"), value)) => {
                        let key: CefString = name.into();
                        let already = CefString::from(&command_line.switch_value(Some(&key))).to_string();
                        let all = already.split(',').chain(value.split(',')).filter(|f| !f.is_empty()).collect::<Vec<_>>().join(",");
                        command_line.append_switch_with_value(Some(&key), Some(&all.as_str().into()));
                    }
                    Some((name, value)) => command_line.append_switch_with_value(Some(&name.into()), Some(&value.into())),
                    None => command_line.append_switch(Some(&switch.into())),
                }
            }
        }

        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(Pump::new())
        }

        fn render_process_handler(&self) -> Option<RenderProcessHandler> {
            Some(Bridge::new())
        }
    }
}

wrap_browser_process_handler! {
    struct Pump;

    impl BrowserProcessHandler {
        fn on_schedule_message_pump_work(&self, delay_ms: i64) {
            crate::app::schedule_pump(delay_ms);
        }

    }
}

// In a page's process: window.salir, its native half a function that sends a process message.
// Not in a web view's (web.rs): a web page's, not the app's (marked so as it's made: extra_info).
thread_local! {
    // Web views' pages in this process: by browser, their cosmetic file and the file of sites left as they are.
    static WEB_PAGES: RefCell<HashMap<i32, (Option<String>, Option<String>)>> = RefCell::new(Default::default());
    // By browser: the app's userscripts' file (userscripts.rs).
    static USERSCRIPTS: RefCell<HashMap<i32, String>> = RefCell::new(Default::default());
    // By browser: its volume as last told (web.rs: VOLUME), for its pages as they start.
    static VOLUMES: RefCell<HashMap<i32, f64>> = RefCell::new(Default::default());
    // By browser: its profile's in memory (a private window's), it's a direct window's (web.rs: extra_info).
    static MARKS: RefCell<HashMap<i32, (bool, bool)>> = RefCell::new(Default::default());
}

wrap_render_process_handler! {
    struct Bridge;

    impl RenderProcessHandler {
        fn on_browser_created(&self, browser: Option<&mut Browser>, extra_info: Option<&mut DictionaryValue>) {
            let (Some(browser), Some(extra)) = (browser, extra_info) else { return };
            if extra.bool(Some(&crate::web::WEB_MARK.into())) == 1 {
                let cosmetic = CefString::from(&extra.string(Some(&crate::cosmetic::SWITCH.into()))).to_string();
                let unblocked = CefString::from(&extra.string(Some(&crate::web::UNBLOCKED_SWITCH.into()))).to_string();
                let scripts = CefString::from(&extra.string(Some(&crate::userscripts::SWITCH.into()))).to_string();
                if !scripts.is_empty() {
                    USERSCRIPTS.with(|u| u.borrow_mut().insert(browser.identifier(), scripts));
                }
                WEB_PAGES.with(|w| w.borrow_mut().insert(browser.identifier(), ((!cosmetic.is_empty()).then_some(cosmetic), (!unblocked.is_empty()).then_some(unblocked))));
                MARKS.with(|m| m.borrow_mut().insert(browser.identifier(), (extra.bool(Some(&crate::web::PRIVATE_MARK.into())) == 1, extra.bool(Some(&crate::web::DIRECT_MARK.into())) == 1)));
                crate::notify::page_created(browser.identifier(), CefString::from(&extra.string(Some(&crate::notify::SWITCH.into()))).to_string());
            }
        }

        fn on_browser_destroyed(&self, browser: Option<&mut Browser>) {
            if let Some(browser) = browser {
                WEB_PAGES.with(|w| w.borrow_mut().remove(&browser.identifier()));
                VOLUMES.with(|v| v.borrow_mut().remove(&browser.identifier()));
                MARKS.with(|m| m.borrow_mut().remove(&browser.identifier()));
                USERSCRIPTS.with(|u| u.borrow_mut().remove(&browser.identifier()));
                crate::notes::page_gone(browser.identifier());
                crate::notify::page_destroyed(browser.identifier());
            }
        }

        // A web page's selection asked for (web.rs: copy, cut): its text sent back.
        fn on_process_message_received(&self, browser: Option<&mut Browser>, frame: Option<&mut Frame>, _source_process: ProcessId, message: Option<&mut ProcessMessage>) -> ::std::os::raw::c_int {
            let (Some(frame), Some(message)) = (frame, message) else { return 0 };
            let name = CefString::from(&message.name()).to_string();
            if name == crate::web::VOLUME {
                if let (Some(b), Some(a)) = (browser.as_ref(), message.argument_list()) {
                    let v = CefString::from(&a.string(0)).to_string().parse().unwrap_or(1.0);
                    VOLUMES.with(|m| m.borrow_mut().insert(b.identifier(), v));
                }
                return 1;
            }
            if name == crate::notify::DECIDED {
                if let (Some(b), Some(a)) = (browser, message.argument_list()) {
                    crate::notify::page_decided(b.identifier(), CefString::from(&a.string(0)).to_string());
                }
                return 1;
            }
            if name == crate::media::STATS {
                if let Some(context) = frame.v8_context() {
                    let (mut retval, mut exception) = (None, None);
                    context.eval(Some(&"dispatchEvent(new CustomEvent('salir-video-stats'))".into()), Some(&"salir://stats.js".into()), 1, Some(&mut retval), Some(&mut exception));
                }
                return 1;
            }
            if name != crate::web::COPY {
                return 0;
            }
            let cut = message.argument_list().is_some_and(|a| a.bool(0) == 1);
            let Some(context) = frame.v8_context() else { return 1 };
            let code = format!("(() => {{ const a = document.activeElement; let t; if (a && /^(INPUT|TEXTAREA)$/.test(a.tagName) && typeof a.selectionStart === 'number') t = a.value.slice(a.selectionStart, a.selectionEnd); else t = String(getSelection()); if ({cut} && t) document.execCommand('delete'); return t; }})()");
            let (mut retval, mut exception) = (None, None);
            context.eval(Some(&code.as_str().into()), Some(&"salir://copy.js".into()), 1, Some(&mut retval), Some(&mut exception));
            let text = retval.map(|v| CefString::from(&v.string_value()).to_string()).unwrap_or_default();
            if let Some(mut reply) = process_message_create(Some(&crate::web::COPIED.into())) {
                if let Some(args) = reply.argument_list() {
                    args.set_string(0, Some(&text.as_str().into()));
                }
                frame.send_process_message(ProcessId::BROWSER, Some(&mut reply));
            }
            1
        }

        fn on_context_created(&self, browser: Option<&mut Browser>, frame: Option<&mut Frame>, context: Option<&mut V8Context>) {
            let web = browser.as_ref().and_then(|b| WEB_PAGES.with(|w| w.borrow().get(&b.identifier()).cloned()));
            let browser_id = browser.as_ref().map(|b| b.identifier());
            let (private, direct) = browser_id.and_then(|id| MARKS.with(|m| m.borrow().get(&id).copied())).unwrap_or_default();
            // (This process's note: the page it runs, the app's or a web view's: notes.rs.)
            if let (Some(id), Some(f)) = (browser_id, frame.as_ref())
                && f.is_main() == 1
            {
                // (Not a private window's: its addresses are written nowhere, a file for whoever
                // lists processes neither.)
                if !private {
                    crate::notes::page(id, &CefString::from(&f.url()).to_string(), web.is_some());
                }
                // (A web view's: the app told which process its page is in.)
                if web.is_some()
                    && let Some(mut msg) = process_message_create(Some(&crate::notes::PROCESS.into()))
                {
                    if let Some(a) = msg.argument_list() {
                        a.set_int(0, std::process::id() as i32);
                    }
                    f.send_process_message(ProcessId::BROWSER, Some(&mut msg));
                }
            }
            if browser.is_none() || web.is_some() {
                // A web page's: no window.salir; its scriptlets and hidden elements, before its own scripts.
                let (path, unblocked) = web.unwrap_or_default();
                let is_main = frame.as_ref().is_some_and(|f| f.is_main() == 1);
                let url = frame.map(|f| CefString::from(&f.url()).to_string()).unwrap_or_default();
                let Some(context) = context else { return };
                // The app's userscripts that match it (userscripts.rs): the user's own, even on a site
                // otherwise left as it is.
                if let Some(file) = browser_id.and_then(|id| USERSCRIPTS.with(|u| u.borrow().get(&id).cloned())) {
                    crate::userscripts::run(context, &file, &url, is_main);
                }
                // A site left as it is (web.rs): nothing put in its pages, nor in their frames (the
                // page's site: a frame's top one, as location.ancestorOrigins says).
                if let Some(file) = unblocked {
                    let top = if is_main {
                        url.clone()
                    } else {
                        let (mut retval, mut exception) = (None, None);
                        let code = "(() => { const a = location.ancestorOrigins; return a && a.length ? a[a.length - 1] : location.href; })()";
                        context.eval(Some(&code.into()), Some(&"salir://top.js".into()), 1, Some(&mut retval), Some(&mut exception));
                        retval.map(|v| CefString::from(&v.string_value()).to_string()).unwrap_or_default()
                    };
                    if crate::web::unblocked_in_page(&file, &top) {
                        return;
                    }
                }
                // (SALIR_INJECT_TEST=none|nomedia|noprivacy|novolume: tests, what's put in pages left out.)
                let test = std::env::var("SALIR_INJECT_TEST").unwrap_or_default();
                if test == "none" {
                    return;
                }
                // First: native-looking replacements, popunders refused (page.js).
                if test != "nopage"
                    && let Some(global) = context.global()
                    && let Some(mut f) = v8_value_create_function(Some(&"__salirPopupBlocked".into()), Some(&mut PopupBlockedFn::new()))
                {
                    global.set_value_bykey(Some(&"__salirPopupBlocked".into()), Some(&mut f), V8Propertyattribute::default());
                    if let Some(mut login) = v8_value_create_function(Some(&"__salirLogin".into()), Some(&mut LoginFn::new())) {
                        global.set_value_bykey(Some(&"__salirLogin".into()), Some(&mut login), V8Propertyattribute::default());
                    }
                    if let Some(mut copied) = v8_value_create_function(Some(&"__salirCopied".into()), Some(&mut CopiedFn::new())) {
                        global.set_value_bykey(Some(&"__salirCopied".into()), Some(&mut copied), V8Propertyattribute::default());
                    }
                    let (mut retval, mut exception) = (None, None);
                    context.eval(Some(&crate::web::PAGE_JS.into()), Some(&"salir://page.js".into()), 1, Some(&mut retval), Some(&mut exception));
                }
                // Web notifications, the app's (notify.rs). (Not a direct window's page: no view's app
                // hears it there, and what it asked was never answered, requestPermission() never
                // settled: Chromium's own answer, then. Nor its videos found, for no one.)
                if test != "nonotify" && !direct {
                    crate::notify::install(context);
                }
                // The videos it plays, found: the app offers to save them (media.rs).
                if test != "nomedia" && !direct {
                    crate::media::install(context);
                }
                // Its tab's volume: its media's, its Web Audio's (volume.js).
                if test != "novolume" {
                    let volume = browser_id.and_then(|id| VOLUMES.with(|v| v.borrow().get(&id).copied())).unwrap_or(1.0);
                    let (mut retval, mut exception) = (None, None);
                    let code = format!("{}({volume})", crate::web::VOLUME_JS);
                    context.eval(Some(&code.as_str().into()), Some(&"salir://volume.js".into()), 1, Some(&mut retval), Some(&mut exception));
                }
                // Do Not Track and Global Privacy Control, as the headers say (web.rs).
                let (mut retval, mut exception) = (None, None);
                if test != "noprivacy" {
                    context.eval(Some(&crate::web::PRIVACY_JS.into()), Some(&"salir://privacy.js".into()), 1, Some(&mut retval), Some(&mut exception));
                }
                if let Some(path) = path
                    && let Some(code) = crate::cosmetic::script_for(&path, &url)
                {
                    let (mut retval, mut exception) = (None, None);
                    context.eval(Some(&code.as_str().into()), Some(&"salir://cosmetic.js".into()), 1, Some(&mut retval), Some(&mut exception));
                }
                return;
            }
            let Some(context) = context else { return };
            let Some(global) = context.global() else { return };
            let Some(mut send) = v8_value_create_function(Some(&"__salirSend".into()), Some(&mut SendFn::new())) else { return };
            global.set_value_bykey(Some(&"__salirSend".into()), Some(&mut send), V8Propertyattribute::default());
            let (mut retval, mut exception) = (None, None);
            context.eval(Some(&BRIDGE.into()), Some(&"salir://bridge.js".into()), 1, Some(&mut retval), Some(&mut exception));
        }
    }
}

wrap_v8_handler! {
    // A popup a web page's page.js refused: to the browser process (its view's {"popupBlocked"}).
    struct PopupBlockedFn;

    impl V8Handler {
        fn execute(&self, _name: Option<&CefString>, _object: Option<&mut V8Value>, arguments: Option<&[Option<V8Value>]>, _retval: Option<&mut Option<V8Value>>, _exception: Option<&mut CefString>) -> ::std::os::raw::c_int {
            let url = arguments.and_then(|a| a.first()).and_then(|a| a.as_ref()).map(|v| CefString::from(&v.string_value()).to_string()).unwrap_or_default();
            let Some(frame) = v8_context_get_current_context().and_then(|c| c.frame()) else { return 1 };
            if let Some(mut message) = process_message_create(Some(&crate::web::POPUP_BLOCKED.into())) {
                if let Some(args) = message.argument_list() {
                    args.set_string(0, Some(&url.as_str().into()));
                }
                frame.send_process_message(ProcessId::BROWSER, Some(&mut message));
            }
            1
        }
    }
}

wrap_v8_handler! {
    // page.js's: the page's own copy's text, to the browser process ({copied}, as the app's copy's).
    struct CopiedFn;

    impl V8Handler {
        fn execute(&self, _name: Option<&CefString>, _object: Option<&mut V8Value>, arguments: Option<&[Option<V8Value>]>, _retval: Option<&mut Option<V8Value>>, _exception: Option<&mut CefString>) -> ::std::os::raw::c_int {
            let text = arguments.and_then(|a| a.first()).and_then(|a| a.as_ref()).map(|v| CefString::from(&v.string_value()).to_string()).unwrap_or_default();
            let Some(frame) = v8_context_get_current_context().and_then(|c| c.frame()) else { return 1 };
            if let Some(mut message) = process_message_create(Some(&crate::web::COPIED.into())) {
                if let Some(args) = message.argument_list() {
                    args.set_string(0, Some(&text.as_str().into()));
                }
                frame.send_process_message(ProcessId::BROWSER, Some(&mut message));
            }
            1
        }
    }
}

wrap_v8_handler! {
    // page.js's: a login (JSON), to the browser process (its frame's).
    struct LoginFn;

    impl V8Handler {
        fn execute(&self, _name: Option<&CefString>, _object: Option<&mut V8Value>, arguments: Option<&[Option<V8Value>]>, _retval: Option<&mut Option<V8Value>>, _exception: Option<&mut CefString>) -> ::std::os::raw::c_int {
            let text = arguments.and_then(|a| a.first()).and_then(|a| a.as_ref()).map(|v| CefString::from(&v.string_value()).to_string()).unwrap_or_default();
            let Some(frame) = v8_context_get_current_context().and_then(|c| c.frame()) else { return 1 };
            if let Some(mut message) = process_message_create(Some(&crate::web::LOGIN.into())) {
                if let Some(args) = message.argument_list() {
                    args.set_string(0, Some(&text.as_str().into()));
                }
                frame.send_process_message(ProcessId::BROWSER, Some(&mut message));
            }
            1
        }
    }
}

wrap_v8_handler! {
    struct SendFn;

    impl V8Handler {
        fn execute(&self, _name: Option<&CefString>, _object: Option<&mut V8Value>, arguments: Option<&[Option<V8Value>]>, _retval: Option<&mut Option<V8Value>>, _exception: Option<&mut CefString>) -> ::std::os::raw::c_int {
            let Some(text) = arguments.and_then(|a| a.first()).and_then(|a| a.as_ref()).map(|v| CefString::from(&v.string_value()).to_string()) else { return 0 };
            let Some(frame) = v8_context_get_current_context().and_then(|c| c.frame()) else { return 0 };
            let Some(mut message) = process_message_create(Some(&MESSAGE.into())) else { return 0 };
            if let Some(args) = message.argument_list() {
                args.set_string(0, Some(&text.as_str().into()));
            }
            frame.send_process_message(ProcessId::BROWSER, Some(&mut message));
            1
        }
    }
}

/// CEF's buffers kept imported, a page's and its popup's: it draws into a few in turn (one shown,
/// one being drawn, one waiting), and makes new ones now and then; those left behind let go.
const IMPORTED_KEPT: usize = 8;

// Pages' frames paced by salir (Page::pace): active for this long after a frame or input; idle,
// asked for every PACE_IDLE; a frame asked for and not come, asked for again after PACE_UNANSWERED.
const PACE_ACTIVE: std::time::Duration = std::time::Duration::from_secs(1);
const PACE_IDLE: std::time::Duration = std::time::Duration::from_millis(100);
const PACE_UNANSWERED: std::time::Duration = std::time::Duration::from_millis(100);
// A frame for what input changed: asked for this long after it (the page has it by then).
const PACE_INPUT: std::time::Duration = std::time::Duration::from_millis(3);

/// Off-screen pages' frames asked for by salir (external begin frames: Page::pace), not started
/// by Chromium's timer; SALIR_BEGIN_FRAMES=chromium: Chromium's (at the screen's rate, as before).
/// Chromium's GPU process watched: when it's gone and another has taken its place (a crash: a
/// driver's, one of Chromium's checks), the pages whose frames salir paces (off screen: paced())
/// have stopped for good. CEF's view waits for the answer to the frame it had asked for as the
/// process went (begin_frame_pending_, cleared only by that answer, dropped with the process)
/// and asks for no other: measured, a stream's picture stopped there for good, its sound went on.
/// A direct window's (Chromium's own frames) draws again. Said (stderr), and told the app
/// ({"gpu_restarted": n}, the how-many'th) where it's `control`. (The GPU process: the only
/// child of the zygote that isn't sandboxed, --no-zygote-sandbox; looked at every 2 s.)
#[cfg(target_os = "linux")]
pub fn watch_gpu_process(control: bool) {
    if !paced() {
        return;
    }
    let watch = move || {
        let (mut zygote, mut gpu, mut restarts) = (None::<u32>, None::<u32>, 0u32);
        loop {
            std::thread::sleep(std::time::Duration::from_secs(2));
            zygote = zygote.or_else(gpu_zygote);
            let Some(z) = zygote else { continue };
            let Ok(children) = std::fs::read_to_string(format!("/proc/{z}/task/{z}/children")) else {
                zygote = None;
                continue;
            };
            let kids: Vec<u32> = children.split_whitespace().filter_map(|p| p.parse().ok()).collect();
            match gpu {
                Some(old) if !kids.is_empty() && !kids.contains(&old) => {
                    restarts += 1;
                    eprintln!("salir: Chromium's GPU process ended and was started again: pages drawn off screen get no more frames (CEF waits for the answer to one asked for as it went)");
                    if control {
                        crate::control::emit(serde_json::json!({ "gpu_restarted": restarts }));
                    }
                    gpu = kids.first().copied();
                }
                None => gpu = kids.first().copied(),
                _ => {}
            }
        }
    };
    let _ = std::thread::Builder::new().name("salir-gpu-watch".into()).spawn(watch);
}

// This process's child that's the zygote with no sandbox (the GPU process's parent).
#[cfg(target_os = "linux")]
fn gpu_zygote() -> Option<u32> {
    for task in std::fs::read_dir("/proc/self/task").ok()?.flatten() {
        let Ok(children) = std::fs::read_to_string(task.path().join("children")) else { continue };
        for pid in children.split_whitespace().filter_map(|p| p.parse::<u32>().ok()) {
            let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            let args: Vec<&[u8]> = cmdline.split(|b| *b == 0).collect();
            if args.contains(&&b"--type=zygote"[..]) && args.contains(&&b"--no-zygote-sandbox"[..]) {
                return Some(pid);
            }
        }
    }
    None
}

pub fn paced() -> bool {
    static PACED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *PACED.get_or_init(|| std::env::var("SALIR_BEGIN_FRAMES").as_deref() != Ok("chromium"))
}

/// What a window and its page share (all on the main thread: CEF's callbacks come
/// from work(), called there).
#[derive(Default)]
pub struct PageState {
    /// The page's size, in CSS pixels, and pixels to one of those.
    pub size: (i32, i32),
    pub scale: f32,
    /// Not shown (a web view whose element isn't: a background tab's): told to Chromium as it's
    /// made, and as it changes (the page's visibilityState "hidden", as a browser's tabs behind).
    pub hidden: bool,
    /// What the page sent (window.salir), not yet seen to.
    pub messages: Vec<Value>,
    pub title: Option<String>,
    /// The page asked for fullscreen (true) or out of it (false): a video's, the Fullscreen API.
    pub fullscreen: Option<bool>,
    pub cursor: Option<CursorIcon>,
    /// window.open()'s and target=_blank's addresses (not opened: the app's to).
    pub popups: Vec<(String, &'static str)>, // (its address, how: "tab", "background", "window")
    /// Its last frame, our copy; and its popup's (a <select>'s list), where it is (CSS pixels).
    pub page: Option<(wgpu::Texture, Layer)>,
    pub popup: Option<(wgpu::Texture, Layer)>,
    pub popup_rect: Option<[i32; 4]>,
    /// Drawn again since last shown.
    pub painted: bool,
    pub closed: bool,
    /// Why a frame couldn't be shared (once: `error_told`, not once a frame, a line each on stdout).
    pub error: Option<String>,
    pub error_told: bool,
    /// CEF's buffers, as imported (it draws into a few, in turn): by the dmabuf's identity.
    pub(crate) imported: HashMap<u64, Layer>,
    /// Their keys, the one drawn from last at the end: the ones CEF no longer draws into let go
    /// (IMPORTED_KEPT): kept, each held its GPU memory after CEF had let it go (a page painting a
    /// stream and its chat for half an hour: gigabytes).
    pub(crate) imported_order: Vec<u64>,
    /// The buffers the page and its popup last came in (their keys in `imported`), and when to
    /// copy them again (settle): CEF hands a frame over with nothing to wait on, and copied
    /// there and then it can be the pool buffer as it last was, a frame from before (shown
    /// till the next: a <select>'s highlight a step behind, a panel shut a moment after it
    /// opened). Copied again a little later, it's the frame as drawn.
    pub(crate) last: [Option<u64>; 2],
    pub settle_at: Option<std::time::Instant>,
    /// A direct page's window (CEF's own), once made.
    pub(crate) window: Option<Window>,
    /// salir.files(): the paths asked for, by token, till the page's file dialog for them comes;
    /// a dialog that came first, waiting for them (the two come by different ways).
    pub(crate) files: HashMap<String, Vec<String>>,
    pub(crate) file_dialogs: HashMap<String, FileDialogCallback>,
    /// A web view's (web.rs): what it has beside; None: an app's page.
    pub web: Option<crate::web::WebState>,
    /// Its browser, once made, where it's made by CEF (a page a web view opened).
    pub(crate) browser: Option<Browser>,
    /// Frames a second, off screen: its window's screen's refresh rate (60 if unknown).
    pub frame_rate: i32,
    /// Its frames asked for by salir (external begin frames: pace()): when it was last asked, when
    /// a frame (any: its popup's too) last came, and when it was last given input.
    pub(crate) begun_at: Option<std::time::Instant>,
    pub(crate) frame_at: Option<std::time::Instant>,
    pub(crate) input_at: Option<std::time::Instant>,
    /// How long its frames have been taking, from asked for to given (pace: a running average).
    pub(crate) frame_cost: std::time::Duration,
    /// The first input since a frame was last asked for (pace: the frame for it is due by it, not
    /// by the latest: a pointer that keeps moving would put it off for as long as it moved).
    pub(crate) input_since: Option<std::time::Instant>,
    /// When it was last acted on (a button, a key, text: not the pointer moving over it): what a
    /// page may do only of the user's doing (the clipboard) goes by it.
    pub(crate) acted_at: Option<std::time::Instant>,
    /// Its web profile's name (a view's, a page one opened, a direct window's web page): counted
    /// while it lives (web.rs: profile_taken), a private one let go after its last.
    pub(crate) profile: Option<String>,
    /// A direct window's: in fullscreen as its page asked (the window's left when it asks out).
    pub(crate) direct_fullscreen: bool,
}

impl PageState {
    /// Resized: CEF's buffers are new ones now.
    pub fn resized(&mut self) {
        self.imported.clear();
        self.imported_order.clear();
        self.last = [None, None];
    }

    /// The page's and its popup's last frames copied again (see `last`), now drawn through.
    pub fn settle(&mut self, gpu: &Gpu) {
        self.settle_at = None;
        for (i, key) in self.last.into_iter().enumerate() {
            let (Some(key), Some((texture, _))) = (key, if i == 0 { &self.page } else { &self.popup }) else { continue };
            if let Some(layer) = self.imported.get(&key) {
                gpu.copy(layer, texture); // (its window drawn again by who called: app.rs; not said painted too, drawn twice)
            }
        }
    }

    // Our copy of a frame (the page's, or its popup's), `width`×`height`.
    fn target(&mut self, gpu: &Gpu, popup: bool, width: u32, height: u32) -> &wgpu::Texture {
        let slot = if popup { &mut self.popup } else { &mut self.page };
        if slot.as_ref().is_none_or(|(t, _)| (t.width(), t.height()) != (width, height)) {
            let texture = gpu.target(width, height, PAGE_FORMAT);
            let layer = gpu.layer(&texture.create_view(&Default::default()));
            *slot = Some((texture, layer));
        }
        &slot.as_ref().unwrap().0
    }
}

#[derive(Clone)]
pub struct Shared {
    pub state: Rc<RefCell<PageState>>,
    pub gpu: Rc<Gpu>,
}

wrap_render_handler! {
    struct Renderer {
        shared: Shared,
    }

    impl RenderHandler {
        fn view_rect(&self, _browser: Option<&mut Browser>, rect: Option<&mut Rect>) {
            if let Some(rect) = rect {
                let (w, h) = self.shared.state.borrow().size;
                rect.width = w.max(1);
                rect.height = h.max(1);
            }
        }

        fn screen_info(&self, _browser: Option<&mut Browser>, screen_info: Option<&mut ScreenInfo>) -> ::std::os::raw::c_int {
            let Some(screen_info) = screen_info else { return 0 };
            screen_info.device_scale_factor = self.shared.state.borrow().scale;
            1
        }

        fn on_popup_show(&self, _browser: Option<&mut Browser>, show: ::std::os::raw::c_int) {
            trace!("popup {}", if show != 0 { "shown" } else { "hidden" });
            if show == 0 {
                let mut state = self.shared.state.borrow_mut();
                state.popup_rect = None;
                state.popup = None;
                state.last[1] = None;
                state.painted = true;
            }
        }

        fn on_popup_size(&self, _browser: Option<&mut Browser>, rect: Option<&Rect>) {
            if let Some(r) = rect {
                trace!("popup at {} {}, {}×{}", r.x, r.y, r.width, r.height);
                self.shared.state.borrow_mut().popup_rect = Some([r.x, r.y, r.width, r.height]);
            }
        }

        #[cfg(target_os = "linux")]
        fn on_accelerated_paint(&self, _browser: Option<&mut Browser>, type_: PaintElementType, _dirty_rects: Option<&[Rect]>, info: Option<&AcceleratedPaintInfo>) {
            use crate::dmabuf::{self, Dmabuf};
            let Some(info) = info else { return };
            let plane = &info.planes[0];
            let Some(key) = dmabuf::identity(plane.fd) else { return };
            let (width, height) = (info.extra.coded_size.width as u32, info.extra.coded_size.height as u32);
            let gpu = &self.shared.gpu;
            let mut state = self.shared.state.borrow_mut();
            if let std::collections::hash_map::Entry::Vacant(slot) = state.imported.entry(key) {
                let format = if info.format == ColorType::RGBA_8888 { wgpu::TextureFormat::Rgba8Unorm } else { wgpu::TextureFormat::Bgra8Unorm };
                match dmabuf::import(&gpu.device, &Dmabuf { fd: plane.fd, width, height, stride: plane.stride, offset: plane.offset as u32, modifier: info.modifier, format }) {
                    Ok(texture) => {
                        slot.insert(gpu.layer(&texture.create_view(&Default::default())));
                        trace!("a buffer of CEF's imported, {width}×{height} ({} kept)", state.imported.len());
                    }
                    Err(e) => {
                        if !std::mem::replace(&mut state.error_told, true) {
                            state.error = Some(e);
                        }
                        return;
                    }
                }
            }
            // (The ones not drawn into for longest let go, but the frames shown now: its few in turn kept.)
            state.imported_order.retain(|k| *k != key);
            state.imported_order.push(key);
            while state.imported_order.len() > IMPORTED_KEPT {
                let Some(i) = state.imported_order.iter().position(|k| !state.last.contains(&Some(*k))) else { break };
                let old = state.imported_order.remove(i);
                state.imported.remove(&old);
            }
            let popup = type_ == PaintElementType::POPUP;
            let target = state.target(gpu, popup, width, height).clone();
            gpu.copy(&state.imported[&key], &target);
            state.painted = true;
            if type_ != PaintElementType::POPUP {
            }
            state.last[(type_ == PaintElementType::POPUP) as usize] = Some(key);
            state.frame_at = Some(std::time::Instant::now());
            state.settle_at = Some(std::time::Instant::now() + SETTLE);
            trace!("{} painted, shared: {width}×{height}", if type_ == PaintElementType::POPUP { "popup" } else { "page" });
        }

        fn on_paint(&self, _browser: Option<&mut Browser>, type_: PaintElementType, _dirty_rects: Option<&[Rect]>, buffer: *const u8, width: ::std::os::raw::c_int, height: ::std::os::raw::c_int) {
            if buffer.is_null() || width <= 0 || height <= 0 {
                return;
            }
            let (w, h) = (width as u32, height as u32);
            let bgra = unsafe { std::slice::from_raw_parts(buffer, (w * h * 4) as usize) };
            let gpu = &self.shared.gpu;
            let mut state = self.shared.state.borrow_mut();
            let target = state.target(gpu, type_ == PaintElementType::POPUP, w, h);
            gpu.queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: target, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                bgra,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4 * w), rows_per_image: Some(h) },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
            // Sent now, and what's done let go: write_texture's copy (a whole frame) waits otherwise
            // for the next frame shown of any window's, and when none is (a window whose surface gives
            // none, phil's only one on its workspace) they were kept, each, 700 MB a second.
            gpu.queue.submit([]);
            let _ = gpu.device.poll(wgpu::PollType::Poll);
            state.painted = true;
            if type_ != PaintElementType::POPUP {
            }
            state.frame_at = Some(std::time::Instant::now());
            trace!("page painted, through memory: {w}×{h}");
        }
    }
}

wrap_display_handler! {
    struct Display {
        shared: Shared,
    }

    impl DisplayHandler {
        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            let title = title.map(|t| t.to_string());
            let mut s = self.shared.state.borrow_mut();
            match &mut s.web {
                Some(web) => web.events.push(serde_json::json!({ "title": title.unwrap_or_default() })),
                None => s.title = title,
            }
        }

        fn on_fullscreen_mode_change(&self, _browser: Option<&mut Browser>, fullscreen: ::std::os::raw::c_int) {
            let mut s = self.shared.state.borrow_mut();
            match &mut s.web {
                Some(web) => web.events.push(serde_json::json!({ "fullscreen": fullscreen != 0 })), // (the app's to show it so)
                None => s.fullscreen = Some(fullscreen != 0),
            }
            // A direct page's window: CEF's own, and salir's to put in fullscreen all the same (its
            // style, Alloy: "the client is responsible for triggering the fullscreen transition"). It
            // wasn't: a game's or a video's fullscreen filled the window, which stayed as it was.
            if let Some(window) = s.window.clone() {
                s.direct_fullscreen = fullscreen != 0;
                drop(s);
                window.set_fullscreen(fullscreen);
            }
        }

        fn on_address_change(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, url: Option<&CefString>) {
            if frame.is_some_and(|f| f.is_main() == 1)
                && let Some(web) = &mut self.shared.state.borrow_mut().web
            {
                web.events.push(serde_json::json!({ "address": url.map(|u| u.to_string()).unwrap_or_default() }));
            }
        }

        fn on_favicon_urlchange(&self, _browser: Option<&mut Browser>, icon_urls: Option<&mut CefStringList>) {
            let icons: Vec<String> = icon_urls.map(|l| CefStringList::from(<*mut cef::sys::_cef_string_list_t>::from(l)).into_iter().collect()).unwrap_or_default();
            if let Some(web) = &mut self.shared.state.borrow_mut().web {
                web.events.push(serde_json::json!({ "icons": icons }));
            }
        }

        fn on_status_message(&self, _browser: Option<&mut Browser>, value: Option<&CefString>) {
            if let Some(web) = &mut self.shared.state.borrow_mut().web {
                web.events.push(serde_json::json!({ "status": value.map(|v| v.to_string()).unwrap_or_default() }));
            }
        }

        fn on_loading_progress_change(&self, _browser: Option<&mut Browser>, progress: f64) {
            if let Some(web) = &mut self.shared.state.borrow_mut().web {
                web.events.push(serde_json::json!({ "progress": progress }));
            }
        }

        fn on_cursor_change(&self, _browser: Option<&mut Browser>, _cursor: ::std::os::raw::c_ulong, type_: CursorType, _custom_cursor_info: Option<&CursorInfo>) -> ::std::os::raw::c_int {
            let mut state = self.shared.state.borrow_mut();
            if state.window.is_some() {
                return 0; // (a direct page's window: Chromium's, which sets its cursor itself)
            }
            state.cursor = Some(cursor_icon(type_));
            1
        }

        fn on_console_message(&self, _browser: Option<&mut Browser>, level: LogSeverity, message: Option<&CefString>, source: Option<&CefString>, line: ::std::os::raw::c_int) -> ::std::os::raw::c_int {
            // SALIR_CONSOLE=1: pages' console, on stderr; "errors" (salir run from the command line,
            // main.rs): their warnings and errors alone.
            // (Read once: not for every line a page says.)
            static CONSOLE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
            let shown = match CONSOLE.get_or_init(|| std::env::var("SALIR_CONSOLE").ok()).as_deref() {
                None => false,
                Some("errors") => level == LogSeverity::WARNING || level == LogSeverity::ERROR || level == LogSeverity::FATAL,
                Some(_) => true,
            };
            if shown {
                eprintln!("console: {} ({}:{line})", message.map(|m| m.to_string()).unwrap_or_default(), source.map(|s| s.to_string()).unwrap_or_default());
            }
            1
        }
    }
}

wrap_life_span_handler! {
    struct LifeSpan {
        shared: Shared,
    }

    impl LifeSpanHandler {
        fn on_before_popup(
            &self,
            browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _popup_id: ::std::os::raw::c_int,
            target_url: Option<&CefString>,
            _target_frame_name: Option<&CefString>,
            target_disposition: WindowOpenDisposition,
            _user_gesture: ::std::os::raw::c_int,
            _popup_features: Option<&PopupFeatures>,
            window_info: Option<&mut WindowInfo>,
            client: Option<&mut Option<Client>>,
            settings: Option<&mut BrowserSettings>,
            extra_info: Option<&mut Option<DictionaryValue>>,
            _no_javascript_access: Option<&mut ::std::os::raw::c_int>,
        ) -> ::std::os::raw::c_int {
            let url = target_url.map(|u| u.to_string()).unwrap_or_default();
            if self.shared.state.borrow().web.is_none() {
                let how = match target_disposition {
                    WindowOpenDisposition::NEW_BACKGROUND_TAB => "background",
                    WindowOpenDisposition::NEW_WINDOW | WindowOpenDisposition::NEW_POPUP => "window",
                    _ => "tab",
                };
                trace!("an app's page's popup ({how}): {url}");
                self.shared.state.borrow_mut().popups.push((url, how));
                return 1; // (not opened: the app's to)
            }
            // A web view's: opened, off screen, its opener its own (window.opener: a sign-in's
            // popup answers it), for a view to adopt (web.rs).
            // A magnet: link opened as a popup: the app's, if it takes downloads.
            if url.starts_with("magnet:")
                && let Some(web) = &mut self.shared.state.borrow_mut().web
                && web.hand_off
            {
                web.events.push(serde_json::json!({ "handOff": { "url": url, "name": "", "mime": "", "size": -1 } }));
                return 1;
            }
            // (Not opened where the lists' popup rules say: an ad's. But in a site left as it is, the
            // tab's: by its address, as its requests are, not the frame's that opened it alone, a
            // sign-in's or a payment's frame there refused its window.)
            let opener = frame.map(|f| CefString::from(&f.url()).to_string()).unwrap_or_default();
            let top = browser.and_then(|b| b.main_frame()).map(|m| CefString::from(&m.url()).to_string()).unwrap_or_default();
            if let Some(why) = crate::web::popup_refused(&url, &opener).filter(|_| !crate::web::unblocked(&top)) {
                trace!("popup refused ({why}): {url}");
                if let Some(web) = &mut self.shared.state.borrow_mut().web {
                    web.events.push(serde_json::json!({ "popupBlocked": { "url": url, "why": why } }));
                }
                return 1;
            }
            let (Some(window_info), Some(client), Some(settings), Some(extra_info)) = (window_info, client, settings, extra_info) else { return 1 };
            let shared = crate::web::popup(&self.shared, &url, &opener, target_disposition);
            window_info.windowless_rendering_enabled = 1;
            window_info.shared_texture_enabled = shared_textures() as _;
            window_info.external_begin_frame_enabled = paced() as _;
            settings.windowless_frame_rate = frame_rate(&self.shared);
            settings.background_color = WEB_BACKGROUND;
            *client = Some(web_client(&shared));
            *extra_info = crate::web::extra_info(shared.state.borrow().profile.as_deref(), false);
            0
        }

        fn on_after_created(&self, browser: Option<&mut Browser>) {
            if let Some(browser) = browser {
                // (Another's: a page's own browser, once made, is the only one it's about.)
                if self.shared.state.borrow().browser.as_ref().is_some_and(|b| b.identifier() != browser.identifier()) {
                    return;
                }
                self.shared.state.borrow_mut().browser = Some(browser.clone());
                // Closed before it was made (a tab closed at once, the app's page loaded again: there
                // was no browser to close yet): closed now, not left loading and playing unseen, no one's.
                if self.shared.state.borrow().closed {
                    if let Some(h) = browser.host() {
                        h.close_browser(1);
                    }
                    return;
                }
                if let Some(ctx) = browser.host().and_then(|h| h.request_context()) {
                    crate::web::color_scheme(&ctx); // (light or dark, the desktop's)
                }
                if self.shared.state.borrow().web.is_some() {
                    crate::web::created(&self.shared, browser);
                } else if self.shared.state.borrow().profile.is_some() {
                    crate::web::direct_created(browser); // (a direct window's web page: its profile's privacy settings, as a view's)
                }
                // (Its size may have been set before it was made: a web view's, as its element came.)
                if let Some(h) = browser.host() {
                    h.was_resized();
                }
            }
        }

        fn on_before_close(&self, browser: Option<&mut Browser>) {
            if let Some(b) = &browser {
                crate::web::browser_gone(b.identifier());
            }
            let mut s = self.shared.state.borrow_mut();
            if let (Some(b), Some(ours)) = (&browser, &s.browser)
                && b.identifier() != ours.identifier()
            {
                return; // (another's closed, not its page)
            }
            s.closed = true;
            s.browser = None;
            // (Its DevTools observer let go: it holds this state, which held it: a tab that had ever
            // had a call with an id, a password filled, its session kept, was never freed, its frame's
            // texture with it.)
            let observer = s.web.as_mut().and_then(|web| {
                web.events.push(serde_json::json!({ "closed": true }));
                web.cdp_observer.take()
            });
            let profile = s.profile.take();
            drop(s);
            drop(observer);
            if let Some(profile) = profile {
                crate::web::profile_left(&profile);
            }
        }
    }
}

wrap_request_handler! {
    struct Requests {
        web: bool,
        shared: Option<Shared>, // (a web view's)
        app: Option<Shared>,    // (an app's page's)
    }

    impl RequestHandler {
        // A site's login asked for (HTTP auth: Basic, Digest; or a proxy's), on CEF's IO thread: a
        // web view's to the app (web.rs: ask_auth; it asks in the tab, as Brave does). (Chrome's own
        // window for it off: disable-chrome-login-prompt, below.)
        fn auth_credentials(&self, browser: Option<&mut Browser>, origin_url: Option<&CefString>, is_proxy: ::std::os::raw::c_int, host: Option<&CefString>, port: ::std::os::raw::c_int, realm: Option<&CefString>, scheme: Option<&CefString>, callback: Option<&mut AuthCallback>) -> ::std::os::raw::c_int {
            let (true, Some(browser), Some(callback)) = (self.web, browser, callback) else { return 0 };
            let text = |t: Option<&CefString>| t.map(|t| t.to_string()).unwrap_or_default();
            trace!("a login asked for: {} ({})", text(host), text(realm));
            crate::web::ask_auth(browser.identifier(), serde_json::json!({ "origin": text(origin_url), "host": text(host), "port": port, "realm": text(realm), "scheme": text(scheme), "proxy": is_proxy != 0 }), callback.clone());
            1
        }

        // A page's process ended otherwise than by its page closing (crashed, killed, out of
        // memory): a web view's app told, {"crashed": {code, reason}} (it says so in the tab, and
        // loads it again as it's asked to); it was told nothing, the tab left as it last looked.
        fn on_render_process_terminated(&self, _browser: Option<&mut Browser>, _status: TerminationStatus, error_code: ::std::os::raw::c_int, error_string: Option<&CefString>) {
            let Some(shared) = &self.shared else { return };
            let reason = error_string.map(|e| e.to_string()).unwrap_or_default();
            trace!("a web view's page's process ended ({error_code}): {reason}");
            if let Some(web) = &mut shared.state.borrow_mut().web {
                web.process = None; // (its next one's told, the same pid or not)
                web.events.push(serde_json::json!({ "crashed": { "code": error_code, "reason": reason } }));
            }
        }

        // A link a web view's page opens elsewhere (middle-clicked, Ctrl+clicked: a tab, behind or
        // in front; Shift: a window): the app's to open ({"openUrl": {url, disposition}}), not this
        // page sent there (CEF's own way, as nothing else would take it).
        fn on_open_urlfrom_tab(&self, _browser: Option<&mut Browser>, _frame: Option<&mut Frame>, target_url: Option<&CefString>, target_disposition: WindowOpenDisposition, _user_gesture: ::std::os::raw::c_int) -> ::std::os::raw::c_int {
            let how = match target_disposition {
                WindowOpenDisposition::NEW_BACKGROUND_TAB => "background",
                WindowOpenDisposition::NEW_FOREGROUND_TAB => "tab",
                WindowOpenDisposition::NEW_WINDOW | WindowOpenDisposition::NEW_POPUP => "window",
                _ => return 0, // (this page, as it is)
            };
            let url = target_url.map(|u| u.to_string()).unwrap_or_default();
            trace!("a link opened elsewhere ({how}): {url}");
            // An app's page's (or a frame's in it: a video's player's title middle-clicked): the
            // app's, as its popups are (not a window of CEF's own).
            if let Some(app) = &self.app {
                app.state.borrow_mut().popups.push((url, how));
                return 1;
            }
            let Some(shared) = &self.shared else { return 0 };
            if let Some(web) = &mut shared.state.borrow_mut().web {
                web.events.push(serde_json::json!({ "openUrl": { "url": url, "disposition": how } }));
            }
            1
        }

        // A popup's page going to where the lists' popup rules say no popup goes (opened blank,
        // then sent to an ad's address): closed.
        fn on_before_browse(&self, browser: Option<&mut Browser>, frame: Option<&mut Frame>, request: Option<&mut Request>, _user_gesture: ::std::os::raw::c_int, _is_redirect: ::std::os::raw::c_int) -> ::std::os::raw::c_int {
            let (Some(shared), Some(frame), Some(request)) = (&self.shared, frame, request) else { return 0 };
            // A magnet: link (a torrent): the app's, if it takes downloads ("handOff").
            let target = CefString::from(&request.url()).to_string();
            if target.starts_with("magnet:")
                && let Some(web) = &mut shared.state.borrow_mut().web
                && web.hand_off
            {
                web.events.push(serde_json::json!({ "handOff": { "url": target, "name": "", "mime": "", "size": -1 } }));
                return 1;
            }
            if frame.is_main() != 1 {
                return 0;
            }
            let opener = shared.state.borrow().web.as_ref().and_then(|w| w.opened_by.clone());
            let url = CefString::from(&request.url()).to_string();
            let Some(why) = opener.and_then(|o| crate::web::popup_refused(&url, &o)) else { return 0 };
            trace!("popup refused as it went on ({why}): {url}");
            if let Some(web) = &mut shared.state.borrow_mut().web {
                web.events.push(serde_json::json!({ "popupBlocked": { "url": url, "why": why } }));
            }
            if let Some(h) = browser.and_then(|b| b.host()) {
                h.close_browser(1);
            }
            1
        }

        fn resource_request_handler(&self, _browser: Option<&mut Browser>, _frame: Option<&mut Frame>, _request: Option<&mut Request>, _is_navigation: ::std::os::raw::c_int, _is_download: ::std::os::raw::c_int, _request_initiator: Option<&CefString>, _disable_default_handling: Option<&mut ::std::os::raw::c_int>) -> Option<ResourceRequestHandler> {
            if self.web { crate::web::request_handler() } else { None }
        }

        // A certificate error let through for a trusted certificate (trust_certificate), the very one.
        fn on_certificate_error(&self, _browser: Option<&mut Browser>, _cert_error: Errorcode, _request_url: Option<&CefString>, ssl_info: Option<&mut Sslinfo>, callback: Option<&mut Callback>) -> ::std::os::raw::c_int {
            let der = ssl_info.and_then(|i| i.x509_certificate()).and_then(|c| c.derencoded()).map(|b| {
                let mut buf = vec![0u8; b.size()];
                b.data(Some(&mut buf), 0);
                buf
            });
            match (der, callback) {
                (Some(der), Some(callback)) if TRUSTED.lock().unwrap().contains(&der) => {
                    callback.cont();
                    1
                }
                _ => 0, // (refused, as ever)
            }
        }
    }
}

// salir.files(paths): the page's file dialog (bridge.js: an <input type=file>, its accept a token)
// answered with those paths, unseen: the page has them as File objects (readable by it, and
// dragged out as files), as if picked. Other dialogs: CEF's.
const FILES_TOKEN: &str = ".salir-files-";

wrap_dialog_handler! {
    struct Dialogs {
        shared: Shared,
    }

    impl DialogHandler {
        fn on_file_dialog(&self, _browser: Option<&mut Browser>, mode: FileDialogMode, _title: Option<&CefString>, _default_file_path: Option<&CefString>, accept_filters: Option<&mut CefStringList>, _accept_extensions: Option<&mut CefStringList>, _accept_descriptions: Option<&mut CefStringList>, callback: Option<&mut FileDialogCallback>) -> ::std::os::raw::c_int {
            let filters: Vec<String> = accept_filters.map(|l| CefStringList::from(<*mut cef::sys::_cef_string_list_t>::from(l)).into_iter().collect()).unwrap_or_default();
            if self.shared.state.borrow().web.is_some() {
                let Some(callback) = callback else { return 0 };
                crate::web::file_dialog(&self.shared, mode, filters, callback);
                return 1;
            }
            let Some(token) = filters.iter().find_map(|f| f.strip_prefix(FILES_TOKEN)) else { return 0 };
            let Some(callback) = callback else { return 0 };
            let mut s = self.shared.state.borrow_mut();
            match s.files.remove(token) {
                Some(paths) => give_files(callback, &paths),
                None => {
                    // (Those whose paths never came: not kept for ever, each a dialog left open.)
                    if s.file_dialogs.len() >= 8 {
                        for (_, old) in s.file_dialogs.drain() {
                            old.cancel();
                        }
                    }
                    s.file_dialogs.insert(token.to_string(), callback.clone());
                }
            }
            1
        }
    }
}

pub(crate) fn give_files(callback: &FileDialogCallback, paths: &[String]) {
    if paths.is_empty() {
        return callback.cancel();
    }
    let mut list = CefStringList::new();
    for p in paths {
        list.append(p);
    }
    callback.cont(Some(&mut list));
}

// "scheme://host:port" of a URL (the part a page's origin is).
fn origin(url: &str) -> &str {
    match url.find("://") {
        Some(i) => &url[..url[i + 3..].find('/').map_or(url.len(), |j| i + 3 + j)],
        None => url,
    }
}

// No context menu of CEF's (it would need a window of its own): pages make their own; a web
// view's app is told where one was asked for, and what's there (web.rs).
wrap_context_menu_handler! {
    struct NoMenu {
        shared: Shared,
    }

    impl ContextMenuHandler {
        fn on_before_context_menu(&self, _browser: Option<&mut Browser>, _frame: Option<&mut Frame>, params: Option<&mut ContextMenuParams>, model: Option<&mut MenuModel>) {
            if let Some(model) = model {
                model.clear();
            }
            if self.shared.state.borrow().web.is_some()
                && let Some(params) = params
            {
                crate::web::context_menu(&self.shared, params);
            }
        }
    }
}

// A web view's developer tools' (a window of Chrome's own): nothing of the view's handlers (its
// title, address, loads, close: the view's, not theirs).
wrap_client! {
    pub(crate) struct DevToolsClient;

    impl Client {}
}

wrap_client! {
    struct SalirClient {
        shared: Shared,
        renderer: Option<RenderHandler>,
        display: DisplayHandler,
        life_span: LifeSpanHandler,
        menu: ContextMenuHandler,
        requests: RequestHandler,
        dialogs: DialogHandler,
        files_origin: Option<String>, // salir.files() allowed (WindowOptions::files): from this origin's top frame
        web: Option<WebHandlers>,
        downloads: Option<DownloadHandler>, // (a direct window's web page's: it has no view's handlers)
    }

    impl Client {
        fn render_handler(&self) -> Option<RenderHandler> {
            self.renderer.clone() // (None: a direct page, drawing into its own window)
        }
        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(self.display.clone())
        }
        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(self.life_span.clone())
        }
        fn context_menu_handler(&self) -> Option<ContextMenuHandler> {
            Some(self.menu.clone())
        }
        fn request_handler(&self) -> Option<RequestHandler> {
            Some(self.requests.clone())
        }
        fn dialog_handler(&self) -> Option<DialogHandler> {
            Some(self.dialogs.clone())
        }
        fn load_handler(&self) -> Option<LoadHandler> {
            self.web.as_ref().map(|w| w.load.clone())
        }
        fn find_handler(&self) -> Option<FindHandler> {
            self.web.as_ref().map(|w| w.find.clone())
        }
        fn jsdialog_handler(&self) -> Option<JsdialogHandler> {
            self.web.as_ref().map(|w| w.jsdialog.clone())
        }
        fn download_handler(&self) -> Option<DownloadHandler> {
            self.web.as_ref().map(|w| w.download.clone()).or_else(|| self.downloads.clone())
        }

        fn on_process_message_received(&self, browser: Option<&mut Browser>, frame: Option<&mut Frame>, _source_process: ProcessId, message: Option<&mut ProcessMessage>) -> ::std::os::raw::c_int {
            let Some(message) = message else { return 0 };
            // A frame making a sound, or not (media.js): to the app.
            if self.web.is_some() && CefString::from(&message.name()).to_string() == crate::media::AUDIBLE {
                let on = message.argument_list().is_some_and(|a| !CefString::from(&a.string(0)).to_string().is_empty());
                let id = frame.as_ref().map(|f| CefString::from(&f.identifier()).to_string()).unwrap_or_default();
                if let Some(web) = &mut self.shared.state.borrow_mut().web {
                    web.events.push(serde_json::json!({ "audible": { "frame": id, "on": on } }));
                }
                return 1;
            }
            // A frame's videos found (media.js): to the app, with the frame and its address.
            if self.web.is_some() && CefString::from(&message.name()).to_string() == crate::media::FOUND {
                let text = message.argument_list().map(|a| CefString::from(&a.string(0)).to_string()).unwrap_or_default();
                let (id, url, main) = frame.as_ref().map(|f| (CefString::from(&f.identifier()).to_string(), CefString::from(&f.url()).to_string(), f.is_main() != 0)).unwrap_or_default();
                if let Ok(items @ serde_json::Value::Array(_)) = serde_json::from_str::<serde_json::Value>(&text)
                    && let Some(web) = &mut self.shared.state.borrow_mut().web
                {
                    web.events.push(serde_json::json!({ "media": { "frame": id, "url": url, "main": main, "items": items } }));
                }
                return 1;
            }
            // (Its page's process: told the app as it changes, a renderer of another site's.)
            if self.web.is_some() && CefString::from(&message.name()).to_string() == crate::notes::PROCESS {
                let pid = message.argument_list().map(|a| a.int(0)).unwrap_or(0);
                if let Some(web) = &mut self.shared.state.borrow_mut().web
                    && pid > 0
                    && web.process != Some(pid)
                {
                    web.process = Some(pid);
                    web.events.push(serde_json::json!({ "process": { "pid": pid } }));
                }
                return 1;
            }
            if self.web.is_some() && CefString::from(&message.name()).to_string() == crate::notify::MESSAGE {
                let frame_id = frame.as_ref().map(|f| CefString::from(&f.identifier()).to_string()).unwrap_or_default();
                let Some(args) = message.argument_list() else { return 1 };
                let (op, data) = (CefString::from(&args.string(0)).to_string(), CefString::from(&args.string(1)).to_string());
                // (Whose it is: its frame's own origin, not what the page says; a profile in memory, a private window's, shows none.)
                let url = frame.as_ref().map(|f| CefString::from(&f.url()).to_string()).unwrap_or_default();
                let private = crate::web::in_memory(browser.as_deref());
                if let Some(web) = &mut self.shared.state.borrow_mut().web
                    && let Some(event) = crate::notify::from_page(&op, &data, &frame_id, origin(&url), private, &mut web.notified)
                {
                    trace!("notification: {event}");
                    web.events.push(event);
                }
                return 1;
            }
            // A login (page.js): to the app, with its frame's origin and whether it's the page's own.
            if self.web.is_some() && CefString::from(&message.name()).to_string() == crate::web::LOGIN {
                let text = message.argument_list().map(|a| CefString::from(&a.string(0)).to_string()).unwrap_or_default();
                let (url, main) = frame.as_ref().map(|f| (CefString::from(&f.url()).to_string(), f.is_main() != 0)).unwrap_or_default();
                let origin = web_origin(&url);
                if let (Some(origin), Ok(mut login)) = (origin, serde_json::from_str::<serde_json::Value>(&text))
                    && let Some(o) = login.as_object_mut()
                {
                    o.insert("origin".into(), origin.into());
                    o.insert("main".into(), main.into());
                    if let Some(web) = &mut self.shared.state.borrow_mut().web {
                        web.events.push(serde_json::json!({ "login": login }));
                    }
                }
                return 1;
            }
            if self.web.is_some() && CefString::from(&message.name()).to_string() == crate::web::POPUP_BLOCKED {
                let url = message.argument_list().map(|a| CefString::from(&a.string(0)).to_string()).unwrap_or_default();
                trace!("popup refused (opened by a listener on the whole page): {url}");
                if let Some(web) = &mut self.shared.state.borrow_mut().web {
                    web.events.push(serde_json::json!({ "popupBlocked": { "url": url, "why": "page" } }));
                }
                return 1;
            }
            if self.web.is_some() && CefString::from(&message.name()).to_string() == crate::media::NOTE {
                let url = message.argument_list().map(|a| CefString::from(&a.string(0)).to_string()).unwrap_or_default();
                if let Some(web) = &mut self.shared.state.borrow_mut().web {
                    web.video_note = Some((url, std::time::Instant::now()));
                }
                return 1;
            }
            if self.web.is_some() && CefString::from(&message.name()).to_string() == crate::web::COPIED {
                // What a page says it copied goes to the desktop's clipboard, the app's doing: taken only of
                // a view just acted on (a key, a click: within the 5 s Chromium itself lets a page act
                // on one) or just asked for its selection, and of a text's length. Not of any frame of any
                // tab at any time (a tab behind, an ad's frame: "curl … | sh" put there, unseen).
                let text = message.argument_list().map(|a| CefString::from(&a.string(0)).to_string()).unwrap_or_default();
                let mut state = self.shared.state.borrow_mut();
                let recent = |at: Option<std::time::Instant>, secs| at.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(secs));
                let used = recent(state.acted_at, 5) || state.web.as_ref().is_some_and(|w| recent(w.copy_asked, 5));
                if let Some(web) = &mut state.web
                    && used
                    && text.len() <= 4 << 20
                {
                    web.events.push(serde_json::json!({ "copied": text }));
                }
                return 1;
            }
            if self.web.is_some() || CefString::from(&message.name()).to_string() != MESSAGE { // (a web page has no window.salir: not its)
                return 0;
            }
            // The page's own only: its top frame's, and those of frames of its origin (an app's pages in
            // it). Another site's page framed there (a camera's web page on camview's wall) has
            // window.salir too, as every frame of the page does: what it sends (to the app, to an embed:
            // an mpv's commands) isn't the app's, and isn't taken.
            let url = frame.as_ref().map(|f| CefString::from(&f.url()).to_string()).unwrap_or_default();
            let top = browser.as_ref().and_then(|b| b.main_frame()).map(|m| CefString::from(&m.url()).to_string()).unwrap_or_default();
            if !(frame.as_ref().is_some_and(|f| f.is_main() == 1) || (url.contains("://") && origin(&url) == origin(&top))) {
                return 1;
            }
            let Some(text) = message.argument_list().map(|a| CefString::from(&a.string(0)).to_string()) else { return 1 };
            let Ok(value) = serde_json::from_str::<Value>(&text) else { return 1 };
            if value.get("$").and_then(Value::as_str) == Some("files") {
                // salir.files(): its own page's (top frame, its origin), if the window allows it.
                let allowed = self.files_origin.as_deref().is_some_and(|o| frame.as_ref().is_some_and(|f| f.is_main() == 1) && origin(&url) == o);
                let token = value.get("token").and_then(Value::as_str).unwrap_or("").to_string();
                let paths: Vec<String> = if allowed { value.get("paths").and_then(Value::as_array).map(|a| a.iter().filter_map(|p| p.as_str().map(str::to_owned)).collect()).unwrap_or_default() } else { vec![] };
                let mut s = self.shared.state.borrow_mut();
                match s.file_dialogs.remove(&token) {
                    Some(callback) => give_files(&callback, &paths),
                    None => {
                        // (Those whose dialog never came, the page's click refused: not kept for ever.)
                        if s.files.len() >= 8 {
                            s.files.clear();
                        }
                        s.files.insert(token, paths);
                    }
                }
                return 1;
            }
            self.shared.state.borrow_mut().messages.push(value);
            1
        }
    }
}

// An off-screen page's frames a second: its window's screen's refresh rate (PageState.frame_rate),
// not Chromium's 60 at most: a page at 60 on a 100 Hz screen shows video, scrolling, animation
// unevenly (its frames held 1, 2, 3 refreshes). SALIR_FPS: another, for tests.
fn frame_rate(shared: &Shared) -> i32 {
    // (Read once: pace() asks this of every page, every turn.)
    static FPS: std::sync::OnceLock<Option<i32>> = std::sync::OnceLock::new();
    let rate = FPS.get_or_init(|| std::env::var("SALIR_FPS").ok().and_then(|v| v.parse().ok())).unwrap_or_else(|| shared.state.borrow().frame_rate);
    if rate > 0 { rate.min(240) } else { 60 }
}

/// What's under a web page where it draws nothing (as a browser's: white).
const WEB_BACKGROUND: u32 = 0xffffffff;

// Pages' frames shared on the GPU (else through memory: SALIR_SHARED_TEXTURES=0).
fn shared_textures() -> bool {
    cfg!(target_os = "linux") && std::env::var("SALIR_SHARED_TEXTURES").as_deref() != Ok("0")
}

/// A web view's handlers (web.rs), beside every page's.
#[derive(Clone)]
pub struct WebHandlers {
    load: LoadHandler,
    find: FindHandler,
    jsdialog: JsdialogHandler,
    download: DownloadHandler,
}

fn web_client(shared: &Shared) -> Client {
    let web = WebHandlers { load: crate::web::Loads::new(shared.clone()), find: crate::web::Finds::new(shared.clone()), jsdialog: crate::web::JsDialogs::new(shared.clone()), download: crate::web::Downloads::new(shared.clone()) };
    SalirClient::new(shared.clone(), Some(Renderer::new(shared.clone())), Display::new(shared.clone()), LifeSpan::new(shared.clone()), NoMenu::new(shared.clone()), Requests::new(true, Some(shared.clone()), None), Dialogs::new(shared.clone()), None, Some(web), None)
}

/// A direct page's window: CEF's own, Chromium drawing into it and showing it (no
/// compositing: as a browser does), none of salir's embeds.
pub struct DirectWindow {
    pub title: Option<String>,
    pub width: i32,
    pub height: i32,
    pub app_id: Option<String>,
    /// A web page's, in this web profile (WindowOptions::web): not an app's page.
    pub web: Option<String>,
}

/// A page, and what's done to it: off screen (drawn into the window salir composes), or
/// direct (in a window of its own).
pub struct Page {
    browser: Option<Browser>,
    view: Option<BrowserView>, // (a direct page's: its browser comes later)
    shared: Shared,
}

impl Page {
    /// A page at `url`; off screen, its frames handed over on the GPU where salir can take
    /// them so; or, `direct`, in a window of its own. `background`: ARGB, under the page.
    pub fn open(shared: &Shared, url: &str, direct: Option<DirectWindow>, background: u32, files: bool) -> Option<Page> {
        let settings = BrowserSettings {
            windowless_frame_rate: frame_rate(shared),
            background_color: if direct.is_some() { background } else { 0 }, // (off screen: see-through where the page is, embeds show there)
            ..Default::default()
        };
        let renderer = direct.is_none().then(|| Renderer::new(shared.clone()));
        let files_origin = files.then(|| origin(url).to_string());
        // (A direct window's web page: what it downloads kept, in ~/Downloads, as a view's with no
        // place given. With no handler CEF dropped each, nothing said.)
        let downloads = direct.as_ref().is_some_and(|d| d.web.is_some()).then(|| crate::web::Downloads::new(shared.clone()));
        let mut client = SalirClient::new(shared.clone(), renderer, Display::new(shared.clone()), LifeSpan::new(shared.clone()), NoMenu::new(shared.clone()), Requests::new(false, None, Some(shared.clone())), Dialogs::new(shared.clone()), files_origin, None, downloads);
        if let Some(direct) = direct {
            // (A web page's: marked so, no window.salir in it; its profile's cookies, storage.)
            let (mut extra, mut context) = match &direct.web {
                Some(profile) => (crate::web::extra_info(Some(profile), true), Some(crate::web::context(profile)?)),
                None => (None, None),
            };
            let view = browser_view_create(Some(&mut client), Some(&url.into()), Some(&settings), extra.as_mut(), context.as_mut(), Some(&mut PlainView::new()))?;
            if let Some(profile) = &direct.web {
                crate::web::profile_taken(shared, profile);
            }
            window_create_top_level(Some(&mut DirectDelegate::new(view.clone(), shared.clone(), direct.title, direct.width, direct.height, direct.app_id)))?;
            return Some(Page { browser: None, view: Some(view), shared: shared.clone() });
        }
        let window_info = WindowInfo {
            windowless_rendering_enabled: 1,
            // SALIR_SHARED_TEXTURES=0: the page's frames through memory (on_paint), not shared
            // on the GPU (on_accelerated_paint): slower, but no GPU memory shared between
            // Chromium's process and this one (for telling whether that's what upsets a driver).
            shared_texture_enabled: shared_textures() as _,
            external_begin_frame_enabled: paced() as _,
            ..Default::default()
        };
        browser_host_create_browser_sync(Some(&window_info), Some(&mut client), Some(&url.into()), Some(&settings), None, None).map(|browser| Page { browser: Some(browser), view: None, shared: shared.clone() })
    }

    /// A web view (web.rs): a web page at `url`, in profile `context`, off screen.
    pub fn open_web(shared: &Shared, url: &str, context: Option<RequestContext>) -> Option<Page> {
        // (Made blank: its address loaded once it's been given its identity: web::created.)
        if let Some(web) = &mut shared.state.borrow_mut().web {
            web.start = Some(url.to_string());
        }
        let url = "about:blank";
        let settings = BrowserSettings { windowless_frame_rate: frame_rate(shared), background_color: WEB_BACKGROUND, ..Default::default() };
        let window_info = WindowInfo { windowless_rendering_enabled: 1, shared_texture_enabled: shared_textures() as _, external_begin_frame_enabled: paced() as _, ..Default::default() };
        let mut extra = crate::web::extra_info(shared.state.borrow().profile.as_deref(), false);
        let mut context = context;
        // (Made when its profile's ready: a new one's isn't at once. Its browser comes to
        // LifeSpan::on_after_created, as a popup's does.)
        let made = browser_host_create_browser(Some(&window_info), Some(&mut web_client(shared)), Some(&url.into()), Some(&settings), extra.as_mut(), context.as_mut());
        (made == 1).then(|| Page { browser: None, view: None, shared: shared.clone() })
    }

    /// A page a web view opened (web.rs: its browser CEF's to make, if it hasn't yet).
    pub fn adopted(shared: &Shared) -> Page {
        Page { browser: None, view: None, shared: shared.clone() }
    }

    /// Its browser (a web view's, for what the app's page has done to it: web.rs).
    pub fn browser(&self) -> Option<Browser> {
        self.browser.clone().or_else(|| self.view.as_ref()?.browser()).or_else(|| self.shared.state.borrow().browser.clone())
    }

    /// Its frames a second (off screen): `rate`, its window's screen's refresh rate.
    pub fn set_frame_rate(&self, rate: i32) {
        self.shared.state.borrow_mut().frame_rate = rate;
        if let Some(h) = self.host() {
            h.set_windowless_frame_rate(rate);
        }
    }

    /// Its next frame asked for, if it's due (an off-screen page's, its frames paced by salir:
    /// paced()); when to look again. None: not paced (hidden, a direct window's, not made yet).
    /// At its screen's rate while its frames come; the next asked for only once the last has come
    /// (or a while has passed: a page with nothing new draws nothing). A page slower than that rate
    /// (a heavy WebGPU one) is asked for frames as fast as it makes them, and each is shown:
    /// Chromium's own timer, at the screen's rate, would go on starting frames it couldn't finish,
    /// and its capture of them for us fell to a few a second (the page's own count at 50). Idle (no
    /// frame or input for a while): asked now and then, for what starts by itself (a timer's).
    pub fn pace(&self, now: std::time::Instant) -> Option<std::time::Instant> {
        if !paced() || self.view.is_some() {
            return None;
        }
        let host = self.host()?;
        let rate = frame_rate(&self.shared);
        let mut st = self.shared.state.borrow_mut();
        if st.hidden || st.closed {
            return None;
        }
        let interval = std::time::Duration::from_secs_f64(1.0 / rate as f64);
        let active = [st.frame_at, st.input_at].into_iter().flatten().any(|t| now.saturating_duration_since(t) < PACE_ACTIVE);
        let every = if active { interval } else { PACE_IDLE };
        let answer = st.begun_at.and_then(|asked| st.frame_at.filter(|f| *f >= asked).map(|f| f - asked));
        // Input since the frame asked for that hasn't come: a page that had nothing to draw then
        // has now (a key's echo, a row the pointer's reached), and isn't left till PACE_UNANSWERED
        // is over (the first key after a pause shown up to 100 ms late). A page still drawing the
        // one asked for is left to: told apart by how long its frames take (twice a frame's time,
        // and half as long again as its own).
        // Asked for a moment after the input (PACE_INPUT), not with it: the frame asked for in the
        // same turn got to the page before the click did, had nothing to draw, and the click's
        // was left to the next input or to PACE_UNANSWERED (measured: 40 ms, a press's length).
        let patience = (interval * 2).max(st.frame_cost.mul_f32(1.5)).min(every.max(PACE_UNANSWERED));
        let due = match (st.begun_at, st.input_since) {
            (None, _) => now,
            (Some(asked), _) if answer.is_some() || !active => asked + every,
            (Some(asked), Some(input)) => (asked + patience).max(input + PACE_INPUT),
            // No frame came of the one asked for. A page that's quick (its frames come well within
            // a frame's time) had nothing new then: asked again at the next (a 60 fps video on a
            // 100 Hz screen has none at four in ten, and waited PACE_UNANSWERED each time: measured,
            // 35% of YouTube's frames dropped, 3 in 1200 with this). A slow one's still drawing
            // (CEF takes no other meanwhile): left to, half as long again as its frames take.
            (Some(asked), None) if st.frame_cost <= interval * 2 => asked + every,
            (Some(asked), None) => asked + every.max(st.frame_cost.mul_f32(1.5).min(PACE_UNANSWERED)),
        };
        if due > now {
            return Some(due);
        }
        if let Some(took) = answer {
            st.frame_cost = (st.frame_cost * 3 + took) / 4;
        }
        // (From when it was due, where that's not long since: a turn's lateness, a millisecond or
        // two each, would add up otherwise, 100 a second asked for become 85.)
        st.begun_at = Some(if now.saturating_duration_since(due) < every { due } else { now });
        st.input_since = None;
        drop(st);
        host.send_external_begin_frame();
        Some(now + every)
    }

    // Input given: its frames asked for at its full rate again.
    fn touched(&self) {
        let mut st = self.shared.state.borrow_mut();
        st.input_at = Some(std::time::Instant::now());
        st.input_since = st.input_since.or(st.input_at);
    }

    // Acted on, a click or a key: a tab that was opened as a popup is the user's own from then on
    // (not closed as it goes on to an address the popup rules name: a link followed in it an hour later).
    fn acted(&self) {
        let mut st = self.shared.state.borrow_mut();
        st.input_at = Some(std::time::Instant::now());
        st.input_since = st.input_since.or(st.input_at);
        st.acted_at = st.input_at;
        if let Some(web) = &mut st.web {
            web.opened_by = None;
        }
    }

    /// Hidden (not drawn, its timers slowed) or shown again.
    pub fn hidden(&self, hidden: bool) {
        let mut st = self.shared.state.borrow_mut();
        st.hidden = hidden;
        // (CEF's buffers let go: hidden, it draws into none; shown, into new ones. Its last frame
        // kept as our copy, `page`: shown again at once.)
        if hidden {
            st.imported.clear();
            st.imported_order.clear();
            st.last = [None, None];
            st.settle_at = None;
        }
        drop(st);
        if let Some(h) = self.host() {
            h.was_hidden(hidden as _);
        }
    }

    /// A direct page's title shown (its window's).
    pub fn set_title(&self, title: &str) {
        if let Some(w) = &self.shared.state.borrow().window {
            w.set_title(Some(&title.into()));
        }
    }

    /// A direct page (CEF's own window), and whether its window's the active one, or isn't made
    /// yet (app.rs: its input comes only as CEF's work is done, so that's done often then).
    pub fn direct_active(&self) -> Option<bool> {
        self.view.as_ref()?;
        Some(self.shared.state.borrow().window.as_ref().is_none_or(|w| w.is_active() == 1))
    }

    /// The page told its fullscreen is over (its window left it otherwise: the window manager's).
    pub fn exit_fullscreen(&self) {
        if let Some(h) = self.host() {
            h.exit_fullscreen(1);
        }
    }

    fn host(&self) -> Option<BrowserHost> {
        self.browser()?.host()
    }

    /// Runs `code` in the page.
    pub fn run(&self, code: &str) {
        if let Some(frame) = self.browser().and_then(|b| b.main_frame()) {
            frame.execute_java_script(Some(&code.into()), None, 0);
        }
    }

    /// To the page's window.salir (its _receive).
    pub fn deliver(&self, message: &Value) {
        self.run(&format!("window.salir && salir._receive({message})"));
    }

    pub fn resized(&self) {
        if let Some(h) = self.host() {
            h.was_resized();
        }
    }

    pub fn screen_changed(&self) {
        if let Some(h) = self.host() {
            h.notify_screen_info_changed();
        }
    }

    pub fn focus(&self, focused: bool) {
        if let Some(h) = self.host() {
            h.set_focus(focused as _);
        }
    }

    /// Closed (its unload handlers run first): PageState.closed once it is.
    pub fn close(&self) {
        let window = self.shared.state.borrow().window.clone();
        match (window, self.host()) {
            (Some(w), _) => w.close(), // (a direct page's window: it asks the page, can_close)
            (None, Some(h)) => {
                h.close_browser(0);
                crate::web::closing(&self.shared);
            }
            (None, None) => self.shared.state.borrow_mut().closed = true,
        }
    }

    pub fn mouse_move(&self, x: i32, y: i32, flags: u32, leave: bool) {
        self.touched();
        if let Some(h) = self.host() {
            h.send_mouse_move_event(Some(&MouseEvent { x, y, modifiers: flags }), leave as _);
        }
    }

    /// `button`: 0 left, 1 middle, 2 right.
    pub fn mouse_button(&self, x: i32, y: i32, flags: u32, button: u8, up: bool, clicks: i32) {
        self.acted();
        let button = match button {
            1 => MouseButtonType::MIDDLE,
            2 => MouseButtonType::RIGHT,
            _ => MouseButtonType::LEFT,
        };
        if let Some(h) = self.host() {
            h.send_mouse_click_event(Some(&MouseEvent { x, y, modifiers: flags }), button, up as _, clicks);
        }
    }

    pub fn wheel(&self, x: i32, y: i32, flags: u32, dx: i32, dy: i32) {
        self.touched();
        if let Some(h) = self.host() {
            h.send_mouse_wheel_event(Some(&MouseEvent { x, y, modifiers: flags }), dx, dy);
        }
    }

    /// A key down or up: its Windows key code (keys.rs) and the system's.
    pub fn key(&self, down: bool, windows_code: i32, native_code: i32, flags: u32) {
        self.acted();
        let event = KeyEvent {
            size: std::mem::size_of::<KeyEvent>(),
            type_: if down { KeyEventType::RAWKEYDOWN } else { KeyEventType::KEYUP },
            modifiers: flags,
            windows_key_code: windows_code,
            native_key_code: native_code,
            ..Default::default()
        };
        if let Some(h) = self.host() {
            h.send_key_event(Some(&event));
        }
    }

    /// A character typed as a key does (Enter's: a new line in a text area).
    pub fn char(&self, code: u16, windows_code: i32, flags: u32) {
        self.acted();
        let event = KeyEvent { size: std::mem::size_of::<KeyEvent>(), type_: KeyEventType::CHAR, modifiers: flags, windows_key_code: windows_code, character: code, unmodified_character: code, ..Default::default() };
        if let Some(h) = self.host() {
            h.send_key_event(Some(&event));
        }
    }

    /// Text typed. (As text, not as keys: CEF on Linux would make each character from a
    /// key's Windows code, US style; this way any text comes through: é, þ, 字.)
    pub fn text(&self, text: &str) {
        self.acted();
        if let Some(h) = self.host() {
            h.ime_commit_text(Some(&text.into()), Some(&Range { from: u32::MAX, to: u32::MAX }), 0);
        }
    }
}

// A direct page's view: plain (no browser around it: no toolbar, no tabs).
wrap_browser_view_delegate! {
    struct PlainView {} // (not `struct PlainView;`: cef-rs's macro loses the ViewDelegate block that way)

    impl ViewDelegate {}

    impl BrowserViewDelegate {
        fn browser_runtime_style(&self) -> RuntimeStyle {
            RuntimeStyle::ALLOY
        }
    }
}

wrap_window_delegate! {
    struct DirectDelegate {
        view: BrowserView,
        shared: Shared,
        title: Option<String>,
        width: i32,
        height: i32,
        app_id: Option<String>,
    }

    impl ViewDelegate {
        // Its size to begin with (the page's view has none of its own).
        fn preferred_size(&self, _view: Option<&mut View>) -> Size {
            Size { width: self.width, height: self.height }
        }
    }

    impl PanelDelegate {}

    impl WindowDelegate {
        fn initial_bounds(&self, _window: Option<&mut Window>) -> Rect {
            Rect { x: 0, y: 0, width: self.width, height: self.height }
        }

        // Resizable (else its size is fixed: min = max, and a tiling compositor floats it).
        fn can_resize(&self, _window: Option<&mut Window>) -> ::std::os::raw::c_int {
            1
        }

        fn can_maximize(&self, _window: Option<&mut Window>) -> ::std::os::raw::c_int {
            1
        }

        fn can_minimize(&self, _window: Option<&mut Window>) -> ::std::os::raw::c_int {
            1
        }

        fn on_window_created(&self, window: Option<&mut Window>) {
            let Some(window) = window else { return };
            trace!("direct window made");
            window.add_child_view(Some(&mut View::from(&self.view)));
            window.set_title(Some(&self.title.as_deref().unwrap_or("salir").into()));
            window.show();
            self.view.request_focus();
            self.shared.state.borrow_mut().window = Some(window.clone());
        }

        // Out of fullscreen, not by its page (the window manager's key): the page told, as a
        // composited window's is.
        fn on_window_fullscreen_transition(&self, window: Option<&mut Window>, is_completed: ::std::os::raw::c_int) {
            let Some(window) = window else { return };
            if is_completed == 0 || window.is_fullscreen() == 1 {
                return;
            }
            if std::mem::replace(&mut self.shared.state.borrow_mut().direct_fullscreen, false)
                && let Some(h) = self.view.browser().and_then(|b| b.host())
            {
                h.exit_fullscreen(1);
            }
        }

        fn on_window_destroyed(&self, _window: Option<&mut Window>) {
            trace!("direct window gone");
            let mut state = self.shared.state.borrow_mut();
            state.window = None;
            state.closed = true;
        }

        // Closed only once the page agrees (its beforeunload).
        fn can_close(&self, _window: Option<&mut Window>) -> ::std::os::raw::c_int {
            self.view.browser().and_then(|b| b.host()).map_or(1, |h| h.try_close_browser())
        }

        fn window_runtime_style(&self) -> RuntimeStyle {
            RuntimeStyle::ALLOY
        }

        fn linux_window_properties(&self, _window: Option<&mut Window>, properties: Option<&mut LinuxWindowProperties>) -> ::std::os::raw::c_int {
            let (Some(app_id), Some(p)) = (&self.app_id, properties) else { return 0 };
            p.wayland_app_id = lasting_string(app_id);
            p.wm_class_class = lasting_string(app_id);
            p.wm_class_name = lasting_string(app_id);
            1
        }
    }
}

// A string for CEF to read in a struct salir fills in (an out-parameter): one cef-rs owns comes out
// empty there (its conversion to CEF's keeps only strings it borrows), so this one's CEF's own
// kind, borrowed, over UTF-16 that lasts (a few bytes, once per window: CEF copies it).
fn lasting_string(s: &str) -> CefString {
    let utf16: &'static [u16] = Box::leak(s.encode_utf16().collect::<Vec<u16>>().into_boxed_slice());
    let raw = cef::sys::_cef_string_utf16_t { str_: utf16.as_ptr() as *mut u16, length: utf16.len(), dtor: None };
    CefString::from(&raw as *const cef::sys::_cef_string_utf16_t)
}

/// CEF's event flags.
pub mod flags {
    pub const SHIFT: u32 = 1 << 1;
    pub const CONTROL: u32 = 1 << 2;
    pub const ALT: u32 = 1 << 3;
    pub const LEFT: u32 = 1 << 4;
    pub const MIDDLE: u32 = 1 << 5;
    pub const RIGHT: u32 = 1 << 6;
    pub const META: u32 = 1 << 7; // (EVENTFLAG_COMMAND_DOWN)
}

fn cursor_icon(t: CursorType) -> CursorIcon {
    match t {
        CursorType::HAND => CursorIcon::Pointer,
        CursorType::IBEAM => CursorIcon::Text,
        CursorType::VERTICALTEXT => CursorIcon::VerticalText,
        CursorType::CROSS => CursorIcon::Crosshair,
        CursorType::WAIT => CursorIcon::Wait,
        CursorType::PROGRESS => CursorIcon::Progress,
        CursorType::HELP => CursorIcon::Help,
        CursorType::MOVE => CursorIcon::Move,
        CursorType::CELL => CursorIcon::Cell,
        CursorType::CONTEXTMENU => CursorIcon::ContextMenu,
        CursorType::ALIAS => CursorIcon::Alias,
        CursorType::COPY => CursorIcon::Copy,
        CursorType::NODROP | CursorType::NOTALLOWED => CursorIcon::NotAllowed,
        CursorType::GRAB => CursorIcon::Grab,
        CursorType::GRABBING => CursorIcon::Grabbing,
        CursorType::ZOOMIN => CursorIcon::ZoomIn,
        CursorType::ZOOMOUT => CursorIcon::ZoomOut,
        CursorType::EASTRESIZE => CursorIcon::EResize,
        CursorType::WESTRESIZE => CursorIcon::WResize,
        CursorType::NORTHRESIZE => CursorIcon::NResize,
        CursorType::SOUTHRESIZE => CursorIcon::SResize,
        CursorType::NORTHEASTRESIZE => CursorIcon::NeResize,
        CursorType::NORTHWESTRESIZE => CursorIcon::NwResize,
        CursorType::SOUTHEASTRESIZE => CursorIcon::SeResize,
        CursorType::SOUTHWESTRESIZE => CursorIcon::SwResize,
        CursorType::EASTWESTRESIZE => CursorIcon::EwResize,
        CursorType::NORTHSOUTHRESIZE => CursorIcon::NsResize,
        CursorType::NORTHEASTSOUTHWESTRESIZE => CursorIcon::NeswResize,
        CursorType::NORTHWESTSOUTHEASTRESIZE => CursorIcon::NwseResize,
        CursorType::COLUMNRESIZE => CursorIcon::ColResize,
        CursorType::ROWRESIZE => CursorIcon::RowResize,
        CursorType::MIDDLEPANNING => CursorIcon::AllScroll,
        _ => CursorIcon::Default,
    }
}

/// A web address's origin ("https://example.com:8443"), its login left out; None: not http(s).
fn web_origin(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if scheme != "https" && scheme != "http" {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit('@').next()?.to_ascii_lowercase();
    (!host.is_empty()).then(|| format!("{scheme}://{host}"))
}
