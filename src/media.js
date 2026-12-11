// In a web page before its own scripts (media.rs): the videos it plays, found, for the app to
// offer to save. What a page plays, as it fetches it: an HLS playlist (a master: its variants, the
// best first; a media playlist no master names), a DASH manifest (an MPD), a whole media file
// (known by its type, or by its first bytes whatever it's named or typed: an MP4's "ftyp", a
// WebM's or Matroska's EBML; not a piece of one, asked for in ranges), and a <video>'s or
// <audio>'s own address. Each frame tells its own (found), as it changes; the page sees nothing
// of it. Also: a right-click's video's address for the context menu, where Chromium's has none
// (its source a Media Source: the page's playlist, then), and "Video stats".
(() => {
  const media = globalThis.__salirMedia;
  delete globalThis.__salirMedia;
  // (Replacements that say they're native: page.js's.)
  const nat = Function.prototype[Symbol.for("salir.native")] ?? ((f) => f);
  if (!media) return;

  // What's been found: address -> {url, kind: "hls" | "dash" | "file", variants?, type?, size?, at}.
  const found = new Map();
  const parts = new Set(); // (a master's variants' and renditions' playlists: not offered on their own)
  let timer = 0;
  const tell = () => {
    clearTimeout(timer);
    timer = setTimeout(() => {
      const items = [...found.values()].filter((i) => !parts.has(i.url));
      try {
        media.found(JSON.stringify(items));
      } catch { /* gone */ }
    }, 300);
  };
  const add = (item) => {
    if (found.has(item.url) && item.kind === "file") return;
    found.set(item.url, { ...found.get(item.url), ...item, at: Date.now() });
    if (found.size > 60) found.delete(found.keys().next().value);
    tell();
  };
  const abs = (u, base) => {
    try {
      return new URL(u, base).href;
    } catch {
      return null;
    }
  };

  // A playlist or a manifest, heard (its text).
  const heard = (url, text) => {
    if (typeof text !== "string" || !/^https?:/i.test(url)) return;
    if (/^\s*(<\?xml[^>]*>\s*)?<MPD[\s>]/.test(text)) return add({ url, kind: "dash" });
    if (!text.startsWith("#EXTM3U")) return;
    if (!text.includes("#EXT-X-STREAM-INF")) {
      // (A media playlist: a master's part, or one of its own.)
      if (/#EXT-X-(TARGETDURATION|MEDIA-SEQUENCE)/.test(text)) add({ url, kind: "hls" });
      return;
    }
    const lines = text.split(/\r?\n/), variants = [];
    lines.forEach((line, i) => {
      if (line.startsWith("#EXT-X-MEDIA:")) {
        const u = /URI="([^"]+)"/.exec(line)?.[1], part = u && abs(u, url);
        if (part) parts.add(part);
      }
      if (!line.startsWith("#EXT-X-STREAM-INF:")) return;
      const next = lines.slice(i + 1).find((l) => l.trim() && !l.startsWith("#"))?.trim();
      const u = next && abs(next, url);
      if (!u) return;
      parts.add(u);
      const [w, h] = (/RESOLUTION=(\d+)x(\d+)/.exec(line) ?? []).slice(1).map(Number);
      variants.push({ url: u, bandwidth: Number(/[:,]BANDWIDTH=(\d+)/.exec(line)?.[1] ?? 0), width: w || 0, height: h || 0 });
    });
    variants.sort((a, b) => b.height - a.height || b.bandwidth - a.bandwidth);
    add({ url, kind: "hls", variants });
  };

  // A whole media file: by its type, or its address's ending; not a piece (a range's, a segment's).
  const VIDEO_TYPE = /^(video\/(mp4|webm|x-matroska|quicktime|x-m4v|ogg)|audio\/(mpeg|ogg|flac|wav|x-wav|mp4))/i;
  const VIDEO_END = /\.(mp4|m4v|webm|mkv|mov|ogv|mp3|m4a|flac|ogg|opus)(\?|$)/i;
  const strip = (u) => u.replace(/([?&])(range|bytes)=[^&]*&?/i, "$1").replace(/[?&]$/, "");
  const piece = (url, status) => status === 206 || /[?&](range|bytes)=/i.test(url) || /\.(m4s|ts|aac)(\?|$)/i.test(url);
  const file = (url, type, size, status) => {
    if (!/^https?:/i.test(url ?? "") || piece(url, status)) return;
    if (VIDEO_TYPE.test(type ?? "") || VIDEO_END.test(url)) add({ url: strip(url), kind: "file", type: (type ?? "").split(";")[0], size: size || 0 });
  };
  // (Its first bytes: an MP4's box "ftyp", or EBML's 1A 45 DF A3: a media file named otherwise.)
  const sniff = (bytes) => (bytes.length >= 8 && bytes[4] === 0x66 && bytes[5] === 0x74 && bytes[6] === 0x79 && bytes[7] === 0x70) || (bytes.length >= 4 && bytes[0] === 0x1a && bytes[1] === 0x45 && bytes[2] === 0xdf && bytes[3] === 0xa3);
  const unknownType = (type) => !type || /octet-stream|binary|text\/plain|image\//i.test(type);

  const XHR = XMLHttpRequest.prototype, xhrOpen = XHR.open;
  const heardOf = new WeakSet(); // (listened to once: one opened again, for its next request, had a listener more each time)
  XHR.open = nat(function open(...args) {
    if (!heardOf.has(this)) heardOf.add(this), this.addEventListener("load", () => {
      try {
        const type = this.getResponseHeader("content-type") || "", size = Number(this.getResponseHeader("content-length") || 0);
        file(this.responseURL, type, size, this.status);
        if (this.responseType === "" || this.responseType === "text") heard(this.responseURL, this.responseText);
        else if (this.responseType === "arraybuffer" && unknownType(type) && this.status === 200 && !piece(this.responseURL, 200) && this.response?.byteLength > 1 << 16 && sniff(new Uint8Array(this.response, 0, 8))) {
          add({ url: this.responseURL, kind: "file", type: "", size: this.response.byteLength });
        }
      } catch { /* not readable */ }
    });
    return xhrOpen.apply(this, args);
  });
  // A response's text if it's a playlist's, read from a copy of it: a megabyte at most, and given up at
  // its first piece unless that begins as one does (`sure`: its type says it is one). Not all of whatever
  // it is (an event stream's, kept for as long as it lasted; a download's, read twice).
  async function playlistText(copy, sure) {
    const reader = copy.body.getReader(), pieces = [];
    let size = 0;
    try {
      for (;;) {
        const { value, done } = await reader.read();
        if (done) break;
        if (!pieces.length && !sure && !/^﻿?\s*(#EXTM3U|<\?xml|<MPD)/i.test(new TextDecoder().decode(value.subarray(0, 64)))) return null;
        pieces.push(value);
        if ((size += value.length) > 1 << 20) return null;
      }
    } finally {
      reader.cancel().catch(() => {});
    }
    const all = new Uint8Array(size);
    let at = 0;
    for (const piece of pieces) all.set(piece, at), (at += piece.length);
    return new TextDecoder().decode(all);
  }
  const nativeFetch = globalThis.fetch;
  globalThis.fetch = nat(function fetch(...args) {
    return nativeFetch.apply(this, args).then((res) => {
      try {
        const type = res.headers.get("content-type") || "", size = Number(res.headers.get("content-length") || 0);
        file(res.url, type, size, res.status);
        if (/mpegurl|dash\+xml|xml|text\/|octet-stream|^$/i.test(type) && !/video|audio|image|event-stream/i.test(type) && (!size || size < 1 << 20) && res.body) {
          playlistText(res.clone(), /mpegurl|dash\+xml/i.test(type)).then((t) => t && heard(res.url, t), () => {});
        } else if (unknownType(type) && res.status === 200 && !piece(res.url, 200) && size > 1 << 16 && res.body) {
          // (Its first bytes only, from a copy: the page's own reading untouched.)
          const reader = res.clone().body.getReader();
          reader.read().then(({ value }) => {
            reader.cancel().catch(() => {});
            if (value && sniff(value)) add({ url: res.url, kind: "file", type: "", size });
          }, () => {});
        }
      } catch { /* not readable */ }
      return res;
    });
  });

  // A <video>'s or <audio>'s own address, as it loads (not a Media Source's blob:).
  addEventListener("loadstart", (e) => {
    const el = e.target;
    if (!(el instanceof HTMLMediaElement)) return;
    const u = el.currentSrc || el.src;
    if (/^https?:/i.test(u ?? "")) file(u, el instanceof HTMLVideoElement ? "video/mp4" : "audio/mpeg", 0, 200);
  }, true);

  // A right-click on a video whose source is a Media Source (blob:): the page's playlist (its
  // newest master, manifest) as its address, for the context menu's Save video.
  addEventListener("contextmenu", (e) => {
    const isVideo = (n) => n instanceof HTMLVideoElement;
    const v = (e.composedPath?.() ?? []).find(isVideo) ?? document.elementsFromPoint(e.clientX, e.clientY).find(isVideo);
    lastVideo = v ?? lastVideo;
    if (!v || /^https?:/i.test(v.currentSrc || "")) return;
    const items = [...found.values()].filter((i) => i.kind !== "file" && !parts.has(i.url)).sort((a, b) => b.at - a.at);
    if (items[0]) media.note(items[0].url);
  }, true);

  // ---------------------------------------------------------------- stats

  // The video last right-clicked, for "Video stats" (salir: the "salir-video-stats" event): its
  // numbers over its top left corner, every half second.
  let lastVideo = null;
  const overlays = new Map(); // video -> {host, timer}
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
      if (!v.isConnected) {
        // (Its video gone from the page: the numbers with it, not drawn for nothing from then on.)
        clearInterval(overlays.get(v)?.timer);
        host.remove();
        return void overlays.delete(v);
      }
      const r = v.getBoundingClientRect();
      box.style.left = `${Math.max(4, r.left + 8)}px`;
      box.style.top = `${Math.max(4, r.top + 8)}px`;
      const row = (k, val) => `${k.padEnd(10)}${val}\n`;
      const q = v.getVideoPlaybackQuality?.() ?? {};
      let t = row("Player", "<b>Chromium</b>");
      t += row("Video", `${v.videoWidth}×${v.videoHeight}, shown ${v.clientWidth}×${v.clientHeight}`);
      t += row("Frames", `${q.totalVideoFrames ?? "–"} shown, ${q.droppedVideoFrames ?? 0} dropped`);
      const b = v.buffered;
      t += row("Buffer", `${b.length ? (b.end(b.length - 1) - v.currentTime).toFixed(1) : "0"} s ahead`);
      t += row("Source", (v.currentSrc || "").slice(0, 60));
      t += row("Time", `${v.currentTime.toFixed(1)} / ${Number.isFinite(v.duration) ? v.duration.toFixed(1) : "live"} s${v.paused ? " (paused)" : ""}`);
      box.innerHTML = t.trimEnd();
    };
    draw();
    overlays.set(v, { host, timer: setInterval(draw, 500) });
  });

  // ---------------------------------------------------------------- audible

  // Whether this frame makes a sound, as Chromium's tabs say (the app's tab shows a speaker): a
  // <video> or <audio> playing, not muted, its volume up, sound decoded in it (one with no sound
  // track isn't); any, in the page or not (new Audio()), seen as it plays; or Web Audio, a source
  // of its started and not ended, its context running. Told as it changes (media.audible: "1" or
  // ""), silence only once it's lasted a second and a half (a track's gap, the next one coming).
  const elements = new Set(); // WeakRefs of those seen playing
  const sources = new Set(); // Web Audio's started, not ended: WeakRefs (one never stopped, let go by its page, isn't kept)
  const contexts = new WeakSet(); // (those heard of: looked at again as they start, stop, close)
  let audible = false, quietSince = 0, ticking = 0;
  const sounds = (el) => !el.paused && !el.ended && !el.muted && el.volume > 0 && (el.webkitAudioDecodedByteCount ?? 1) > 0;
  const check = () => {
    let now = false, playing = false;
    for (const r of elements) {
      const el = r.deref();
      if (!el) elements.delete(r);
      else if (sounds(el)) now = true;
      else if (!el.paused && !el.ended) playing = true; // (its sound not decoded yet, or muted)
    }
    for (const r of sources) {
      const n = r.deref();
      if (!n || n.context.state === "closed") sources.delete(r);
      else if (n.context.state === "running") now = true;
    }
    if (now) quietSince = 0;
    else quietSince ||= performance.now();
    const tell = now || (audible && performance.now() - quietSince < 1500) ? audible || now : false;
    if (tell !== audible) {
      audible = tell;
      try {
        media.audible(audible ? "1" : "");
      } catch { /* gone */ }
    }
    // (Looked at again while anything might sound: its decoding starts a moment after playing.)
    clearTimeout(ticking);
    // (Not for sources in a context that isn't running: it says when it is, below.)
    if (now || playing || audible) ticking = setTimeout(check, 500);
  };
  const seen = new WeakSet();
  const watch = (el) => {
    if (!(el instanceof HTMLMediaElement)) return;
    if (!seen.has(el)) {
      seen.add(el);
      elements.add(new WeakRef(el));
      for (const t of ["playing", "pause", "ended", "volumechange", "emptied"]) el.addEventListener(t, check, { passive: true });
    }
    check();
  };
  const MP = HTMLMediaElement.prototype, play = MP.play;
  MP.play = nat(function play_() {
    watch(this);
    return play.apply(this, arguments);
  }, "play");
  addEventListener("playing", (e) => watch(e.target), { capture: true, passive: true }); // (autoplay)
  const SP = globalThis.AudioScheduledSourceNode?.prototype, start = SP?.start;
  if (start) {
    SP.start = nat(function start_() {
      const ref = new WeakRef(this), context = this.context;
      sources.add(ref);
      this.addEventListener("ended", () => (sources.delete(ref), check()), { once: true });
      if (!contexts.has(context)) contexts.add(context), context.addEventListener("statechange", check, { passive: true });
      queueMicrotask(check);
      return start.apply(this, arguments);
    }, "start");
  }
  addEventListener("pagehide", () => {
    if (audible) {
      audible = false;
      try {
        media.audible("");
      } catch { /* gone */ }
    }
  });
})();
