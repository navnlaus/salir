// In a web page before its own scripts (mpvvideo.rs): a <video> Chromium can't play (H.264,
// HLS's, HEVC: "not supported") played by mpv instead, in salir's process, and drawn by salir
// where the element is (videolayer.rs: under the page, through the element's key colour, the
// frame it shows here). The element is made to answer as if Chromium played it (play, pause,
// currentTime, duration, volume..., its events), so the site's own player, its controls and CSS
// work as ever. Its native events (the generated track's) aren't the page's.
(() => {
  const mpv = globalThis.__salirMpv;
  delete globalThis.__salirMpv;
  // (Replacements that say they're native: page.js's.)
  const nat = Function.prototype[Symbol.for("salir.native")] ?? ((f) => f);
  if (!mpv || typeof MediaStreamTrackGenerator !== "function") return;

  // Sites whose players feed the video in pieces (Media Source) in H.264 only, but give a <video>
  // their HLS stream where there's no Media Source (as on an iPhone): none there, so they do.
  if (/(^|\.)(twitch\.tv|kick\.com)$/.test(location.hostname)) {
    for (const k of ["MediaSource", "ManagedMediaSource", "WebKitMediaSource", "MediaSourceHandle"]) {
      try {
        delete globalThis[k];
      } catch { /* not there */ }
    }
  }

  const M = HTMLMediaElement.prototype;
  const native = { play: M.play, pause: M.pause, load: M.load, canPlayType: M.canPlayType };
  const nativeSrc = Object.getOwnPropertyDescriptor(M, "src");
  const nativeSrcObject = Object.getOwnPropertyDescriptor(M, "srcObject");
  const nativeMuted = Object.getOwnPropertyDescriptor(M, "muted");
  const nativePaused = Object.getOwnPropertyDescriptor(M, "paused");
  const players = new WeakMap(); // element -> its player
  const live = new Set(); // (for unload)

  // Places are told salir in pixels of the page's (CSS pixels times devicePixelRatio: the
  // screen's scale and the page's zoom), in its top frame's viewport.
  const intersect = (a, b) => {
    const x = Math.max(a[0], b[0]), y = Math.max(a[1], b[1]);
    const w = Math.min(a[0] + a[2], b[0] + b[2]) - x, h = Math.min(a[1] + a[3], b[1] + b[3]) - y;
    return w > 0 && h > 0 ? [x, y, w, h] : null;
  };
  // An element's content box (CSS pixels, its frame's viewport).
  const contentBox = (el, style) => {
    const r = el.getBoundingClientRect(), px = (k) => parseFloat(style[k]) || 0;
    const x = r.left + px("borderLeftWidth") + px("paddingLeft"), y = r.top + px("borderTopWidth") + px("paddingTop");
    return [x, y, r.right - px("borderRightWidth") - px("paddingRight") - x, r.bottom - px("borderBottomWidth") - px("paddingBottom") - y];
  };
  // It stays put as the page scrolls (it or a parent fixed, or sticky): salir doesn't move it with
  // the page's scroll (below).
  const stays = (el) => {
    for (let n = el; n; n = n.parentNode instanceof ShadowRoot ? n.parentNode.host : n.parentNode) {
      if (n.nodeType !== 1) continue;
      const pos = getComputedStyle(n).position;
      if (pos === "fixed" || pos === "sticky") return true;
    }
    return false;
  };

  // Frames: where this one is in the page. The top frame's at 0; another's told by its parent, at
  // each refresh while it asks (it has a video, or a frame under it does): its place and what it's
  // cut to (pixels, the top's viewport), the page's scroll as that was measured, and whether it
  // stays put as the page scrolls. (A frame of another site can't see its place itself.) The
  // messages aren't the page's: its own listeners never see them.
  const FRAME_KEY = "__salirVideoFrame";
  const isTop = window === window.parent;
  let frameAt = null;
  const asking = new Map(); // a frame's window -> until when it's told
  let asked = 0;
  const want = () => {
    if (isTop || performance.now() - asked < 250) return;
    asked = performance.now();
    try {
      window.parent.postMessage({ [FRAME_KEY]: "want" }, "*");
    } catch { /* gone */ }
  };
  // This frame's place: {x, y, clip, scroll, stays}, or null (not known yet).
  const here = () => {
    if (isTop) return { x: 0, y: 0, clip: null, scroll: [scrollX * devicePixelRatio, scrollY * devicePixelRatio], stays: false };
    return frameAt && performance.now() - frameAt.at < 1000 ? frameAt : null;
  };
  let relaying = false;
  const relay = () => {
    const now = performance.now();
    for (const [w, until] of asking) if (until < now) asking.delete(w);
    if (!asking.size) return void (relaying = false);
    want();
    const me = here();
    if (me) {
      const d = devicePixelRatio, frames = document.querySelectorAll("iframe, frame");
      for (const [w] of asking) {
        const f = [...frames].find((f) => f.contentWindow === w);
        if (!f) continue;
        const b = contentBox(f, getComputedStyle(f)), box = [me.x + b[0] * d, me.y + b[1] * d, b[2] * d, b[3] * d];
        const clip = me.clip ? intersect(box, me.clip) : box;
        if (clip) w.postMessage({ [FRAME_KEY]: { x: box[0], y: box[1], clip, scroll: me.scroll, stays: me.stays || stays(f) } }, "*");
      }
    }
    requestAnimationFrame(relay);
  };
  addEventListener("message", (e) => {
    const m = e.data?.[FRAME_KEY];
    if (!m) return;
    e.stopImmediatePropagation();
    if (m === "want" && e.source) {
      asking.set(e.source, performance.now() + 1000);
      if (!relaying) (relaying = true), requestAnimationFrame(relay);
    } else if (typeof m === "object" && e.source === window.parent) frameAt = { ...m, at: performance.now() };
  }, true);

  // What only Chromium's own picture could be: picture-in-picture, and the video drawn into a
  // canvas (its frame here is the key colour: nothing drawn instead).
  const V = HTMLVideoElement.prototype;
  const nativePip = V.requestPictureInPicture;
  if (nativePip) {
    V.requestPictureInPicture = nat(function requestPictureInPicture() {
      return players.has(this) ? Promise.reject(new DOMException("Picture-in-picture isn't available for this video", "NotSupportedError")) : nativePip.call(this);
    });
  }
  for (const C of [globalThis.CanvasRenderingContext2D, globalThis.OffscreenCanvasRenderingContext2D]) {
    const draw = C?.prototype.drawImage;
    if (draw) {
      C.prototype.drawImage = nat(function drawImage(img, ...rest) {
        if (players.has(img)) return;
        return draw.call(this, img, ...rest);
      });
    }
  }

  // ---------------------------------------------------------------- Media Source

  // Players that fetch an HLS stream themselves and feed its pieces to the element (hls.js: Media
  // Source), in H.264: Chromium here can't, and the player, told so, gives up ("no playable
  // source"). Said to be playable; the playlist the page fetched noted; and the element given a
  // Media Source buffer of that kind gets a stand-in (taking what's appended, playing nothing),
  // mpv playing the playlist into the element instead (the master playlist: its own choice of
  // quality). Not on YouTube (its own codecs played: VP9, AV1; H.264 claimed, it'd choose it).
  const H264 = /avc1|avc3|mp4a|hev1|hvc1/i;
  const playlists = []; // [{url, master, at}], the newest last
  const heard = (url, text) => {
    // (An HLS playlist, or a DASH manifest (an MPD: mpv plays it, its own choice of quality).)
    if (typeof text !== "string" || !/^https?:/i.test(url)) return;
    const dash = /^\s*(<\?xml[^>]*>\s*)?<MPD[\s>]/.test(text);
    if (!text.startsWith("#EXTM3U") && !dash) return;
    const master = dash || text.includes("#EXT-X-STREAM-INF");
    playlists.push({ url, master, variant: master && !dash ? variant(url, text) : null, at: performance.now() });
    if (playlists.length > 20) playlists.shift();
  };
  // (A master playlist's best variant, given to mpv in its place: told the master, mpv's reader
  // (ffmpeg's) fetches and looks into every variant first, one after another, to play one: five
  // seconds on Twitch before a picture. Not when the sound comes apart (EXT-X-MEDIA with a URI):
  // a variant alone would play silent.)
  const playlist = () => {
    const m = [...playlists].reverse().find((p) => p.master);
    return m ? m.variant ?? m.url : playlists.at(-1)?.url;
  };
  function variant(url, text) {
    if (/#EXT-X-MEDIA:[^\n]*URI=/.test(text)) return null;
    const lines = text.split(/\r?\n/);
    let best = null;
    lines.forEach((line, i) => {
      if (!line.startsWith("#EXT-X-STREAM-INF:")) return;
      const bw = Number(/[:,]BANDWIDTH=(\d+)/.exec(line)?.[1] ?? 0);
      const next = lines.slice(i + 1).find((l) => l.trim() && !l.startsWith("#"))?.trim();
      if (next && (!best || bw > best.bw)) best = { bw, uri: next };
    });
    try {
      return best ? new URL(best.uri, url).href : null;
    } catch {
      return null;
    }
  }
  // (A media file a page fetches (in ranges, to feed it to a Media Source: TikTok's player, an
  // MP4's pieces), noted: no playlist, mpv's given that file.)
  const media = []; // [{url, at}], the newest last
  const fetched = (url, type) => {
    if (!/^https?:/i.test(url ?? "")) return;
    if (!/^(video|audio)\/(mp4|webm|x-matroska|mp2t)/i.test(type ?? "") && !/\.(mp4|m4s|m4v|webm)(\?|$)/i.test(url)) return;
    const u = url.replace(/([?&])(range|bytes)=[^&]*&?/i, "$1").replace(/[?&]$/, "");
    if (media.at(-1)?.url !== u) media.push({ url: u, at: performance.now() });
    if (media.length > 20) media.shift();
  };
  const XHR = XMLHttpRequest.prototype, xhrOpen = XHR.open;
  XHR.open = nat(function open(...args) {
    this.addEventListener("load", () => {
      try {
        fetched(this.responseURL, this.getResponseHeader("content-type"));
        if (this.responseType === "" || this.responseType === "text") heard(this.responseURL, this.responseText);
      } catch { /* not text */ }
    });
    return xhrOpen.apply(this, args);
  });
  const nativeFetch = globalThis.fetch;
  globalThis.fetch = nat(function fetch(...args) {
    return nativeFetch.apply(this, args).then((res) => {
      const type = res.headers.get("content-type") || "", size = Number(res.headers.get("content-length") || 0);
      fetched(res.url, type);
      if (/mpegurl|dash\+xml|xml|text\/|octet-stream|^$/i.test(type) && !/video|audio|image/i.test(type) && (!size || size < 1 << 20)) res.clone().text().then((t) => heard(res.url, t), () => {});
      return res;
    });
  });
  const MS = globalThis.MediaSource;
  const youtube = /(^|\.)(youtube\.com|youtube-nocookie\.com|googlevideo\.com)$/.test(location.hostname);
  if (MS && !youtube) {
    const supported = MS.isTypeSupported.bind(MS), add = MS.prototype.addSourceBuffer, objectURL = URL.createObjectURL;
    MS.isTypeSupported = nat(function isTypeSupported(type) { return supported(type) || H264.test(String(type)); });
    const sources = new Map(); // blob: address -> its Media Source
    URL.createObjectURL = nat(function createObjectURL(o) {
      const u = objectURL.call(URL, o);
      if (o instanceof MS) sources.set(u, new WeakRef(o));
      return u;
    });
    MS.prototype.addSourceBuffer = nat(function addSourceBuffer(type) {
      if (supported(type) || !H264.test(String(type))) return add.call(this, type);
      // Its element: the one whose source is this Media Source's address.
      const at = [...sources].find(([, ms]) => ms.deref() === this)?.[0];
      const el = at && [...document.querySelectorAll("video"), ...[...roots].flatMap((r) => [...r.querySelectorAll("video")])].find((v) => nativeSrc.get.call(v) === at);
      // mpv given its playlist (HLS, DASH); none, the media file the page's fetching (now, or in a
      // moment: a player makes its buffers before it fetches), the newest since this buffer.
      const url = playlist(), since = performance.now() - 2000;
      if (url) {
        if (el && !players.has(el)) takeOver(el, url, true);
      } else if (el && !players.has(el)) {
        players.set(el, null); // (taken: its file looked for)
        const look = (n) => {
          const m = [...media].reverse().find((x) => x.at >= since) ?? (n > 15 ? media.at(-1) : null);
          if (m) return void (players.delete(el), takeOver(el, m.url, true));
          if (n < 40) setTimeout(() => look(n + 1), 100);
          else players.delete(el);
        };
        look(0);
      }
      return stand(this, el);
    });
  }
  const roots = new Set(); // shadow roots made (their videos)
  // A stand-in Media Source buffer: what's appended taken, its events as a real one's, its
  // buffered its element's.
  function stand(ms, el) {
    const b = new EventTarget();
    const fire = (type) => {
      const e = new Event(type);
      b.dispatchEvent(e);
      b["on" + type]?.call(b, e);
    };
    const op = () => {
      if (b.updating) throw new DOMException("still updating", "InvalidStateError");
      b.updating = true;
      setTimeout(() => {
        fire("updatestart");
        b.updating = false;
        fire("update");
        fire("updateend");
      }, 0);
    };
    Object.assign(b, {
      updating: false, mode: "segments", timestampOffset: 0, appendWindowStart: 0, appendWindowEnd: Infinity,
      onupdatestart: null, onupdate: null, onupdateend: null, onerror: null, onabort: null,
      appendBuffer: op, remove: op, abort() {}, changeType() {},
    });
    Object.defineProperty(b, "buffered", { get: () => ranges(el && players.get(el) ? buffered(players.get(el)) : []) });
    return b;
  }

  // What mpv plays that Chromium here doesn't: said to be playable, so players give it to the element.
  M.canPlayType = nat(function canPlayType(type) {
    const t = String(type).toLowerCase();
    if (/mpegurl|vnd\.apple/.test(t)) return "probably";
    if (/avc1|avc3|mp4a|hvc1|hev1|video\/mp4|video\/quicktime|video\/x-m4v|audio\/mp4|audio\/aac/.test(t)) return "probably";
    return native.canPlayType.call(this, type);
  });

  // A taken-over element's own media events (the generated track's) are hidden: its are mpv's.
  const EVENTS = ["loadstart", "progress", "suspend", "abort", "error", "emptied", "stalled", "loadedmetadata", "loadeddata", "canplay", "canplaythrough", "playing", "waiting", "seeking", "seeked", "ended", "durationchange", "timeupdate", "play", "pause", "ratechange", "resize", "volumechange"];
  const hideNative = (e) => {
    const p = players.get(e.target);
    if (p && !p.firing) e.stopImmediatePropagation();
  };
  for (const type of EVENTS) addEventListener(type, hideNative, true);

  // Chromium couldn't play it: mpv does (the site never hears of the error). Any <video>, whenever
  // it comes (made by a script later, its src changed): the listener's the page's, for its life;
  // and each shadow root's (a component's player: its media events don't leave it).
  const onError = (e) => {
    const el = e.target;
    if (!(el instanceof HTMLVideoElement) || players.has(el)) return;
    if (el.error?.code !== 4) return; // MEDIA_ERR_SRC_NOT_SUPPORTED
    let url = el.currentSrc || nativeSrc.get.call(el);
    if (!/^https?:/i.test(url)) url = [...el.querySelectorAll("source")].map((s) => s.src).find((u) => /^https?:/i.test(u)) ?? "";
    if (!/^https?:/i.test(url)) return;
    e.stopImmediatePropagation();
    // (An HLS playlist set as its source (Twitch's player: told HLS plays here): a master's best
    // variant played (see variant); the site still sees its own address.)
    if (!/\.m3u8($|\?)|mpegurl/i.test(url)) return void takeOver(el, url);
    players.set(el, null); // (taken, while its playlist's read)
    const done = (play) => (players.delete(el), takeOver(el, url, false, play));
    const timer = setTimeout(() => done(url), 1500);
    nativeFetch(url).then((r) => r.text()).then((t) => {
      clearTimeout(timer);
      if (players.get(el) === null) done(t.includes("#EXT-X-STREAM-INF") ? variant(url, t) ?? url : url);
    }, () => {
      clearTimeout(timer);
      if (players.get(el) === null) done(url);
    });
  };
  addEventListener("error", onError, true);
  const attachShadow = Element.prototype.attachShadow;
  Element.prototype.attachShadow = nat(function attachShadow_(init) {
    const root = attachShadow.call(this, init);
    roots.add(root);
    root.addEventListener("error", onError, true);
    for (const type of EVENTS) root.addEventListener(type, hideNative, true);
    return root;
  }, "attachShadow");

  // play() asked before Chromium gave up: answered once mpv has it.
  M.play = nat(function play() {
    const p = players.get(this);
    if (p) return p.play();
    return native.play.call(this).catch((err) => new Promise((resolve, reject) => {
      if (err?.name !== "NotSupportedError") return reject(err);
      this.__salirWantsPlay = true;
      // (Once mpv has it: a moment, or while its playlist's read (null), till then.)
      const retry = (n) => setTimeout(() => {
        const p = players.get(this);
        if (p) p.play().then(resolve, reject);
        else if (p === null && n < 30) retry(n + 1);
        else reject(err);
      }, n ? 100 : 400);
      retry(0);
    }));
  });
  M.pause = nat(function pause() {
    const p = players.get(this);
    return p ? p.pause() : native.pause.call(this);
  });

  const ranges = (list) => ({ length: list.length, start: (i) => list[i][0], end: (i) => list[i][1] });
  const num = (v) => (v === undefined || v === "" ? NaN : Number(v));

  // `mse`: its player's Media Source left attached (stand-in buffers: playlists, below), the key
  // colour its background, not a frame.
  function takeOver(el, url, mse = false, play = url) {
    const id = mpv.create(play, location.href, navigator.userAgent, (navigator.languages ?? [navigator.language]).join(","));
    if (id < 0) return;
    const gen = mse ? null : new MediaStreamTrackGenerator({ kind: "video" });
    const writer = gen?.writable.getWriter();
    const p = {
      id, url, el, mse, background: mse ? [el.style.getPropertyValue("background-color"), el.style.getPropertyPriority("background-color")] : null, time: 0, duration: NaN, paused: true, ended: false, volume: el.volume, muted: el.muted, rate: 1,
      w: 0, h: 0, ready: 0, seeking: false, cacheEnd: 0, firing: false, gone: false, waiting: false, lastTime: -1, lastState: 0,
      fire(type) {
        p.firing = true;
        try {
          el.dispatchEvent(new Event(type));
        } finally {
          p.firing = false;
        }
      },
      play() {
        if (p.gone) return Promise.reject(new DOMException("gone", "AbortError"));
        const was = p.paused;
        p.paused = false;
        if (p.ended) p.ended = false, mpv.command(id, JSON.stringify(["seek", "0", "absolute"]));
        mpv.set(id, "pause", "no");
        if (was) p.fire("play"), p.ready >= 3 && p.fire("playing");
        return Promise.resolve();
      },
      pause() {
        mpv.set(id, "pause", "yes");
        if (!p.paused) p.paused = true, p.fire("timeupdate"), p.fire("pause");
      },
    };
    players.set(el, p);
    live.add(p);
    mpv.set(id, "volume", String(Math.round(p.volume * 100)));
    mpv.set(id, "mute", p.muted ? "yes" : "no");

    // The element, as the site sees it: mpv's.
    const def = (k, get, set) => Object.defineProperty(el, k, { configurable: true, get, set });
    def("src", () => p.url, (v) => {
      const u = new URL(String(v), location.href).href;
      if (!/^https?:/i.test(u)) return release(p, u);
      p.url = u;
      p.ended = false;
      p.ready = 0;
      mpv.command(id, JSON.stringify(["loadfile", u]));
      p.fire("emptied");
      p.fire("loadstart");
    });
    def("currentSrc", () => p.url);
    def("srcObject", () => null, (v) => release(p, null, v));
    def("currentTime", () => p.time, (t) => {
      t = Math.max(0, Number(t) || 0);
      p.time = t;
      p.seeking = true;
      p.ended = false;
      mpv.command(id, JSON.stringify(["seek", String(t), "absolute+exact"]));
      p.fire("seeking");
      p.fire("timeupdate");
    });
    def("duration", () => p.duration);
    def("paused", () => p.paused);
    def("ended", () => p.ended);
    def("seeking", () => p.seeking);
    def("readyState", () => p.ready);
    def("networkState", () => (p.ended ? 1 : 2));
    def("error", () => p.error ?? null);
    def("videoWidth", () => p.w);
    def("videoHeight", () => p.h);
    def("buffered", () => ranges(buffered(p)));
    def("seekable", () => ranges(Number.isFinite(p.duration) ? [[0, p.duration]] : p.live && p.cacheEnd > 0 ? [[0, p.cacheEnd]] : []));
    def("played", () => ranges(p.time > 0 ? [[0, p.time]] : []));
    def("volume", () => p.volume, (v) => {
      p.volume = Math.min(1, Math.max(0, Number(v)));
      mpv.set(id, "volume", String(Math.round(p.volume * 100)));
      p.fire("volumechange");
    });
    def("muted", () => p.muted, (v) => {
      p.muted = !!v;
      mpv.set(id, "mute", p.muted ? "yes" : "no");
      p.fire("volumechange");
    });
    def("playbackRate", () => p.rate, (v) => {
      p.rate = Number(v) || 1;
      mpv.set(id, "speed", String(p.rate));
      p.fire("ratechange");
    });
    def("loop", () => el.hasAttribute("loop"), (v) => {
      el.toggleAttribute("loop", !!v);
      mpv.set(id, "loop-file", v ? "inf" : "no");
    });
    el.load = () => (el.src = p.url);
    if (el.hasAttribute("loop")) mpv.set(id, "loop-file", "inf");

    // The frames: the element plays the generated track (it's video only, so it may autoplay).
    // (The element itself muted, unseen: its track has no sound, mpv plays it; a muted element may
    // play without the user's say, so the frames show at once.)
    if (gen) {
      nativeSrcObject.set.call(el, new MediaStream([gen]));
      nativeMuted.set.call(el, true);
      native.play.call(el).catch(() => {});
    }
    p.fire("loadstart");
    // (Asked to play already: autoplay; or play() before Chromium gave up, or before its player's
    // Media Source buffers came, the element Chromium's still: it was "playing", waiting for data.)
    const playing = mse && !nativePaused.get.call(el);
    if (el.autoplay || el.__salirWantsPlay || playing) p.play();

    // The element's picture: one frame of the key colour (magenta), the video's shape (so the
    // element fits it as it would the video: object-fit), small; salir draws mpv's picture where
    // the page shows that colour (videolayer.rs), the site's controls over it as they are. Given
    // again now and then (and as the video's size changes): the element keeps showing it.
    const keyFrame = () => {
      p.keyAt = performance.now();
      p.keySize = `${p.w}x${p.h}`;
      // (Its Media Source attached: nothing drawn by it, its background the key colour.)
      if (p.mse) return el.style.setProperty("background-color", "rgb(255, 0, 255)", "important");
      const s = Math.min(1, 256 / Math.max(p.w || 16, p.h || 9));
      const w = Math.max(2, Math.round((p.w || 16) * s)), h = Math.max(2, Math.round((p.h || 9) * s));
      const data = new Uint8Array(w * h * 4);
      for (let i = 0; i < data.length; i += 4) (data[i] = 255), (data[i + 1] = 0), (data[i + 2] = 255), (data[i + 3] = 255);
      try {
        writer.write(new VideoFrame(data, { format: "RGBX", codedWidth: w, codedHeight: h, timestamp: Math.round(performance.now() * 1000) })).catch(() => {});
      } catch { /* closed */ }
      p.keyAt = performance.now();
      p.keySize = `${p.w}x${p.h}`;
    };
    // Where the picture is, to salir: the element's box (CSS pixels, in the page's viewport: a
    // frame's offset in its parents' added, where they're the page's own) and the video in it, as
    // its object-fit and object-position have it; told as it changes. Nothing: not shown.
    let style = null, styleAt = 0, still = false, told = "";
    const place = () => {
      // (Its tab hidden: its place kept as last told, not "not shown": shown again, its page's last
      // frame is drawn at once, and the video with it, not a black hole till the place comes.)
      if (document.hidden) return;
      let where = null;
      const me = here();
      want(); // (its frame's place asked of its parent: it has a video)
      if (me && el.isConnected && p.w > 0 && p.h > 0) {
        const now = performance.now();
        if (!style || now - styleAt > 500) (style = getComputedStyle(el)), (still = stays(el)), (styleAt = now);
        const box = contentBox(el, style);
        if (box[2] > 1 && box[3] > 1 && style.visibility !== "hidden" && style.display !== "none" && Number(style.opacity) > 0) {
          const fit = style.objectFit || "contain", sx = box[2] / p.w, sy = box[3] / p.h;
          const k = fit === "fill" ? null : fit === "cover" ? Math.max(sx, sy) : fit === "none" ? 1 : fit === "scale-down" ? Math.min(1, sx, sy) : Math.min(sx, sy);
          const [vw, vh] = k === null ? [box[2], box[3]] : [p.w * k, p.h * k];
          const at = (v, free) => (/%$/.test(v) ? (parseFloat(v) / 100) * free : /px$/.test(v) ? parseFloat(v) : v === "left" || v === "top" ? 0 : v === "right" || v === "bottom" ? free : free / 2);
          const [ox = "50%", oy = "50%"] = (style.objectPosition || "50% 50%").split(/\s+/);
          const d = devicePixelRatio, px = (r) => [me.x + r[0] * d, me.y + r[1] * d, r[2] * d, r[3] * d].map((n) => Math.round(n * 100) / 100);
          const video = px([box[0] + at(ox, box[2] - vw), box[1] + at(oy, box[3] - vh), vw, vh]);
          const clip = me.clip ? intersect(px(box), me.clip) : px(box);
          if (clip) where = { video, clip, ...(me.stays || still ? {} : { scroll: me.scroll.map((n) => Math.round(n * 100) / 100) }) };
        }
      }
      const json = where ? JSON.stringify(where) : "";
      if (json !== told) (told = json), mpv.place(id, json);
    };
    // Each refresh: its place, its state (every 100 ms), its key frame (as the size changes, or a
    // second's gone).
    const tick = () => {
      if (p.gone) return;
      if (!el.isConnected) {
        if ((p.detached ??= Date.now()) && Date.now() - p.detached > 5000) return release(p);
      } else p.detached = null;
      if (performance.now() - p.lastState > 100) update(p);
      // (Till mpv knows the video's size: no frame, the element's poster shown.)
      if (p.w > 0 && (p.keySize !== `${p.w}x${p.h}` || performance.now() - (p.keyAt ?? 0) > 1000)) keyFrame();
      place();
      requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
    // (A hidden tab gets no animation frames: its state still followed, slower.)
    p.timer = setInterval(() => document.hidden && !p.gone && (update(p), place()), 1000);
  }

  // mpv's state, to the element: its properties, and the events a change makes.
  function update(p) {
    p.lastState = performance.now();
    const s = JSON.parse(mpv.state(p.id) || "null");
    if (!s) return;
    if (s.error && !p.error) {
      p.error = { code: 4, message: s.error, MEDIA_ERR_SRC_NOT_SUPPORTED: 4 };
      return p.fire("error");
    }
    // (A live stream, as browsers have it: no end, Infinity; mpv's duration is what it's had so far.)
    const live = s.seekable === "no";
    const duration = live ? Infinity : num(s.duration), w = num(s.dwidth), h = num(s.dheight);
    if (s.loaded && p.ready === 0 && (Number.isFinite(duration) || w > 0)) {
      p.duration = Number.isFinite(duration) || live ? duration : Infinity;
      p.w = w || 0;
      p.h = h || 0;
      p.ready = 1;
      p.fire("durationchange");
      p.fire("loadedmetadata");
    }
    if (p.ready >= 1 && p.ready < 4 && w > 0) {
      p.ready = 4;
      p.fire("loadeddata");
      p.fire("canplay");
      p.fire("canplaythrough");
      if (!p.paused) p.fire("playing");
    }
    if ((Number.isFinite(duration) || live) && duration !== p.duration) p.duration = duration, p.fire("durationchange");
    p.live = live;
    if (w > 0 && (w !== p.w || h !== p.h)) p.w = w, p.h = h, p.fire("resize");
    p.cacheEnd = num(s["demuxer-cache-time"]) || 0; // (where what's buffered ends: a time, not a length)
    const t = num(s["time-pos"]);
    if (Number.isFinite(t) && !p.seeking) p.time = t;
    if (p.seeking && s.seeking !== "yes" && Number.isFinite(t)) {
      p.seeking = false;
      p.time = t;
      p.fire("seeked");
      p.fire("timeupdate");
    }
    const waiting = s["paused-for-cache"] === "yes";
    if (waiting !== p.waiting) {
      p.waiting = waiting;
      if (!p.paused) p.fire(waiting ? "waiting" : "playing");
    }
    if (s["eof-reached"] === "yes" && !p.ended && !p.paused && !p.el.hasAttribute("loop")) {
      p.ended = true;
      p.paused = true;
      p.fire("timeupdate");
      p.fire("pause");
      p.fire("ended");
    }
    if (!p.paused && Math.abs(p.time - p.lastTime) >= 0.2) p.lastTime = p.time, p.fire("timeupdate");
  }

  // The element given back to Chromium (a blob: it plays itself, a stream), mpv's player gone.
  function release(p, src = null, srcObject = undefined) {
    if (p.gone) return;
    p.gone = true;
    clearInterval(p.timer);
    mpv.destroy(p.id);
    live.delete(p);
    players.delete(p.el);
    for (const k of ["src", "currentSrc", "srcObject", "currentTime", "duration", "paused", "ended", "seeking", "readyState", "networkState", "error", "videoWidth", "videoHeight", "buffered", "seekable", "played", "volume", "muted", "playbackRate", "loop", "load"]) delete p.el[k];
    if (p.mse) p.el.style.setProperty("background-color", ...p.background);
    if (!p.mse || srcObject !== undefined) nativeSrcObject.set.call(p.el, srcObject ?? null);
    if (src) nativeSrc.set.call(p.el, src);
  }

  // What's buffered, as the element says: mpv's cache. (Its player's Media Source stand-ins: all
  // of it while mpv plays, so the player stops fetching what mpv fetches itself, however far ahead
  // it'd buffer; nothing ahead while mpv waits for the network, so it doesn't think playback
  // stuck and nudge it.)
  function buffered(p) {
    if (p.mse) return p.waiting || !(p.ready >= 1) ? [[0, p.time]] : [[0, Number.isFinite(p.duration) ? p.duration : p.time + 3600]];
    return p.cacheEnd > 0 ? [[0, Math.min(p.duration || Infinity, Math.max(p.time, p.cacheEnd))]] : [];
  }

  // A right-click on a video mpv plays (or a site's controls over it): its address to the context
  // menu (salir's: the app can offer to save it). Chromium's own doesn't know it: its source is a stream.
  addEventListener("contextmenu", (e) => {
    const at = (list) => list.map((n) => players.get(n)).find(Boolean);
    const p = at(e.composedPath?.() ?? []) ?? at(document.elementsFromPoint(e.clientX, e.clientY));
    if (p) mpv.note(p.url);
  }, true);

  // ---------------------------------------------------------------- stats

  // The video last right-clicked (any: mpv's or Chromium's own), for "Video stats" (salir: the
  // "salir-video-stats" event): its numbers over its top left corner, every half second.
  let lastVideo = null;
  addEventListener("contextmenu", (e) => {
    const isVideo = (n) => n instanceof HTMLVideoElement;
    lastVideo = (e.composedPath?.() ?? []).find(isVideo) ?? document.elementsFromPoint(e.clientX, e.clientY).find(isVideo) ?? lastVideo;
  }, true);
  const overlays = new Map(); // video -> {host, box, timer}
  addEventListener("salir-video-stats", () => {
    const v = lastVideo ?? document.querySelector("video");
    if (!v) return;
    const shown = overlays.get(v);
    if (shown) {
      clearInterval(shown.timer);
      shown.host.remove();
      return void overlays.delete(v);
    }
    const host = document.createElement("div");
    const root = host.attachShadow({ mode: "closed" });
    root.innerHTML = `<style>:host{all:initial}div{position:fixed;z-index:2147483647;pointer-events:none;padding:8px 10px;border-radius:6px;background:rgba(10,12,16,.82);color:#e6e7ea;font:11.5px/1.45 ui-monospace,"JetBrains Mono",monospace;white-space:pre;box-shadow:0 4px 18px rgba(0,0,0,.4)}b{color:#7fd18b;font-weight:600}</style><div></div>`;
    const box = root.querySelector("div");
    (document.body ?? document.documentElement).append(host);
    const draw = () => {
      if (!v.isConnected) return;
      const r = v.getBoundingClientRect();
      box.style.left = `${Math.max(4, r.left + 8)}px`;
      box.style.top = `${Math.max(4, r.top + 8)}px`;
      const p = players.get(v);
      const row = (k, val) => `${k.padEnd(10)}${val}\n`;
      let t = "";
      if (p) {
        const st = JSON.parse(mpv.stats(p.id) || "{}");
        const n = (k) => Number(st[k]);
        const kb = (bits) => (Number.isFinite(bits) && bits > 0 ? `${Math.round(bits / 1000)} kbit/s` : "–");
        t += row("Player", `<b>mpv</b>, drawn by ${st.renderer ?? "salir"}`);
        t += row("Video", `${st["video-codec"] ?? "?"}  ${st["video-params/w"] ?? "?"}×${st["video-params/h"] ?? "?"}  ${st["video-params/pixelformat"] ?? ""}`);
        t += row("Shown", `${v.clientWidth}×${v.clientHeight} on the page`);
        t += row("Decoder", st["hwdec-current"] && st["hwdec-current"] !== "no" ? `hardware (${st["hwdec-current"]})` : "software");
        t += row("FPS", `${st.shown_fps ?? "–"} shown, ${Number.isFinite(n("estimated-vf-fps")) ? n("estimated-vf-fps").toFixed(1) : "–"} decoded, ${st["container-fps"] ? Number(st["container-fps"]).toFixed(2) : "–"} the video's`);
        t += row("Dropped", `${st["frame-drop-count"] ?? 0} by mpv, ${st["decoder-frame-drop-count"] ?? 0} by the decoder, ${st["mistimed-frame-count"] ?? 0} mistimed`);
        // (salir's: a new frame later than the video's cadence allows: [seconds ago, ms].)
        const recent = (st.stutters ?? []).filter((e) => e[0] < 60);
        t += row("Stutters", `${recent.length} in the last minute${recent.length ? ", the latest:" : ""}`);
        for (const [ago, gap] of recent.slice(-4).reverse()) t += row("", `  ${ago.toFixed(0).padStart(3)} s ago  ${gap.toFixed(0).padStart(3)} ms`);
        t += row("Bitrate", `video ${kb(n("video-bitrate"))}, audio ${st["audio-codec-name"] ?? "?"} ${kb(n("audio-bitrate"))}`);
        t += row("Buffer", `${Number.isFinite(n("demuxer-cache-duration")) ? n("demuxer-cache-duration").toFixed(1) : "–"} s ahead, A/V ${Number.isFinite(n("avsync")) ? (n("avsync") * 1000).toFixed(0) : "–"} ms`);
        t += row("Source", `${st["file-format"] ?? "?"}  ${new URL(p.url).host}`);
      } else {
        const q = v.getVideoPlaybackQuality?.() ?? {};
        t += row("Player", "<b>Chromium</b>");
        t += row("Video", `${v.videoWidth}×${v.videoHeight}, shown ${v.clientWidth}×${v.clientHeight}`);
        t += row("Frames", `${q.totalVideoFrames ?? "–"} shown, ${q.droppedVideoFrames ?? 0} dropped`);
        const b = v.buffered;
        t += row("Buffer", `${b.length ? (b.end(b.length - 1) - v.currentTime).toFixed(1) : "0"} s ahead`);
        t += row("Source", (v.currentSrc || "").slice(0, 60));
      }
      t += row("Time", `${v.currentTime.toFixed(1)} / ${Number.isFinite(v.duration) ? v.duration.toFixed(1) : "live"} s${v.paused ? " (paused)" : ""}`);
      box.innerHTML = t.trimEnd();
    };
    draw();
    overlays.set(v, { host, timer: setInterval(draw, 500) });
  });

  addEventListener("pagehide", () => {
    for (const p of live) release(p);
  });
})();
