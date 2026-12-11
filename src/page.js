// In every web page and frame before its own scripts (browser.rs), first of what salir puts there.
//
// Functions salir replaces say they're native, as the page's own would (a site's script checking
// what's been changed — protection, anti-ad-block — sees nothing changed): Function.prototype
// [Symbol.for("salir.native")](fn, name), for the scripts after this one (media.js).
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

  // ---------------------------------------------------------------- logins

  // A login submitted (a form with a password filled in: sent, Enter in it, its button clicked):
  // its username and password, to the app (__salirLogin: salir adds the frame's origin; the app
  // asks whether to keep them). A login field clicked (in the page's own frame): where it is,
  // below it (the app offers the logins it has). A username asked for on a page of its own first
  // (then the password: Google's), kept from then, in this page only.
  const tellLogin = globalThis.__salirLogin;
  delete globalThis.__salirLogin;
  if (tellLogin && /^https?:$/.test(location.protocol)) {
    const send = (m) => {
      try {
        tellLogin(JSON.stringify(m));
      } catch { /* gone */ }
    };
    const shown = (el) => el.getClientRects().length > 0;
    const userish = (el) => el instanceof HTMLInputElement && /^(text|email|tel|)$/.test(el.type) && shown(el);
    const named = (el) => /user|e-?mail|login|account|ident|phone/i.test(`${el.name} ${el.id} ${el.autocomplete} ${el.getAttribute("aria-label") ?? ""} ${el.placeholder}`);
    let username = "", last = "";
    const userBefore = (pw) => {
      const inputs = [...(pw.form ?? document).querySelectorAll("input")].filter((i) => userish(i) && i.value);
      const before = inputs.filter((i) => i.compareDocumentPosition(pw) & Node.DOCUMENT_POSITION_FOLLOWING);
      return (before.at(-1) ?? inputs[0])?.value ?? "";
    };
    const submitted = (root) => {
      const pw = [...(root?.querySelectorAll?.("input[type=password]") ?? [])].find((p) => shown(p) && p.value);
      if (!pw) {
        // (A username alone: its step's, kept for the password's.)
        const u = [...(root?.querySelectorAll?.("input") ?? [])].find((i) => userish(i) && i.value && named(i));
        if (u) username = u.value;
        return;
      }
      const m = { kind: "submit", username: userBefore(pw) || username, password: pw.value };
      const key = `${m.username}\n${m.password}`;
      if (key === last) return;
      last = key;
      send(m);
    };
    const formOf = (el) => el?.form ?? el?.closest?.("form") ?? document;
    addEventListener("submit", (e) => e.isTrusted && submitted(e.target), true); // (the user's: not one the page made up, a form of its own filling)
    addEventListener("keydown", (e) => e.isTrusted && e.key === "Enter" && e.target instanceof HTMLInputElement && submitted(formOf(e.target)), true);
    addEventListener("click", (e) => {
      const b = e.isTrusted && e.target.closest?.("button, input[type=submit], [role=button]");
      if (b) submitted(formOf(b));
    }, true);
    if (window.top === window) {
      addEventListener("click", (e) => {
        const el = e.target;
        if (!e.isTrusted || !(el instanceof HTMLInputElement)) return;
        const field = el.type === "password" || (userish(el) && (named(el) || !!formOf(el).querySelector?.("input[type=password]")));
        if (!field) return;
        const r = el.getBoundingClientRect();
        send({ kind: "field", x: r.left, y: r.bottom, width: r.width });
      }, true);
    }
  }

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

  // ---------------------------------------------------------------- the page's own copies

  // A page's own copy (its Copy button, its own right-click menu's: navigator.clipboard's
  // writeText and write, or a copy event it fills itself): Chromium's clipboard here isn't the
  // desktop's, so the text's told salir (__salirCopied: the app puts it there), as well.
  const tellCopied = globalThis.__salirCopied;
  delete globalThis.__salirCopied;
  if (tellCopied) {
    const told = (t) => {
      try {
        if (typeof t === "string" && t) tellCopied(t);
      } catch { /* gone */ }
    };
    // (navigator.clipboard's Clipboard isn't there yet as this runs: Chromium adds it after. Wrapped
    // as soon as it is: as the page loads, and at the latest as it's clicked or typed in, before
    // its own listeners hear of it.)
    let wrapped = false;
    const wrap = () => {
      const C = globalThis.Clipboard?.prototype;
      if (wrapped || !C?.writeText) return;
      wrapped = true;
      const writeText = C.writeText;
      C.writeText = native(function writeText_(t) {
        told(String(t));
        return writeText.call(this, t);
      }, "writeText");
      if (C.write) {
        const write = C.write;
        C.write = native(function write_(items) {
          try {
            const item = [...(items ?? [])].find((it) => it.types?.includes("text/plain"));
            item?.getType("text/plain").then((b) => b.text()).then(told, () => {});
          } catch { /* not items */ }
          return write.call(this, items);
        }, "write");
      }
    };
    wrap();
    for (const type of ["DOMContentLoaded", "pointerdown", "keydown", "click", "load"]) addEventListener(type, wrap, { capture: true, passive: true });
    queueMicrotask(wrap);
    setTimeout(wrap);
    // (A copy event the page fills: what it sets, while it's dispatched.)
    let copying = false, set = null;
    const D = DataTransfer.prototype, setData = D.setData;
    D.setData = native(function setData_(type, data) {
      if (copying && /^text(\/plain)?$/i.test(String(type))) set = String(data);
      return setData.call(this, type, data);
    }, "setData");
    addEventListener("copy", (e) => {
      if (!e.isTrusted) return; // (the user's copy: not an event the page made up)
      copying = true;
      set = null;
      setTimeout(() => {
        copying = false;
        told(set);
        set = null;
      });
    }, true);
  }
})();
