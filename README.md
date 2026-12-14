# salir

Web pages over native GPU content. Each window is drawn with **wgpu**; its page
by **CEF** (Chromium) off screen, each frame handed over as a GPU texture — no
copy through memory; and under the page, **embeds**: native content where an
element of the page is, drawn with wgpu or OpenGL (a video through libmpv's
render API, a game, a 3D view), with the page's HTML over it.

```
 window (wgpu)                                    direct window (--direct)
 ├── embeds    native, where the page's elements   └── page   Chromium draws it and shows
 │             are (<salir-embed>)                            it itself, as a browser does:
 ├── page      CEF, off screen: its frames as                 no compositing, no embeds
 │             GPU textures (dmabufs)
 └── popup     a <select>'s list
```

A game can be either: native, drawn with wgpu in an embed (its HUD in HTML over
it; the window's input straight to it, `input="direct"`), or all Chromium,
WebGPU in the page, in a direct window (nothing of salir's between Chromium and
the screen: `examples/webgpu`).

Linux (x86-64, Wayland or X11) so far; the rest is kept portable (wgpu, winit,
CEF all are) for Windows and macOS to follow.

## Build, install

```sh
make              # CEF (the system's, /usr/lib/cef, if installed: Arch's has H.264; else downloaded once, checked, stripped), then salir: dist/
make CEF=download # CEF's own build (no H.264, AAC), though the system has one
make DEBUG=1      # the same with debug symbols, CEF's (1.4 GB) and salir's
make run          # the demo (examples/demo), with the examples built
make run-webgpu   # examples/webgpu in a direct window
make install      # ~/.local/bin/salir, ~/.local/lib/salir/ (PREFIX=… for elsewhere)
make uninstall
```

Needs Rust, a C compiler (the example plugin), curl, tar, and a Vulkan driver.
CEF is its official prebuilt release (CEF_VERSION in the Makefile), verified
against its SHA-1, only its runtime files kept: 355 MB stripped.

**CEF 156** (156.0.32, stable): the first where shared textures work on NVIDIA
([CEF #4238](https://github.com/chromiumembedded/cef/pull/4238)); with 154 the
frames come empty there; 156.0.27 and later: closing a page's developer tools (a window of
Chrome's own, CEF's only kind) no longer shuts Chrome down, every page's process with it, where
the app drives CEF's loop as salir does ([CEF #4353](https://github.com/chromiumembedded/cef/issues/4353)).
The Rust bindings are [cef-rs](https://github.com/tauri-apps/cef-rs)'s
for CEF 154's API, which CEF 156 still serves (it keeps API versions back to 133);
cef-rs's build script isn't used (`dox`): salir links the CEF it fetched. Its
calls are all in `src/browser.rs`.

## Use

```sh
salir page.html                              # a window with the page
salir --plugin video=libmyvideo.so app.html  # embeds of kind "video" from a plugin
salir --direct game.html                     # Chromium's own window: no compositing, no embeds; WebGPU on
salir --control                              # driven by another program (below)
salir --direct -- npm run dev                 # runs the command, opens the first http:// address it prints; ends it on closing
```

Options: `--title`, `--size WxH`, `--app-id ID` (Wayland's, for window rules),
`--name NAME` (its data: `~/.cache/NAME`), `--data DIR` (its data anywhere),
`--trust-certificate FILE` (a certificate, PEM, whose errors are let through:
that one alone — an app's own server's, for HTTPS on 127.0.0.1, say),
`--webgpu` (WebGPU in pages: Chromium keeps it off on Linux, and on GPUs it
blocklists; `--direct` turns it on, `--no-webgpu` keeps it off). From the
command line, a page's console warnings and errors are printed (`SALIR_CONSOLE=1`: all it says).

### In the page

An embed is an element, sized and placed by CSS like any:

```html
<salir-embed kind="video" src="/films/x.mkv" input style="width: 640px; aspect-ratio: 16 / 9">
  <div class="controls">…</div>   <!-- its children: HTML over the video -->
</salir-embed>
```

- `kind`: which embed (an app's, or a plugin's: `--plugin video=…`). Its other
  attributes (but `input`, `id`, `class`, `style`, `tabindex`) are the embed's
  options, as strings; one changed later reaches it as
  `{"attribute": {"name", "value"}}` (value `null`: removed). `kind` changed, or
  the element moved elsewhere in the page: it's made again.
- `input`: the element's pointer, wheel and key events go to the embed too,
  passed on by the page (`{"input": {"type", "x", "y", "width", "height",
  "button", "key"…}}`, CSS pixels from the element's top left) — for a video's
  controls, say.
- `input="direct"`: the **window's** input goes straight to the embed instead
  of to the page (a game's: no round trip through the page), till the attribute
  is removed or the embed gives it back (`link.release_input()`, Escape say:
  the attribute's removed, a `release` event fires on the element). `lock` too:
  the pointer locked and hidden, the mouse's raw motion given (FPS-style).
- `el.send(message)` to it; `message` events (`e.detail`) from it, `error` if it
  couldn't be made, `release` when it gave the input back.

It's drawn under the page where the element is, following it as the page lays
out and scrolls; the page shows it where the page is see-through there (no
background on the element, nor behind it), so what the page draws there — the
element's children — goes over it. It's a rectangle: border-radius and clip-path
don't cut it (draw the corners over it). salir sends all the window's input to
the page; the page decides what's on top.

From script, the same: `salir.embed(element, kind, options)` → `{ send, on, remove }`.

### Web views

`kind="web"` is salir's own: a **web page** in the app's page, where the element is
(a browser's tab). It's a page of its own, off screen like the app's, in a profile
of its own (`profile`: cookies, storage and cache kept in the app's data under that
name; one starting with `private`, in memory only), with no `window.salir` in it:
it's the web's, not the app's. Where it is, the pointer is its (but while the app
says `{input: false}`: a menu of the app's over it); a click in it gives it the
keyboard, but for the keys the app keeps (`keys: ["Ctrl+L", "F5"]`: they come to
the app's page as `{key}` messages).

```js
const tab = salir.embed(box, "web", { url: "https://example.com", profile: "default", keys: ["Ctrl+L"] });
tab.on((m) => …);        // {address}, {title}, {icons}, {loading, back, forward}, {progress}, {status},
                         // {popup: {id, url, disposition}}, {download: {...}}, {menu: {...}}, {dialog: {...}},
                         // {files: {...}}, {found: {...}}, {fullscreen}, {key}, {closed}...
tab.send({ go: "https://…" });   // {back} {forward} {reload} {stop} {zoom} {find} {edit: "copy"} {focus}
                                 // {input} {dialog} {files} {download} {pdf: path} {mute} {devtools}...
```

A page it opens (`window.open`, a link to a new tab) is a page of its own, its opener
its (a sign-in's popup answers it), shown when a web view adopts it
(`salir.embed(el, "web", { adopt: id })`, the `popup` message's id). `blocklist`: a
hosts file whose requests are refused; `filters`: a filter list (EasyList's, uBlock
Origin's syntax) whose network rules refuse requests (Brave's engine, adblock-rust);
`cosmetic`: a JSON file of scriptlets and hidden elements, by site, given to each web page
before its own scripts run ([src/cosmetic.rs](src/cosmetic.rs)); `identity`: what web views
say they are (DevTools' `Emulation.setUserAgentOverride` params: the User-Agent, client hints,
navigator's, alike; a view is made blank, given it, then its address). Web views send
`DNT: 1` and `Sec-GPC: 1`, refuse third parties' cookies and show WebRTC the public address
only; their cookies are written to disk as pages load (and every 30 s); copy, cut and paste
are the app's (`{copy}` → `{copied: text}`, `{paste: text}`), Chromium's clipboard not
reaching the desktop's. salir closes as its windows' close buttons would on SIGTERM. The videos a page plays are found as it fetches them ([src/media.rs](src/media.rs),
[src/media.js](src/media.js), run in each frame before its scripts) and told the app,
`{media: {frame, url, main, items}}`, each item `{url, kind: "hls" | "dash" | "file", variants?,
type?, size?}`: an HLS playlist (a master's variants, the best first; a media playlist no master
names), a DASH manifest, a whole media file (by its type, or its first bytes whatever it's named:
MP4's `ftyp`, WebM's EBML; not a piece of one, a range's), a `<video>`'s own address. A right-click
on a video whose source is a Media Source gives the context menu the page's playlist as its
address.

And messages with the app:

```js
salir.send({ any: "JSON" });              // to the app (--control: stdout)
salir.on((message) => …);                 // from it
salir.close();                            // the page's window closed: off the screen at once, its unload handlers after
await salir.files(["/home/me/a.pdf"]);    // local files as File objects (where the app allows it, below)
```

`salir.files(paths)` gives the page `File` objects for local files, as if picked
in its file dialog (which salir answers itself, unseen): to read them, or to
drag them out of the window to other programs as files
(`dataTransfer.items.add(file)` in `dragstart`: a browser's upload, a file
manager). A page's own `file://` URIs don't do: Chromium blanks them as a drag
leaves the page. Only in a window that allows it (`WindowOptions::files`, `"files":
true` over `--control`), from its own page (the top frame, the window's origin),
and in an input event's handler (a file dialog's rule: `pointerdown`, `keydown`…);
the page can read them, so it's for an app's own pages, never a web page.

### Embeds

In a Rust app (salir as a library, `examples/particles.rs`):

```rust
salir::Salir::new("my-app")
    .embed("particles", |options, link| Ok(Box::new(Particles::new(options, link))))  // wgpu: salir::Embed
    .gl_embed("video", |options, link, get_proc| …)                                   // OpenGL: salir::GlEmbed
    .window(salir::WindowOptions::new("main", "file:///…/app.html"))
    .run()
```

`Embed::input` gets the window's input when it has it directly (`salir::Input`:
moves, raw motion, buttons, wheel, keys by place — `"KeyW"` — and by meaning).
`Embed::render` draws into a wgpu texture salir keeps for it, on every system
(wgpu: Vulkan, Direct3D 12, Metal). GL embeds and plugins are **Linux only** (EGL
and dmabufs): for what only comes as OpenGL there, libmpv's render API above
all. `GlEmbed::render`
into a GL framebuffer (OpenGL 3.3 core, salir's EGL context, no window), which
is shared with wgpu as a dmabuf. Either draws when made, resized, or asked to
(`link.request_frame()` — from any thread: libmpv's update callback);
`link.send()` talks to its page.

An embed removed (its element gone, its window closed) is dropped later, not
there and then: one a turn of the event loop, from the turn after. Dropping
one can take a while (libmpv's `mpv_render_context_free`: up to 0.4 s), and in
between the window it was in is off the screen already, the other windows go
on answering.

In any language (Linux), a **plugin**: a shared library exporting `salir_plugin_v1`
(`include/salir.h`, installed with salir) — OpenGL, `create / render / message
/ destroy`, and the host's `get_proc_address / send / request_frame`.
`examples/triangle/triangle.c` is one. libmpv's render API fits it as it is:
`get_proc_address` for `MPV_RENDER_PARAM_OPENGL_INIT_PARAMS`, `request_frame`
from its update callback, `mpv_render_context_render` into the framebuffer given.
salir shows that framebuffer as a window shows GL's (y up), so libmpv wants
`MPV_RENDER_PARAM_FLIP_Y` 1, as for a window. [phil](https://github.com/navnlaus/Phil)'s
`native/salir-mpv` is such a plugin: libmpv, decoding on the GPU (nvdec),
driven by JSON as mpv's own nodes.

### `--control`

JSON lines, commands on stdin, events on stdout (`src/control.rs`):

```
→ {"open": {"id": "w1", "url": "…", "title"?, "initial_title"?, "width"?, "height"?, "app_id"?, "background"?: [r, g, b, a], "direct"?: true, "files"?: true, "web"?: "profile"}}
                       (initial_title: the title till the page sets its own: a window rule's to match)
                       (web: a direct window's page a web page, not the app's: no window.salir,
                        web profile "profile"'s cookies and storage (a web view's: "default"…))
→ {"send": {"window": "w1", "message": …}}        (salir.on in the page)
→ {"close": "w1"}      → {"quit": true}             (or stdin closed)
                       (a window's own close button asks its page first where the page has said
                        salir.onCloseRequest(fn): fn closes it, salir.close(), or doesn't; asked
                        twice within 1.5 s, it's closed)
→ {"trust_certificate": "-----BEGIN CERTIFICATE-----…"}   (as --trust-certificate)
← {"ready": true}  {"opened": "w1"}  {"closed": "w1"}  {"error": "…"}
← {"message": {"window": "w1", "message": …}}       (salir.send in the page)
← {"popup": {"window": "w1", "url": "…"}}           (window.open, target=_blank: not opened)
← {"gpu_restarted": n}                             (Chromium's GPU process crashed and was started
                       again: the windows with embeds (off screen, paced) get no more frames, a
                       CEF bug; a direct window draws again. The app's to say so, or to start over)
```

A link a window's page opens elsewhere (window.open, target=_blank, a link middle- or
Ctrl-clicked, in the page or a frame in it: a video player's title) isn't opened by
CEF: the page's told too, through `salir.on`, as a web view tells its app:
`{openUrl: {url, disposition}}` ("tab", "background", "window").

### Debugging

`SALIR_TRACE=1` (what salir does), `SALIR_CONSOLE=1` (pages' console),
`SALIR_LOG=1` or `verbose` (CEF's log, in its cache folder: `chrome_debug.log`),
`SALIR_CHROMIUM_FLAGS="name=value …"` (Chromium's switches),
`SALIR_SHARED_TEXTURES=0` (pages' frames through memory, not shared on the GPU:
slower, a copy each frame; for when a driver misbehaves with shared textures),
`SALIR_BEGIN_FRAMES=chromium` (off-screen pages' frames started by Chromium's own
timer, not paced by salir: see below), `SALIR_FPS=N` (pages' frames a second, not
the screen's refresh rate).

Off-screen pages' frames are asked for by salir (CEF's external begin frames):
at the screen's rate while they come, the next only once the last has come (or
100 ms have passed: a page with nothing new draws nothing), and ten times a second
once a page has had no frame or input for a second. A page slower than the screen
(a heavy WebGPU one) is so asked for frames as fast as it makes them, and each is
shown. Started by Chromium's timer at the screen's rate instead, it went on
starting frames it couldn't finish, and the capture of them for salir fell behind:
a few a second reached the window while the page counted 50.

A direct window's input reaches Chromium as salir does CEF's work, so salir
does it every 4 ms while one is open (every 33 ms at most otherwise, and when
CEF asks), and runs GLib's main loop with it: Chromium hears from the
compositor through it on Linux.

## Tested so far

On a GTX 1080 Ti (NVIDIA 580), in a headless Wayland compositor: pages as GPU
textures; a GL plugin and a wgpu embed under the demo page, their messages both
ways, input passed to an embed; `<select>` popups; text typed with real key
events (`þé` too); `--control` with two windows, direct and composited; 400
embeds made and removed (no file descriptors or memory left behind); resizing;
a direct window with 1 M WebGPU particles at 60 fps; an embed given the
window's keys directly, and giving them back. Not yet: resizing a window, a
mouse moved by hand (the compositor has none), HiDPI, AMD and Intel GPUs,
Windows, macOS, the clipboard. Not handled yet: drag and drop, JavaScript
dialogs (`alert()`), file pickers, IME composition (typed text does go through).
Chrome's background services don't reach Google: no background networking,
component updates, pings or sync (switches), the Optimization Guide's AI models,
the network time check and AI Mode's eligibility switched off (features), and
the component updater's server pointed at a closed local port, for anything that
asks it anyway (its on-demand installs ignore `--disable-component-update`). In
a fresh profile, 90 s: no request but those to that port; no socket opened.

## License

Public domain: the Unlicense (`LICENSE`), no rights reserved. CEF, downloaded by `make`, is under its own BSD license.
