// In every web page and frame before its own scripts (browser.rs), first of what salir puts there.
//
// Functions salir replaces say they're native, as the page's own would (a site's script checking
// what's been changed — protection, anti-ad-block — sees nothing changed): Function.prototype
// [Symbol.for("salir.native")](fn, name), for the scripts after this one (video.js).
//
// Popunders: an ad opened in a new tab or window at the page's first clicks, by a script listening
// for any click on the whole page (window, document, body). A tab or window opened while such a
// listener runs (window.open, or a link with a target clicked by script) isn't opened; salir's
// told (__salirPopupBlocked: the app can offer it). One opened by a link the user clicked, or by a
// listener on the element clicked (a button's, a share link's), is.
(() => {
  const report = globalThis.__salirPopupBlocked;
  delete globalThis.__salirPopupBlocked;

  // ---------------------------------------------------------------- native-looking replacements
  const F = Function.prototype, toString = F.toString, names = new WeakMap();
  const native = (fn, name = fn.name) => {
    names.set(fn, name);
    try {
      Object.defineProperty(fn, "name", { value: name.replace(/^set /, ""), configurable: true });
    } catch { /* kept */ }
    return fn;
  };
  F.toString = native(function toString_() {
    return names.has(this) ? `function ${names.get(this)}() { [native code] }` : toString.call(this);
  }, "toString");
  Object.defineProperty(F, Symbol.for("salir.native"), { value: native, configurable: true });

  // ---------------------------------------------------------------- popunders
  const GESTURES = new Set(["click", "mousedown", "mouseup", "pointerdown", "pointerup", "touchstart", "touchend", "auxclick"]);
  const wide = (t) => t === window || t === document || (t != null && (t === document.documentElement || t === document.body));
  let inWide = 0; // (a listener on the whole page running)
  const wrapped = new WeakMap(); // a listener -> it, counted
  const wrap = (fn) => {
    if (typeof fn !== "function" && typeof fn?.handleEvent !== "function") return fn;
    let w = wrapped.get(fn);
    if (!w) {
      w = function (e) {
        inWide++;
        try {
          return typeof fn === "function" ? fn.call(this, e) : fn.handleEvent(e);
        } finally {
          inWide--;
        }
      };
      wrapped.set(fn, w);
    }
    return w;
  };
  const ET = EventTarget.prototype, add = ET.addEventListener, remove = ET.removeEventListener;
  ET.addEventListener = native(function addEventListener(type, fn, options) {
    return add.call(this, type, GESTURES.has(type) && wide(this) ? wrap(fn) : fn, options);
  });
  ET.removeEventListener = native(function removeEventListener(type, fn, options) {
    return remove.call(this, type, GESTURES.has(type) && wide(this) && wrapped.has(fn) ? wrapped.get(fn) : fn, options);
  });
  // (And as onclick..., set on the window, the document, the body.)
  for (const type of GESTURES) {
    for (const o of [window, Document.prototype, HTMLElement.prototype]) {
      const d = Object.getOwnPropertyDescriptor(o, "on" + type);
      if (!d?.set || !d.configurable) continue;
      Object.defineProperty(o, "on" + type, {
        ...d,
        set: native(function (fn) {
          d.set.call(this, wide(this) ? wrap(fn) : fn);
        }, `set on${type}`),
      });
    }
  }
  const blocked = (url) => {
    try {
      report?.(String(new URL(String(url ?? ""), location.href).href));
    } catch {
      report?.("");
    }
  };
  const open = window.open;
  window.open = native(function open_(url, ...rest) {
    if (inWide) return blocked(url), null;
    return open.call(this, url, ...rest);
  }, "open");
  // A link with a target (a new tab, a window) clicked by such a listener.
  const opens = (el) => el instanceof HTMLAnchorElement && el.target && !/^_(self|top|parent)$/i.test(el.target);
  const click = HTMLElement.prototype.click;
  HTMLElement.prototype.click = native(function click_() {
    if (inWide && opens(this)) return blocked(this.href);
    return click.call(this);
  }, "click");
  const dispatch = ET.dispatchEvent;
  ET.dispatchEvent = native(function dispatchEvent(e) {
    if (inWide && opens(this) && e?.type === "click") return blocked(this.href), false;
    return dispatch.call(this, e);
  });
})();
