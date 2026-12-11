// A web view's volume (web.rs: the app's, a tab's), in a page and its frames: each <audio> and
// <video> played at the page's own volume times the tab's (`scale`, 0 to 1), and its Web Audio.
// The page sees its own (volume reads back as it set it). Put in each page as it starts
// (browser.rs: the scale its process was told), and run by salir in each frame as it starts
// loading and as the volume changes; a call again sets the scale.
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

    // Web Audio: what's connected to a context's speakers (its destination) connected through a
    // gain of salir's there instead, the tab's volume; a disconnect from them, from that. The page
    // sees its own: connect() returns what it was given, destination is the context's own. (Not an
    // OfflineAudioContext's: rendered, not heard.)
    const N = globalThis.AudioNode?.prototype, AD = globalThis.AudioDestinationNode;
    // (The gains, iterated as the scale changes: weakly held, as their contexts are. Held as they
    // were, each kept its context, which a gain names: none was ever let go.)
    const gains = new Set();
    const gainOf = new WeakMap();
    const through = (node, dest) => {
      if (!(dest instanceof AD) || (globalThis.OfflineAudioContext && dest.context instanceof OfflineAudioContext)) return dest;
      let g = gainOf.get(dest.context);
      if (!g) {
        g = new GainNode(dest.context, { gain: s });
        connect.call(g, dest);
        gainOf.set(dest.context, g);
        gains.add(new WeakRef(g));
      }
      return g;
    };
    const connect = N?.connect, disconnect = N?.disconnect;
    if (connect && AD) {
      N.connect = nat(function connect_(dest, ...rest) {
        const r = connect.call(this, through(this, dest), ...rest);
        return r === undefined ? r : dest;
      }, "connect");
      N.disconnect = nat(function disconnect_(...args) {
        if (args[0] instanceof AD) args[0] = gainOf.get(args[0].context) ?? args[0];
        return disconnect.apply(this, args);
      }, "disconnect");
    }
    Object.defineProperty(globalThis, K, {
      configurable: true,
      value: (v) => {
        s = Math.min(1, Math.max(0, Number(v) || 0));
        for (const el of document.querySelectorAll("audio, video")) put(el);
        for (const ref of gains) {
          const g = ref.deref();
          if (g) g.gain.value = s;
          else gains.delete(ref);
        }
      },
    });
  }
  globalThis[K](scale);
})
