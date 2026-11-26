// In every web page and frame (a web view's: web.rs), after page.js: web notifications, the app's.
// Chromium has none of its own here (CEF's windowless browsers show none, and ask nothing), so the
// page's Notification (and a service worker registration's showNotification, and
// permissions.query's answer for them) is salir's: permission asked of the app ({notificationAsk}:
// it asks the user), each decision kept by origin (the app's to keep: {notifications: {origin:
// bool}}); a notification shown by the app ({notification}: the desktop's), its click and close
// told back to the page ({notificationEvent}).
//
// __salirNotify, taken here and gone from the page's reach: decided() (JSON: origin -> bool, as
// this page started), send(op, json) to salir ("ask", "show", "close"). Answers and events come
// as window[Symbol.for("salir.notify")](what, ...).
(() => {
  const native = globalThis.__salirNotify;
  delete globalThis.__salirNotify;
  if (!native) return;
  const nat = Function.prototype[Symbol.for("salir.native")] ?? ((f) => f);
  const patched = new WeakSet(); // (functions of salir's here)
  const origin = location.origin;
  let decided = {};
  try {
    decided = JSON.parse(native.decided());
  } catch { /* none */ }
  const state = () => (decided[origin] === true ? "granted" : decided[origin] === false ? "denied" : "default");
  const waiting = []; // requestPermission's, till the answer
  const shown = new Map(); // id -> its Notification

  // (Configurable: a page's window object can be the one before's, the blank page it was made with,
  // this run there already; its definition then can't be made again, nor would this go on.)
  Object.defineProperty(globalThis, Symbol.for("salir.notify"), {
    configurable: true,
    value: (what, a, b) => {
      if (what === "decided") {
        // (A decision: this origin's, or another's.)
        if (b === null) delete decided[a];
        else decided[a] = b;
        if (a === origin) for (const resolve of waiting.splice(0)) resolve(state());
      } else if (what === "event") {
        const n = shown.get(a);
        if (!n) return;
        if (b === "close") shown.delete(a);
        n.dispatchEvent(new Event(b));
      }
    },
  });

  const absolute = (url) => {
    try {
      return url ? new URL(String(url), location.href).href : "";
    } catch {
      return "";
    }
  };
  const show = (title, options = {}) => {
    const id = crypto.randomUUID();
    native.send("show", JSON.stringify({
      id, origin, title: String(title ?? ""), body: String(options.body ?? ""), icon: absolute(options.icon || options.image),
      tag: String(options.tag ?? ""), silent: !!options.silent, requireInteraction: !!options.requireInteraction,
    }));
    return id;
  };

  class Notification extends EventTarget {
    #id = null;
    #options;
    constructor(title, options = {}) {
      super();
      if (!new.target) throw new TypeError("Failed to construct 'Notification': Please use the 'new' operator.");
      this.#options = { ...options, title: String(title) };
      for (const type of ["click", "close", "show", "error"]) {
        let handler = null;
        Object.defineProperty(this, "on" + type, {
          get: () => handler,
          set: (fn) => {
            if (handler) this.removeEventListener(type, handler);
            handler = typeof fn === "function" ? fn : null;
            if (handler) this.addEventListener(type, handler);
          },
        });
      }
      queueMicrotask(() => {
        if (state() !== "granted") return this.dispatchEvent(new Event("error"));
        this.#id = show(title, options);
        shown.set(this.#id, this);
        this.dispatchEvent(new Event("show"));
      });
    }
    close() {
      if (this.#id) native.send("close", JSON.stringify({ id: this.#id }));
    }
    get title() { return this.#options.title; }
    get body() { return String(this.#options.body ?? ""); }
    get icon() { return absolute(this.#options.icon); }
    get tag() { return String(this.#options.tag ?? ""); }
    get data() { return this.#options.data ?? null; }
    get silent() { return !!this.#options.silent; }
    get requireInteraction() { return !!this.#options.requireInteraction; }
    get dir() { return this.#options.dir ?? "auto"; }
    get lang() { return this.#options.lang ?? ""; }
    get badge() { return absolute(this.#options.badge); }
    get image() { return absolute(this.#options.image); }
    get renotify() { return !!this.#options.renotify; }
    get timestamp() { return this.#options.timestamp ?? Date.now(); }
    get vibrate() { return []; }
    get actions() { return []; }
    static get permission() { return state(); }
    static get maxActions() { return 2; }
    static requestPermission(callback) {
      const answer = state() !== "default" ? Promise.resolve(state()) : new Promise((resolve) => {
        waiting.push(resolve);
        native.send("ask", JSON.stringify({ origin }));
      });
      if (typeof callback === "function") answer.then(callback);
      return answer;
    }
  }
  nat(Notification, "Notification");
  for (const k of ["close"]) nat(Notification.prototype[k], k);
  nat(Object.getOwnPropertyDescriptor(Notification, "permission").get, "get permission");
  nat(Notification.requestPermission, "requestPermission");

  // Put in place now, and again once the document's first element is there: Chromium puts some of
  // its interfaces in (Notification, ServiceWorkerRegistration...) after a page's context is made,
  // and so after this; its own ones then. (The first element's: before any script of the page's.)
  const install = () => {
    if (globalThis.Notification !== Notification) Object.defineProperty(globalThis, "Notification", { value: Notification, writable: true, configurable: true, enumerable: false });
    patch();
  };
  new MutationObserver((_, o) => (o.disconnect(), install())).observe(document, { childList: true, subtree: true });
  queueMicrotask(install);

  function patch() {
  // A service worker's registration's (a site's push notifications, shown from its page): the same.
  const SWR = globalThis.ServiceWorkerRegistration?.prototype;
  if (SWR && !patched.has(SWR.showNotification)) {
    SWR.showNotification = nat(function showNotification(title, options = {}) {
      if (state() !== "granted") return Promise.reject(new TypeError("No notification permission has been granted for this origin."));
      show(title, options);
      return Promise.resolve();
    });
    SWR.getNotifications = nat(function getNotifications() {
      return Promise.resolve([]);
    });
    patched.add(SWR.showNotification);
  }

  // permissions.query({name: "notifications"}), as Notification.permission says ("default": "prompt").
  const perms = globalThis.Permissions?.prototype, query = perms?.query;
  if (query && !patched.has(query)) {
    perms.query = nat(function query_(desc) {
      if (desc?.name !== "notifications" && desc?.name !== "push") return query.call(this, desc);
      const s = state();
      const status = Object.assign(new EventTarget(), { name: desc.name, state: s === "default" ? "prompt" : s, onchange: null });
      return Promise.resolve(status);
    }, "query");
    patched.add(perms.query);
  }
  }
  install();
})();
