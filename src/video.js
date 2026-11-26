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
  const nativeRVFC = M.requestVideoFrameCallback;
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
    def("buffered", () => ranges(p.cacheEnd > 0 ? [[0, Math.min(p.duration || Infinity, Math.max(p.time, p.cacheEnd))]] : []));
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
    nativeSrcObject.set.call(el, new MediaStream([gen]));
    // (The element itself muted, unseen: its track has no sound, mpv plays it; a muted element may
    // play without the user's say, so the frames show at once.)
    nativeMuted.set.call(el, true);
    native.play.call(el).catch(() => {});
    p.fire("loadstart");
    if (el.autoplay || el.__salirWantsPlay) p.play();

    // Stutters: a new frame later than the video's cadence on this screen allows (60 fps on 100 Hz:
    // every 10 or 20 ms; 30, a frame held a refresh too long, is seen), each kept with what was behind:
    // the page (refreshes it missed), mpv (its frame late, or dropped), the hand-over (frames rendered
    // and never shown), Chromium's compositor (frames given and not presented).
    const hk = { last: 0, seq: 0, page: 0, drops: 0, lost: 0, misses: 0, list: [] };
    p.stutters = hk.list;
    const stutter = (now, f) => {
      const playing = !p.paused && !p.seeking && !p.waiting && p.ready >= 4;
      if (hk.last && playing && p.cf > 1) {
        const fd = 1000 / (p.cf * (p.rate || 1)), refresh = 1000 / (p.hz || 60), gap = now - hk.last;
        if (p.v?.last) hk.page = Math.max(hk.page, now - p.v.last); // (this refresh's own gap too)
        if (gap > fd + refresh * 1.2) {
          const why = [];
          if (hk.page > refresh * 1.5) why.push(`the page missed ${Math.round(hk.page / refresh) - 1} refresh${Math.round(hk.page / refresh) > 2 ? "es" : ""}`);
          if (f.gap > fd * 1.5) why.push(`mpv's frame ${f.gap.toFixed(0)} ms after its last`);
          if (f.seq - hk.seq > 1) why.push(`${f.seq - hk.seq - 1} rendered, never shown`);
          const drops = p.drops ?? 0;
          if (drops > hk.drops) why.push(`mpv dropped ${drops - hk.drops}`);
          const lost = (p.written ?? 0) - (p.presented ?? p.written ?? 0);
          if (lost - hk.lost > 1) why.push(`Chromium skipped ${lost - hk.lost - 1}`);
          hk.lost = lost;
          const e = { at: Date.now(), gap, why: why.join(", ") || "nothing behind that's measured" };
          hk.list.push(e);
          if (hk.list.length > 50) hk.list.shift();
          if (p.debug) console.log(`STUTTER ${gap.toFixed(0)} ms: ${e.why} (frame ${f.gap.toFixed(0)} ms after the last, ${f.age.toFixed(0)} ms waiting; page gap ${hk.page.toFixed(0)} ms, asked ${hk.misses} times for none; t=${p.time.toFixed(1)})`);
        }
      }
      hk.last = now, hk.seq = f.seq, hk.page = 0, hk.misses = 0, hk.drops = p.drops ?? 0;
    };
    // (Frames Chromium presented: its own count, the element's video frame callbacks.)
    const presented = (t, md) => {
      if (p.gone) return;
      p.presented = md.presentedFrames;
      nativeRVFC?.call(el, presented);
    };
    nativeRVFC?.call(el, presented);

    // Each screen refresh: the frame mpv rendered for the one before given to the element (a
    // refresh's pipeline, the same every time: no frame twice at one refresh, none missed), and mpv
    // told the screen refreshed (its display sync: the frame for this one rendered). True: a frame.
    const deliver = () => {
      if (p.gone) return false;
      const t0 = performance.now();
      const f = mpv.frame(id, p.maxW ?? 1920, p.maxH ?? 1080);
      if (!f) return false;
      p.fw = f.w;
      p.fh = f.h;
      p.written = (p.written ?? 0) + 1;
      stutter(t0, f);
      try {
        writer.write(new VideoFrame(f.data, { format: "RGBX", codedWidth: f.w, codedHeight: f.h, timestamp: Math.round(t0 * 1000), transfer: [f.data] })).catch(() => {});
      } catch { /* closed */ }
      const now = performance.now(), m = (p.m ??= { n: 0, cost: 0, maxCost: 0, last: 0, maxGap: 0, since: now });
      m.n++, (m.cost += now - t0), (m.maxCost = Math.max(m.maxCost, now - t0));
      if (m.last) (m.maxGap = Math.max(m.maxGap, now - m.last)), now - m.last > 25 && (m.late = (m.late ?? 0) + 1);
      m.last = now;
      return true;
    };
    // The screen's refreshes: how often (mpv told, for its display sync; the sound delayed the
    // pipeline's 1.5 refreshes), and those that repeated a frame (the stats overlay's). The screen's
    // rate from the usual time between them (their median), not their average: a page busy
    // (Twitch's, loading) misses refreshes, and mpv told a slower screen drops frames to fit it.
    const vsync = (now, fresh) => {
      const v = (p.v ??= { ticks: 0, repeats: 0, since: now, last: 0, intervals: 0, gaps: [] });
      if (v.last) v.intervals += now - v.last, v.ticks++, v.gaps.push(now - v.last), (hk.page = Math.max(hk.page, now - v.last));
      v.last = now;
      if (!fresh && !p.paused && !p.seeking && p.ready >= 4) v.repeats++;
      if (!fresh) hk.misses++;
      if (now - v.since >= 1000 && v.ticks) {
        const gaps = v.gaps.sort((a, b) => a - b), page = 1000 / (v.intervals / v.ticks);
        const hz = 1000 / gaps[gaps.length >> 1];
        // (The sound delayed as much as the picture: the page's 1.5 refreshes; and a video frame more
        // where it's rendered on the GPU, read back a frame late.)
        const st = JSON.parse(mpv.stats(id) || "{}");
        p.cf = Number(st["container-fps"]) || Number(st["estimated-vf-fps"]) || 0;
        const delay = 1.5 / hz + (st.gpu && Number(st["container-fps"]) > 1 ? 1 / Number(st["container-fps"]) : 0);
        if (!p.hz || Math.abs(hz - p.hz) > 0.5 || Math.abs(delay - (p.delay ?? 0)) > 0.002) {
          p.hz = hz;
          p.delay = delay;
          mpv.set(id, "display-fps-override", hz.toFixed(3));
          mpv.set(id, "audio-delay", delay.toFixed(4));
        }
        const m = p.m;
        p.fps = { fps: m ? m.n / ((now - m.since) / 1000) : 0, cost: m ? m.cost / Math.max(1, m.n) : 0, maxCost: m?.maxCost ?? 0, maxGap: m?.maxGap ?? 0, hz, page, repeats: v.repeats };
        p.m = null;
        p.v = { ticks: 0, repeats: 0, since: now, last: now, intervals: 0, gaps: [] };
      }
      mpv.vsync(id);
    };
    // Its state followed, and its size on screen (frames rendered no bigger).
    const tick = () => {
      if (p.gone) return;
      if (!el.isConnected) {
        if ((p.detached ??= Date.now()) && Date.now() - p.detached > 5000) return release(p);
      } else p.detached = null;
      const r = el.getBoundingClientRect();
      const dpr = devicePixelRatio || 1;
      p.maxW = Math.round(Math.max(r.width, 160) * dpr);
      p.maxH = Math.round(Math.max(r.height, 90) * dpr);
      vsync(performance.now(), deliver());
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
    p.drops = (num(s["frame-drop-count"]) || 0) + (num(s["decoder-frame-drop-count"]) || 0);
    p.debug = !!s.debug;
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
        t += row("Player", `<b>mpv</b> (${st.gpu ? "OpenGL" : "CPU"} renderer)`);
        t += row("Video", `${st["video-codec"] ?? "?"}  ${st["video-params/w"] ?? "?"}×${st["video-params/h"] ?? "?"}  ${st["video-params/pixelformat"] ?? ""}`);
        t += row("Shown", `${v.clientWidth}×${v.clientHeight} on the page, rendered at ${p.fw ?? "–"}×${p.fh ?? "–"}`);
        t += row("Decoder", st["hwdec-current"] && st["hwdec-current"] !== "no" ? `hardware (${st["hwdec-current"]})` : "software");
        t += row("FPS", `${p.fps ? p.fps.fps.toFixed(1) : "–"} shown, ${Number.isFinite(n("estimated-vf-fps")) ? n("estimated-vf-fps").toFixed(1) : "–"} decoded, ${st["container-fps"] ? Number(st["container-fps"]).toFixed(2) : "–"} the video's`);
        t += row("Dropped", `${st["frame-drop-count"] ?? 0} by mpv, ${st["decoder-frame-drop-count"] ?? 0} by the decoder, ${st.skipped ?? 0} not shown in time`);
        const cf = Number(st["container-fps"]) || 0;
        const expected = p.fps && cf ? Math.max(0, Math.round(p.fps.page - cf * (Number(st.speed) || 1))) : 0;
        t += row("Smooth", p.fps ? `${p.fps.repeats} refreshes repeated a frame in the last second (${expected} expected: ${cf ? cf.toFixed(2) : "?"} fps on ${p.fps.hz.toFixed(1)} Hz), ${st.skipped ?? 0} frames never shown` : "–");
        const recent = (p.stutters ?? []).filter((e) => Date.now() - e.at < 60000);
        t += row("Stutters", `${recent.length} in the last minute${recent.length ? ", the latest:" : ""}`);
        for (const e of recent.slice(-4).reverse()) t += row("", `  ${((Date.now() - e.at) / 1000).toFixed(0).padStart(3)} s ago  ${e.gap.toFixed(0).padStart(3)} ms  ${e.why}`);
        t += row("Page", `${p.fps ? p.fps.cost.toFixed(1) : "–"} ms a frame (max ${p.fps ? p.fps.maxCost.toFixed(1) : "–"}), the render thread's gaps up to ${Number(st.render_gap_ms || 0).toFixed(0)} ms`);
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
