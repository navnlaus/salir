// In a web page before its own scripts (mpvvideo.rs): a <video> Chromium can't play (H.264,
// HLS's, HEVC: "not supported") played by mpv instead, in the same element. mpv's frames come
// to it as a generated video track; the element is made to answer as if Chromium played it
// (play, pause, currentTime, duration, volume..., its events), so the site's own player, its
// controls and CSS work as ever. Its native events (the generated track's) aren't the page's.
(() => {
  const mpv = globalThis.__salirMpv;
  delete globalThis.__salirMpv;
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
  const players = new WeakMap(); // element -> its player
  const live = new Set(); // (for unload)

  // What mpv plays that Chromium here doesn't: said to be playable, so players give it to the element.
  M.canPlayType = function (type) {
    const t = String(type).toLowerCase();
    if (/mpegurl|vnd\.apple/.test(t)) return "probably";
    if (/avc1|avc3|mp4a|hvc1|hev1|video\/mp4|video\/quicktime|video\/x-m4v|audio\/mp4|audio\/aac/.test(t)) return "probably";
    return native.canPlayType.call(this, type);
  };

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
    takeOver(el, url);
  };
  addEventListener("error", onError, true);
  const attachShadow = Element.prototype.attachShadow;
  Element.prototype.attachShadow = function (init) {
    const root = attachShadow.call(this, init);
    root.addEventListener("error", onError, true);
    for (const type of EVENTS) root.addEventListener(type, hideNative, true);
    return root;
  };

  // play() asked before Chromium gave up: answered once mpv has it.
  M.play = function () {
    const p = players.get(this);
    if (p) return p.play();
    return native.play.call(this).catch((err) => new Promise((resolve, reject) => {
      if (err?.name !== "NotSupportedError") return reject(err);
      this.__salirWantsPlay = true;
      setTimeout(() => (players.get(this)?.play().then(resolve, reject) ?? reject(err)), 400);
    }));
  };
  M.pause = function () {
    const p = players.get(this);
    return p ? p.pause() : native.pause.call(this);
  };

  const ranges = (list) => ({ length: list.length, start: (i) => list[i][0], end: (i) => list[i][1] });
  const num = (v) => (v === undefined || v === "" ? NaN : Number(v));

  function takeOver(el, url) {
    const id = mpv.create(url, location.href, navigator.userAgent);
    if (id < 0) return;
    const gen = new MediaStreamTrackGenerator({ kind: "video" });
    const writer = gen.writable.getWriter();
    const p = {
      id, url, el, time: 0, duration: NaN, paused: true, ended: false, volume: el.volume, muted: el.muted, rate: 1,
      w: 0, h: 0, ready: 0, seeking: false, cached: 0, firing: false, gone: false, waiting: false, lastTime: -1, lastState: 0,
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
    def("buffered", () => ranges(p.cached > 0 ? [[0, Math.min(p.duration || Infinity, p.time + p.cached)]] : []));
    def("seekable", () => ranges(Number.isFinite(p.duration) ? [[0, p.duration]] : []));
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
    nativeSrcObject.set.call(el, new MediaStream([gen]));
    // (The element itself muted, unseen: its track has no sound, mpv plays it; a muted element may
    // play without the user's say, so the frames show at once.)
    nativeMuted.set.call(el, true);
    native.play.call(el).catch(() => {});
    p.fire("loadstart");
    if (el.autoplay || el.__salirWantsPlay) p.play();

    const tick = () => {
      if (p.gone) return;
      if (!el.isConnected) {
        if ((p.detached ??= Date.now()) && Date.now() - p.detached > 5000) return release(p);
      } else p.detached = null;
      const r = el.getBoundingClientRect();
      const dpr = devicePixelRatio || 1;
      const f = mpv.frame(id, Math.round(Math.max(r.width, 160) * dpr), Math.round(Math.max(r.height, 90) * dpr));
      if (f) {
        try {
          writer.write(new VideoFrame(f.data, { format: "RGBX", codedWidth: f.w, codedHeight: f.h, timestamp: Math.round(performance.now() * 1000) })).catch(() => {});
        } catch { /* closed */ }
      }
      if (performance.now() - p.lastState > 100) update(p);
      requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
    // (A hidden tab gets no animation frames: its state still followed, slower.)
    p.timer = setInterval(() => document.hidden && !p.gone && update(p), 1000);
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
    const duration = num(s.duration), w = num(s.dwidth), h = num(s.dheight);
    if (s.loaded && p.ready === 0 && (Number.isFinite(duration) || w > 0)) {
      p.duration = Number.isFinite(duration) ? duration : Infinity;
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
    if (Number.isFinite(duration) && duration !== p.duration) p.duration = duration, p.fire("durationchange");
    if (w > 0 && (w !== p.w || h !== p.h)) p.w = w, p.h = h, p.fire("resize");
    p.cached = num(s["demuxer-cache-time"]) || 0;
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
    nativeSrcObject.set.call(p.el, srcObject ?? null);
    if (src) nativeSrc.set.call(p.el, src);
  }

  // A right-click on a video mpv plays (or a site's controls over it): its address to the context
  // menu (salir's: the app can offer to save it). Chromium's own doesn't know it: its source is a stream.
  addEventListener("contextmenu", (e) => {
    const at = (list) => list.map((n) => players.get(n)).find(Boolean);
    const p = at(e.composedPath?.() ?? []) ?? at(document.elementsFromPoint(e.clientX, e.clientY));
    if (p) mpv.note(p.url);
  }, true);

  addEventListener("pagehide", () => {
    for (const p of live) release(p);
  });
})();
