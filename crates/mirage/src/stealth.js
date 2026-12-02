// Mirage: injected at document start into every frame, before any page script.
//
// Sites learn that you left the tab (switched tab, minimised, alt-tabbed, moved the mouse out
// of the window) through the Page Visibility API, focus / blur events, pagehide / freeze,
// "exit intent" mouse events, the visibility-state performance entries and beacons fired
// on the way out. Every one of these channels is answered here as "the user is still here,
// looking at the page", so leaving a tab is never observable.
(() => {
  "use strict";
  const W = window, D = Document.prototype, N = Navigator.prototype;

  // A getter / method replacement that still reads as native code.
  const native = (orig, fn) => new Proxy(orig || function () {}, { apply: (_t, self, args) => fn.apply(self, args) });
  const getter = (proto, prop, value) => {
    const desc = Object.getOwnPropertyDescriptor(proto, prop);
    if (!desc || !desc.configurable) return;
    Object.defineProperty(proto, prop, { ...desc, get: native(desc.get, () => value) });
  };

  // --- 1. Page Visibility API: always visible --------------------------------------------
  getter(D, "hidden", false);
  getter(D, "webkitHidden", false);
  getter(D, "visibilityState", "visible");
  getter(D, "webkitVisibilityState", "visible");

  // --- 2. Focus: the document always has it -------------------------------------------------
  const realHasFocus = D.hasFocus;
  const hasFocus = () => { try { return realHasFocus.call(document); } catch (_) { return true; } };
  D.hasFocus = native(realHasFocus, () => true);

  // --- 3. Events that betray leaving: swallowed before any page listener sees them -----------
  // Our capture listeners on window are registered first, so stopImmediatePropagation()
  // stops the event for every later listener, on* handler and the target itself.
  const ALWAYS = ["visibilitychange", "webkitvisibilitychange", "pagehide", "freeze", "resume"];
  let returning = false;
  const swallow = (e) => { e.stopImmediatePropagation(); };
  const isWindowLevel = (t) => t === W || t === document || t === document.documentElement;

  for (const type of ALWAYS) W.addEventListener(type, swallow, true);

  // blur / focusout: window-level always; element-level only when the window lost focus
  // (an in-page focus move keeps the document focused, so forms keep working).
  for (const type of ["blur", "focusout"]) {
    W.addEventListener(type, (e) => {
      if (isWindowLevel(e.target) || !hasFocus()) swallow(e);
    }, true);
  }
  // focus / focusin: the window coming back, and the element refocused right after it.
  for (const type of ["focus", "focusin"]) {
    W.addEventListener(type, (e) => {
      if (isWindowLevel(e.target)) {
        returning = true;
        setTimeout(() => { returning = false; }, 0);
        swallow(e);
      } else if (returning) {
        swallow(e);
      }
    }, true);
  }
  // "Exit intent": the pointer leaving the window (relatedTarget null) or the document.
  for (const type of ["mouseout", "mouseleave", "pointerout", "pointerleave"]) {
    W.addEventListener(type, (e) => {
      if (e.relatedTarget === null && (isWindowLevel(e.target) || type.endsWith("out"))) swallow(e);
    }, true);
  }

  // --- 4. Performance timeline: hide "visibility-state" entries -----------------------------
  const VS = "visibility-state";
  const P = W.Performance && Performance.prototype;
  if (P) {
    for (const m of ["getEntries", "getEntriesByType", "getEntriesByName"]) {
      const orig = P[m];
      if (orig) P[m] = native(orig, function (...a) { return orig.apply(this, a).filter((x) => x.entryType !== VS); });
    }
  }
  const PO = W.PerformanceObserver;
  if (PO) {
    const observe = PO.prototype.observe;
    PO.prototype.observe = native(observe, function (opts = {}) {
      if (opts.type === VS) return;
      if (Array.isArray(opts.entryTypes)) {
        opts = { ...opts, entryTypes: opts.entryTypes.filter((t) => t !== VS) };
        if (!opts.entryTypes.length) return;
      }
      return observe.call(this, opts);
    });
    const types = Object.getOwnPropertyDescriptor(PO, "supportedEntryTypes");
    if (types && types.get && types.configurable) {
      Object.defineProperty(PO, "supportedEntryTypes", {
        ...types, get: native(types.get, function () { return Object.freeze(types.get.call(this).filter((t) => t !== VS)); }),
      });
    }
  }

  // --- 5. Exit beacons: accepted, never sent ------------------------------------------------
  if (N.sendBeacon) N.sendBeacon = native(N.sendBeacon, () => true);
})();
