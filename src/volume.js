// A web view's volume (web.rs: the app's, a tab's), in a page and its frames: each <audio> and
// <video> played at the page's own volume times the tab's (`scale`, 0 to 1). The page sees its own
// (volume reads back as it set it). Run by salir in each frame as it starts loading, and again as
// it changes, while it isn't 1; a call again sets the scale. (Video mpv plays, salir's video.js:
// the tab's volume applied by salir to mpv instead. Web Audio's: not scaled.)
((scale) => {
  const K = Symbol.for("salir.volume");
  if (!globalThis[K]) {
    const P = globalThis.HTMLMediaElement?.prototype, d = P && Object.getOwnPropertyDescriptor(P, "volume");
    if (!d) return;
    const nat = Function.prototype[Symbol.for("salir.native")] ?? ((f) => f);
    const own = new WeakMap(); // an element: the volume its page gave it
    let s = 1;
    const put = (el) => {
      if (!own.has(el)) own.set(el, d.get.call(el));
      d.set.call(el, own.get(el) * s);
    };
    Object.defineProperty(P, "volume", {
      configurable: true, enumerable: d.enumerable,
      get: nat(function () { return own.has(this) ? own.get(this) : d.get.call(this); }, "get volume"),
      set: nat(function (v) {
        d.set.call(this, v); // (its checks: a volume out of 0..1 refused, as ever)
        own.set(this, d.get.call(this));
        d.set.call(this, own.get(this) * s);
      }, "set volume"),
    });
    const play = P.play;
    P.play = nat(function play_() {
      put(this);
      return play.apply(this, arguments);
    }, "play");
    addEventListener("play", (e) => e.target instanceof HTMLMediaElement && put(e.target), true); // (autoplay's)
    Object.defineProperty(globalThis, K, {
      configurable: true,
      value: (v) => {
        s = Math.min(1, Math.max(0, Number(v) || 0));
        for (const el of document.querySelectorAll("audio, video")) put(el);
      },
    });
  }
  globalThis[K](scale);
})
