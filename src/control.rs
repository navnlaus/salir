//! `salir --control`: driven by another program (phil's engine, any) through
//! JSON lines, commands on stdin and events on stdout:
//!
//!   {"open": {"id": "w1", "url": "…", "title"?, "width"?, "height"?, "app_id"?, "background"?: [r, g, b, a]}}
//!   {"close": "w1"}
//!   {"send": {"window": "w1", "message": …}}     to the page: salir.on(fn)
//!   {"quit": true}                                every window closed, then salir (stdin closed: the same)
//!
//!   {"ready": true}
//!   {"opened": "w1"}  {"closed": "w1"}
//!   {"message": {"window": "w1", "message": …}}   from the page: salir.send(message)
//!   {"popup": {"window": "w1", "url": "…"}}       window.open() or a target=_blank link (not opened)
//!   {"gpu_restarted": n}                          Chromium's GPU process crashed: off-screen pages frozen (browser::watch_gpu_process)
//!   {"error": "…"}

use crate::app::Event;
use crate::WindowOptions;
use serde_json::Value;
use std::io::{BufRead, Write};
use winit::event_loop::EventLoopProxy;

pub enum Command {
    Open(WindowOptions),
    Trust(String),
    Close(String),
    Send { window: String, message: Value },
    Quit,
}

/// Commands read from stdin, as events; its end, Event::ControlClosed.
pub fn listen(proxy: EventLoopProxy<Event>) {
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<Value>(&line).map_err(|e| e.to_string()).and_then(|v| parse(&v)) {
                Ok(command) => {
                    let _ = proxy.send_event(Event::Control(command));
                }
                Err(e) => emit(serde_json::json!({ "error": format!("{e}: {line}") })),
            }
        }
        let _ = proxy.send_event(Event::ControlClosed);
    });
}

fn parse(v: &Value) -> Result<Command, String> {
    let s = |v: &Value| v.as_str().map(str::to_owned);
    if let Some(o) = v.get("open") {
        let id = o.get("id").and_then(s).ok_or("open: no id")?;
        let url = o.get("url").and_then(s).ok_or("open: no url")?;
        let mut w = WindowOptions::new(id, url);
        w.title = o.get("title").and_then(s);
        w.initial_title = o.get("initial_title").and_then(s);
        w.app_id = o.get("app_id").and_then(s);
        if let Some(n) = o.get("width").and_then(Value::as_u64) {
            w.width = n.clamp(1, 16384) as u32; // (none of 0, nor one beyond a texture's)
        }
        if let Some(n) = o.get("height").and_then(Value::as_u64) {
            w.height = n.clamp(1, 16384) as u32;
        }
        w.direct = o.get("direct").and_then(Value::as_bool).unwrap_or(false);
        w.files = o.get("files").and_then(Value::as_bool).unwrap_or(false);
        w.web = o.get("web").and_then(s);
        if w.web.is_some() && (w.files || !w.direct) {
            return Err("open: web: a direct window's only, and not with files".into());
        }
        if let Some(b) = o.get("background").and_then(|b| serde_json::from_value::<[f64; 4]>(b.clone()).ok()) {
            w.background = b;
        }
        return Ok(Command::Open(w));
    }
    if let Some(pem) = v.get("trust_certificate").and_then(s) {
        return Ok(Command::Trust(pem));
    }
    if let Some(id) = v.get("close").and_then(s) {
        return Ok(Command::Close(id));
    }
    if let Some(o) = v.get("send") {
        return Ok(Command::Send { window: o.get("window").and_then(s).ok_or("send: no window")?, message: o.get("message").cloned().unwrap_or(Value::Null) });
    }
    if v.get("quit").is_some() {
        return Ok(Command::Quit);
    }
    Err("not a command".into())
}

/// An event, a line on stdout.
pub fn emit(event: Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{event}");
    let _ = out.flush();
}
