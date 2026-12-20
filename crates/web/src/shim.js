// fastframes seek shim. Installed before any page script runs; the Rust side
// supplies the configuration object ({vars, mode, network, base}) as the call
// argument.
//
// It virtualizes the clock (performance.now, Date.now and requestAnimationFrame
// timestamps follow the seek time), makes Math.random deterministic (seeded at
// load and reseeded from the time on every seek), guards the network APIs
// that request interception cannot see, exposes window.__ff and
// window.__timelines, and provides the internal ready/frame entry points the
// driver evaluates.
(function (cfg) {
  "use strict";
  if (window.__ffShim) return;

  var mode = cfg.mode;
  var seconds = 0;
  var counts = { raf: 0, timer: 0 };

  var origRaf = window.requestAnimationFrame.bind(window);
  var origSetTimeout = window.setTimeout.bind(window);
  var origSetInterval = window.setInterval.bind(window);

  // Clock. The page sees a virtual clock that is the seek time: `Date.now()`
  // and `new Date()` give 2000-01-01T00:00:00Z plus t, `performance.now()`
  // gives t in milliseconds. Frames are independent captures, so the clock
  // moves backwards when a render seeks backwards.
  var EPOCH_MS = 946684800000;
  var virtualNow = function () { return EPOCH_MS + seconds * 1000; };
  try {
    Object.defineProperty(window.performance, "now", {
      value: function now() { return seconds * 1000; }, configurable: true, writable: true
    });
  } catch (e) {}
  var OrigDate = window.Date;
  // `Date` with the virtual time for the no-argument forms; every argument
  // form, the statics (UTC, parse), the prototype and `instanceof` are the
  // original's.
  var VirtualDate = function Date(year, month, day, hours, minutes, seconds_, ms) {
    if (!new.target) return new OrigDate(virtualNow()).toString();
    var args = arguments.length === 0 ? [virtualNow()] : Array.prototype.slice.call(arguments);
    return Reflect.construct(OrigDate, args, new.target);
  };
  Object.setPrototypeOf(VirtualDate, OrigDate);
  VirtualDate.prototype = OrigDate.prototype;
  try {
    Object.defineProperty(OrigDate.prototype, "constructor", {
      value: VirtualDate, configurable: true, writable: true
    });
  } catch (e) {}
  VirtualDate.now = function now() { return virtualNow(); };
  OrigDate.now = VirtualDate.now;
  try {
    Object.defineProperty(window, "Date", { value: VirtualDate, configurable: true, writable: true });
  } catch (e) {}

  // Deterministic random numbers: Mulberry32 seeded with 0x5EED at load, and
  // reseeded from the seek time on every frame so a frame's pixels do not
  // depend on which frames the page captured before.
  var seed = 0x5eed >>> 0;
  function seedFor(t) {
    var us = Math.round(t * 1e6);
    var lo = us % 4294967296;
    var hi = Math.floor(us / 4294967296);
    return (0x5eed ^ Math.imul(lo | 0, 0x9e3779b1) ^ Math.imul(hi | 0, 0x85ebca6b)) >>> 0;
  }
  Math.random = function () {
    seed = (seed + 0x6d2b79f5) >>> 0;
    var t = seed;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };

  // Frame callbacks get the seek time; timers keep running but are counted.
  window.requestAnimationFrame = function (cb) {
    counts.raf++;
    return origRaf(function () { cb(seconds * 1000); });
  };
  window.setTimeout = function () {
    counts.timer++;
    return origSetTimeout.apply(window, arguments);
  };
  window.setInterval = function () {
    counts.timer++;
    return origSetInterval.apply(window, arguments);
  };

  // Network APIs that bypass request interception (WebSocket, WebTransport,
  // WebRTC) or that should be reported where they are called (EventSource,
  // sendBeacon). Without network access they refuse; with it they are
  // reported as used. Reports go to the driver through a DevTools binding.
  // The binding is taken now, before any page script runs, and removed from
  // the page's reach, so a page can neither silence nor forge reports.
  var reportBinding = window.__ffReport;
  try { delete window.__ffReport; } catch (e) {}
  function report(kind, url) {
    try {
      if (typeof reportBinding === "function") {
        reportBinding(JSON.stringify({ kind: kind, url: String(url) }));
      }
    } catch (e) {}
  }
  // The content security policy (sent with project files when the network is
  // off) refuses connections the guards below cannot see; report those.
  window.addEventListener("securitypolicyviolation", function (e) {
    if (e.effectiveDirective === "connect-src" || e.violatedDirective === "connect-src") {
      report("blocked", e.blockedURI);
    }
  }, true);
  function absolute(url) {
    try { return new URL(String(url), location.href).href; } catch (e) { return String(url); }
  }
  function inProject(url) {
    return typeof cfg.base === "string" && url.indexOf(cfg.base) === 0;
  }
  function guard(name, urlOf) {
    var Orig = window[name];
    if (typeof Orig !== "function") return;
    var Guarded = function () {
      if (!new.target) {
        throw new TypeError("Failed to construct '" + name +
          "': Please use the 'new' operator, this DOM object constructor cannot be called as a function.");
      }
      var url = urlOf(arguments);
      if (!inProject(url)) {
        if (!cfg.network) {
          report("blocked", url);
          throw new DOMException(
            name + " to " + url + " is blocked: network access is off", "SecurityError");
        }
        report("used", url);
      }
      return Reflect.construct(Orig, arguments, new.target);
    };
    // Statics (WebSocket.OPEN, EventSource.CONNECTING, ...) through the
    // prototype chain; `prototype.constructor` must not lead back to Orig.
    Object.setPrototypeOf(Guarded, Orig);
    try { Object.defineProperty(Guarded, "name", { value: name }); } catch (e) {}
    Guarded.prototype = Orig.prototype;
    try {
      Object.defineProperty(Orig.prototype, "constructor", {
        value: Guarded, configurable: true, writable: true
      });
    } catch (e) {}
    try {
      Object.defineProperty(window, name, { value: Guarded, configurable: true, writable: true });
    } catch (e) {}
  }
  var firstUrl = function (args) { return absolute(args[0]); };
  guard("WebSocket", firstUrl);
  guard("WebTransport", firstUrl);
  guard("EventSource", firstUrl);
  guard("RTCPeerConnection", function () { return "webrtc:RTCPeerConnection"; });
  guard("webkitRTCPeerConnection", function () { return "webrtc:RTCPeerConnection"; });
  if (window.navigator && typeof navigator.sendBeacon === "function") {
    var origBeacon = navigator.sendBeacon.bind(navigator);
    try {
      Object.defineProperty(navigator, "sendBeacon", {
        configurable: true, writable: true,
        value: function (url, data) {
          var u = absolute(url);
          if (!inProject(u)) {
            if (!cfg.network) { report("blocked", u); return false; }
            report("used", u);
          }
          return origBeacon(url, data);
        }
      });
    } catch (e) {}
  }

  window.__timelines = window.__timelines || {};
  window.__ff = { vars: cfg.vars };

  function uses(step) {
    if (step === "function") return mode === "auto" || mode === "function";
    if (step === "timelines") return mode === "auto" || mode === "timelines";
    if (step === "animations") return mode === "auto" || mode === "animations";
    return false;
  }

  function message(e) {
    if (e && typeof e === "object" && "message" in e) return String(e.message);
    return String(e);
  }

  function timelineValues() {
    var tl = window.__timelines || {};
    return Object.keys(tl).map(function (k) { return tl[k]; });
  }

  function loaded() {
    if (document.readyState === "complete") return Promise.resolve();
    return new Promise(function (r) {
      window.addEventListener("load", function () { r(); }, { once: true });
    });
  }

  function probe() {
    var ff = window.__ff || {};
    var timelines = timelineValues();
    var unregistered = 0;
    try {
      var g = window.gsap;
      if (g && g.globalTimeline && typeof g.globalTimeline.getChildren === "function") {
        var kids = g.globalTimeline.getChildren(false, true, true);
        for (var i = 0; i < kids.length; i++) {
          if (timelines.indexOf(kids[i]) < 0) unregistered++;
        }
      }
    } catch (e) {}
    return {
      has_ff_seek: typeof ff.seek === "function",
      timelines: timelines.length,
      animations: document.getAnimations ? document.getAnimations().length : 0,
      media: mediaElements().length,
      raf_calls: counts.raf,
      timer_calls: counts.timer,
      unregistered_tweens: unregistered
    };
  }

  // Resolves after two animation frames, so changes made now are rendered.
  function twoFrames() {
    return new Promise(function (r) { origRaf(function () { origRaf(function () { r(); }); }); });
  }

  // Pause every animation that still plays, then wait for those pauses to
  // settle: a pause takes effect at the next frame, and a time set while it
  // is pending would drift by the frame delay. An animation that was running
  // on the compositor also keeps showing the compositor's own paused time
  // until the main thread sends a different one, so freshly paused
  // animations are moved to `nudgeMs` for one frame first; the caller then
  // sets the real time, which differs from it.
  async function pauseAnimations(nudgeMs) {
    var anims = document.getAnimations();
    var fresh = [];
    for (var j = 0; j < anims.length; j++) {
      if (anims[j].playState !== "paused" || anims[j].pending) {
        anims[j].pause();
        fresh.push(anims[j]);
      }
    }
    if (fresh.length === 0) return anims;
    await Promise.all(fresh.map(function (a) { return a.ready.catch(function () {}); }));
    for (var k = 0; k < fresh.length; k++) fresh[k].currentTime = nudgeMs;
    await twoFrames();
    return anims;
  }

  async function ready(budgetMs) {
    await loaded();
    if (document.fonts && document.fonts.ready) await document.fonts.ready;
    var r = window.__ff && window.__ff.ready;
    if (r && typeof r.then === "function") await r;
    await prepareMedia(budgetMs);
    var g = window.gsap;
    if (g && g.globalTimeline && typeof g.globalTimeline.pause === "function") {
      g.globalTimeline.pause();
    }
    return probe();
  }

  function mediaElements() {
    return document.querySelectorAll("video[data-start], audio[data-start]");
  }

  // True when a media element can never seek: it failed or has no source.
  function mediaDead(el) {
    return !!el.error || el.networkState === 3; // NETWORK_NO_SOURCE
  }

  // Resolve on the first of `events` on `el` (capture phase, so errors of
  // <source> children count), removing every listener.
  function firstEvent(el, events) {
    return new Promise(function (resolve) {
      var done = function () {
        for (var i = 0; i < events.length; i++) el.removeEventListener(events[i], done, true);
        resolve();
      };
      for (var i = 0; i < events.length; i++) el.addEventListener(events[i], done, true);
    });
  }

  function sleep(ms) {
    return new Promise(function (r) { origSetTimeout(r, Math.max(0, ms)); });
  }

  // Make every timeline media element load its metadata (also with
  // preload="none"), waiting at most `budgetMs`. Elements that fail or never
  // load are skipped when seeking.
  async function prepareMedia(budgetMs) {
    var media = mediaElements();
    var waits = [];
    for (var i = 0; i < media.length; i++) {
      var el = media[i];
      if (el.readyState >= 1 || mediaDead(el)) continue;
      waits.push(firstEvent(el, ["loadedmetadata", "error", "emptied"]));
      // NETWORK_EMPTY or NETWORK_IDLE without metadata: nothing is loading.
      if (el.preload === "none" || el.networkState === 0 || el.networkState === 1) {
        el.preload = "auto";
        el.load();
      }
    }
    if (waits.length) await Promise.race([Promise.all(waits), sleep(budgetMs)]);
  }

  function seekMedia(el, t) {
    if (mediaDead(el) || el.readyState === 0) return Promise.resolve();
    var start = parseFloat(el.getAttribute("data-start"));
    if (!isFinite(start)) return Promise.resolve();
    var offset = parseFloat(el.getAttribute("data-media-start"));
    if (!isFinite(offset)) offset = 0;
    var target = Math.max(0, t - start + offset);
    try { el.pause(); } catch (e) {}
    if (el.currentTime === target && !el.seeking) {
      // Already there: only wait for the frame at this position to arrive.
      if (el.readyState >= 2) return Promise.resolve();
      return Promise.race([firstEvent(el, ["loadeddata", "error", "emptied"]), sleep(1000)]);
    }
    var settled = firstEvent(el, ["seeked", "error", "emptied"]);
    el.currentTime = target;
    // A seek starts synchronously; if none started, no `seeked` will come.
    if (!el.seeking) return Promise.resolve();
    return settled;
  }

  async function frame(t) {
    seconds = t;
    seed = seedFor(t);
    var ff = window.__ff || {};
    // 1. The page's own seek function.
    if (uses("function") && typeof ff.seek === "function") {
      try {
        await ff.seek(t);
      } catch (e) {
        throw new Error("window.__ff.seek(" + t + ") failed: " + message(e));
      }
    }
    // 2. Registered timelines.
    if (uses("timelines")) {
      var timelines = timelineValues();
      for (var i = 0; i < timelines.length; i++) {
        var tl = timelines[i];
        if (tl && typeof tl.pause === "function" && typeof tl.seek === "function") {
          tl.pause();
          tl.seek(t, false);
        }
      }
    }
    // 3. CSS animations and transitions, Web Animations.
    if (uses("animations") && document.getAnimations) {
      var anims = await pauseAnimations(t * 1000 + 1);
      for (var m = 0; m < anims.length; m++) {
        anims[m].currentTime = t * 1000;
      }
    }
    // 4. Media elements placed on the timeline.
    var media = mediaElements();
    var waits = [];
    for (var k = 0; k < media.length; k++) waits.push(seekMedia(media[k], t));
    await Promise.all(waits);
    // 6. Let style, layout and paint settle.
    await twoFrames();
    return true;
  }

  Object.defineProperty(window, "__ffShim", {
    value: Object.freeze({ ready: ready, frame: frame, probe: probe }),
    enumerable: false,
    configurable: false,
    writable: false
  });
})(__FF_CONFIG__);
