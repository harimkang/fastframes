// fastframes seek shim. Installed before any page script runs; the Rust side
// supplies the configuration object ({vars, mode, network, base}) as the call
// argument.
//
// It virtualizes the clock (performance.now, Date, Intl and Temporal "now",
// requestAnimationFrame timestamps follow the seek time), makes Math.random
// deterministic (seeded at load and reseeded from the time on every seek),
// guards the network APIs that request interception cannot see, refuses
// shared and service workers, exposes window.__ff and window.__timelines, and
// provides the internal ready/frame entry points the driver evaluates.
(function (cfg) {
  "use strict";
  if (window.__ffShim) return;

  var mode = cfg.mode;
  var counts = { raf: 0, timer: 0 };

  var origRaf = window.requestAnimationFrame.bind(window);
  var origSetTimeout = window.setTimeout.bind(window);
  var origSetInterval = window.setInterval.bind(window);
  var origFetch = window.fetch ? window.fetch.bind(window) : null;
  var OrigImage = window.Image;
  var origSetAttribute = Element.prototype.setAttribute;

  // This frame's place in the frame tree ("" for the top frame, "0.2" for
  // the third frame of the first frame), read through window proxies, which
  // also works across origins. It salts Math.random, so two frames do not
  // draw the same numbers.
  function framePath() {
    var path = [];
    try {
      var w = window;
      while (w.parent && w.parent !== w) {
        var parent = w.parent, i = 0, n = parent.frames.length;
        while (i < n && parent.frames[i] !== w) i++;
        path.unshift(i);
        w = parent;
      }
    } catch (e) {}
    return path.join(".");
  }
  function saltOf(text) {
    if (text === "") return 0;
    var h = 0x811c9dc5;
    for (var i = 0; i < text.length; i++) {
      h = Math.imul(h ^ text.charCodeAt(i), 0x01000193) >>> 0;
    }
    return h;
  }

  // The virtual clock and deterministic Math.random (see clock.js); the time
  // is the seek time, 0 until the first frame. The driver sets it in every
  // frame and worker before each seek; the top frame's `frame` sets it too.
  var clock = (__FF_CLOCK__)(window, saltOf(framePath()));

  // Frame callbacks get the seek time; timers keep running but are counted.
  window.requestAnimationFrame = function (cb) {
    counts.raf++;
    return origRaf(function () { cb(clock.seconds() * 1000); });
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
  function report(kind, url, reason) {
    try {
      if (typeof reportBinding === "function") {
        var r = { kind: kind, url: String(url) };
        if (reason !== undefined) r.reason = String(reason);
        reportBinding(JSON.stringify(r));
      }
    } catch (e) {}
  }
  // The content security policy (sent with project files when the network is
  // off) refuses connections, scripts and workers from elsewhere, also where
  // the guards below cannot see; report those. With the network allowed
  // there is no such policy, and a page's own policy is its business.
  if (!cfg.network) {
    window.addEventListener("securitypolicyviolation", function (e) {
      var d = String(e.effectiveDirective || e.violatedDirective || "");
      // Only refused URLs: `eval`, `inline` and the like are not requests.
      var uri = String(e.blockedURI || "");
      if (/^(connect-src|script-src|worker-src)/.test(d) && /^(https?|wss?):\/\//i.test(uri)) {
        report("blocked", uri);
      }
    }, true);
  }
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
    // Statics (WebSocket.OPEN, RTCPeerConnection.generateCertificate, ...)
    // are copied. Nothing may lead back to Orig: not the guard's own
    // prototype (`Object.getPrototypeOf(Guarded)` would be a working
    // constructor) and not `prototype.constructor`.
    Object.getOwnPropertyNames(Orig).forEach(function (k) {
      if (k === "prototype" || k === "length" || k === "name" || k === "arguments" || k === "caller") return;
      try { Object.defineProperty(Guarded, k, Object.getOwnPropertyDescriptor(Orig, k)); } catch (e) {}
    });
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

  // Whether this frame ever made an observer: their callbacks run after a
  // rendering update and may change what the next one draws, so a frame
  // that has any gets a second settling round (see `settle`). Wrapped by a
  // Proxy, so `instanceof`, statics and subclasses work as before.
  var observedHere = false;
  var OwnMutationObserver = window.MutationObserver;
  ["IntersectionObserver", "ResizeObserver", "MutationObserver",
   "PerformanceObserver", "ReportingObserver"].forEach(function (name) {
    var Orig = window[name];
    if (typeof Orig !== "function") return;
    var Counted = new Proxy(Orig, {
      construct: function (target, args, newTarget) {
        observedHere = true;
        return Reflect.construct(target, args, newTarget === Counted ? target : newTarget);
      }
    });
    try {
      Object.defineProperty(window, name, { value: Counted, configurable: true, writable: true });
    } catch (e) { observedHere = true; }
  });
  // Web fonts that started loading during the current seek.
  var fontsLoadedInSeek = false;
  if (document.fonts && typeof document.fonts.addEventListener === "function") {
    document.fonts.addEventListener("loading", function () { fontsLoadedInSeek = true; });
  }

  // Whether this frame, or any frame inside it, may still change after the
  // first rendering round: it made an observer, has lazily loaded content
  // (whose loading starts from an intersection), or has a frame whose state
  // cannot be read (another origin, or a document the shim is not in).
  // When unsure: yes.
  function observed() {
    if (observedHere) return true;
    try {
      if (document.querySelector("[loading=lazy], [loading=LAZY], [loading=Lazy]")) return true;
    } catch (e) { return true; }
    var n;
    try { n = window.frames.length; } catch (e) { return true; }
    for (var i = 0; i < n; i++) {
      try {
        var other = window.frames[i].__ffShim;
        if (!other || typeof other.observed !== "function" || other.observed()) return true;
      } catch (e) {
        return true;
      }
    }
    return false;
  }

  // Shared and service workers outlive a frame and cannot be made
  // deterministic, so HTML layers do not support them, with or without
  // network access: constructing a SharedWorker throws and registering a
  // service worker rejects, with a NotSupportedError, and both are reported.
  function unsupported(api) {
    report("unsupported", api);
    return new DOMException(
      api + " is not supported in fastframes HTML layers", "NotSupportedError");
  }
  if (typeof window.SharedWorker === "function") {
    var OrigShared = window.SharedWorker;
    var Refused = function SharedWorker() { throw unsupported("SharedWorker"); };
    Refused.prototype = OrigShared.prototype;
    try {
      Object.defineProperty(OrigShared.prototype, "constructor", {
        value: Refused, configurable: true, writable: true
      });
    } catch (e) {}
    try {
      Object.defineProperty(window, "SharedWorker", { value: Refused, configurable: true, writable: true });
    } catch (e) {}
  }
  if (typeof window.ServiceWorkerContainer === "function") {
    try {
      Object.defineProperty(ServiceWorkerContainer.prototype, "register", {
        configurable: true, writable: true,
        value: function register() { return Promise.reject(unsupported("ServiceWorker")); }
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
      animations: document.getAnimations ? timeAnimations().length : 0,
      media: mediaElements().length,
      clips: mode === "function" ? 0 : timedClips().length,
      raf_calls: counts.raf,
      timer_calls: counts.timer,
      unregistered_tweens: unregistered
    };
  }

  // Resolves after two animation frames, so changes made now are rendered.
  function twoFrames() {
    return new Promise(function (r) { origRaf(function () { origRaf(function () { r(); }); }); });
  }

  // Resolves at the next animation frame.
  function oneFrame() {
    return new Promise(function (r) { origRaf(function () { r(); }); });
  }

  // Pause every animation that still plays, then wait for those pauses to
  // settle: a pause takes effect at the next frame, and a time set while it
  // is pending would drift by the frame delay. An animation that was running
  // on the compositor also keeps showing the compositor's own paused time
  // until the main thread sends a different one, so freshly paused
  // animations are moved to `nudgeMs` for one frame first; the caller then
  // sets the real time, which differs from it.
  // The animations that run on time: those of the document's timeline (or
  // of none). Scroll- and view-driven animations follow the page's
  // scrolling, which its own seek sets; they are left alone.
  function timeAnimations() {
    var all = document.getAnimations();
    var out = [];
    for (var i = 0; i < all.length; i++) {
      var tl = all[i].timeline;
      if (!tl || (typeof DocumentTimeline === "function" && tl instanceof DocumentTimeline)) {
        out.push(all[i]);
      }
    }
    return out;
  }

  async function pauseAnimations(nudgeMs, frames) {
    var anims = timeAnimations();
    var fresh = [];
    for (var j = 0; j < anims.length; j++) {
      if (anims[j].playState !== "paused" || anims[j].pending) {
        anims[j].pause();
        fresh.push(anims[j]);
      }
    }
    if (fresh.length === 0) return anims;
    await Promise.all(fresh.map(function (a) { return a.ready.catch(function () {}); }));
    for (var k = 0; k < fresh.length; k++) {
      try { fresh[k].currentTime = nudgeMs; } catch (e) {}
    }
    await frames();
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

  // Every media element follows the frame time: one with `data-start` from
  // that time on, one without from the start.
  function mediaElements() {
    return document.querySelectorAll("video, audio");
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
    var start = el.hasAttribute("data-start") ? parseFloat(el.getAttribute("data-start")) : 0;
    if (!isFinite(start)) return Promise.resolve();
    var offset = parseFloat(el.getAttribute("data-media-start"));
    if (!isFinite(offset)) offset = 0;
    // A tenth of a millisecond past the time: a picture's timestamp, in the
    // file's own units and shifted by its start offset, can round to just
    // after the time it belongs to, and a seek to exactly that time would
    // show the picture before it.
    var target = Math.max(0, t - start + offset) + 1e-4;
    // A looping element wraps around, as it would while playing.
    if (el.loop && isFinite(el.duration) && el.duration > 0) target = target % el.duration;
    try { el.pause(); } catch (e) {}
    // Seeks even when already at the target: a seek makes the element hand
    // the picture at that position to the compositor again, which the first
    // frame of a page needs (a paused video may not have shown any yet).
    var settled = firstEvent(el, ["seeked", "error", "emptied"]);
    el.currentTime = target;
    // A seek starts synchronously; if none started, no `seeked` will come.
    if (!el.seeking) return Promise.resolve();
    return settled;
  }

  // Where a media element is in its own time at frame time `t`: from
  // `data-start` (or the start) on, plus `data-media-start`; a looping
  // element wraps around `duration`. NaN when its `data-start` is unusable.
  function mediaTime(el, t, duration) {
    var start = el.hasAttribute("data-start") ? parseFloat(el.getAttribute("data-start")) : 0;
    if (!isFinite(start)) return NaN;
    var offset = parseFloat(el.getAttribute("data-media-start"));
    if (!isFinite(offset)) offset = 0;
    var at = Math.max(0, t - start + offset);
    if (el.loop && isFinite(duration) && duration > 0) at = at % duration;
    return at;
  }

  // Video pictures decoded outside the browser (`cfg.video.mode` "decoded").
  //
  // Such an element is never sought or played. For every frame the shim
  // loads the picture shown at the element's time from the project server
  // and makes it the element's poster, which the element draws itself, as
  // it would draw its own picture: with its `object-fit` and
  // `object-position`, inside its content box, and with everything else
  // about the element (layout, border radius, transforms, filters, opacity,
  // stacking, clipping by ancestors) as it is. A poster is drawn only until
  // the element has played or been sought, so an element that already was
  // (autoplay, or a script) is loaded again first, and `play()` and
  // `fastSeek()` do nothing on it from then on. Its `currentTime` reads the
  // element's time at the frame, it stays paused, and each frame fires
  // `seeking`, `seeked` and `timeupdate` as a seek would; `duration`,
  // `videoWidth`, `videoHeight` and `readyState` are the element's own.
  //
  // Picture `i` is shown from `i / fps` seconds of the clip (the provider's
  // numbering, the same as the native video layer's), so the picture at
  // time `s` is `floor(s * fps)`, with a microsecond of slack for times that
  // are picture starts in floating point.
  //
  // An element whose clip the server cannot serve (no source, a `blob:` or
  // `data:` URL or a media stream, a file outside the project and not
  // mapped, a file FFmpeg cannot read) is sought as before and reported
  // once per reason.
  var videoCfg = cfg.video || { mode: "element" };
  var videoStates = new WeakMap();
  var videoReported = {};
  // Elements that played or were sought by the page: they show no poster.
  var videoMoved = new WeakSet();
  if (videoCfg.mode === "decoded") {
    var markMoved = function (e) {
      if (e.isTrusted && e.target && e.target.tagName === "VIDEO") videoMoved.add(e.target);
    };
    window.addEventListener("play", markMoved, true);
    window.addEventListener("seeking", markMoved, true);
    var proto = window.HTMLMediaElement && HTMLMediaElement.prototype;
    var wrapInert = function (name, result) {
      var orig = proto && proto[name];
      if (typeof orig !== "function") return;
      proto[name] = function () {
        var st = videoStates.get(this);
        if (st && st.decoded) return result();
        return orig.apply(this, arguments);
      };
    };
    wrapInert("play", function () { return Promise.resolve(); });
    wrapInert("fastSeek", function () { return undefined; });
  }

  function describeVideo(el, url) {
    var d = "<video";
    if (el.id) d += ' id="' + el.id + '"';
    else if (el.className && typeof el.className === "string") d += ' class="' + el.className + '"';
    return d + ">" + (url ? " (" + url + ")" : "");
  }

  function reportVideo(el, url, reason) {
    var key = describeVideo(el, url) + "\u0000" + reason;
    if (videoReported[key]) return;
    videoReported[key] = true;
    report("video", describeVideo(el, url), reason);
  }

  function videoSource(el) {
    if (el.srcObject) return { url: "", why: "it plays a media stream (srcObject)" };
    var url = el.currentSrc || el.src || "";
    if (!url) return { url: "", why: "it has no source" };
    var lower = url.slice(0, 5).toLowerCase();
    if (lower === "blob:") return { url: url, why: "its source is a blob: URL (a MediaSource or a made-up file)" };
    if (lower === "data:") return { url: url, why: "its source is a data: URL" };
    return { url: url, why: null };
  }

  // The element's state for its current source, decided once per source.
  async function videoState(el) {
    var src = videoSource(el);
    var st = videoStates.get(el);
    if (st && st.url === src.url && st.srcObject === el.srcObject) return st;
    st = { url: src.url, srcObject: el.srcObject, decoded: false, info: null, index: -1, img: null, time: 0, next: null };
    videoStates.set(el, st);
    var why = src.why;
    if (!why && videoCfg.mode === "report") why = videoCfg.reason || "its pictures cannot be decoded outside the browser";
    if (!why) {
      try {
        var res = await origFetch(videoCfg.endpoint + "info?src=" + encodeURIComponent(src.url));
        var info = await res.json();
        if (info && info.ok) st.info = info;
        else why = (info && info.reason) || "the clip could not be described";
      } catch (e) {
        why = "the clip could not be described (" + message(e) + ")";
      }
    }
    if (!st.info) {
      reportVideo(el, src.url, why);
      return st;
    }
    st.decoded = true;
    if (videoMoved.has(el) || !el.paused) {
      // Back to the state that shows the poster: loaded again, and paused
      // at once, which also cancels autoplay.
      videoMoved.delete(el);
      var loaded = firstEvent(el, ["loadeddata", "error"]);
      try { el.load(); el.pause(); } catch (e) {}
      await Promise.race([loaded, sleep(2000)]);
    }
    try {
      Object.defineProperty(el, "currentTime", {
        configurable: true,
        get: function () { return st.time; },
        set: function (v) { st.time = Number(v); }
      });
    } catch (e) {}
    return st;
  }

  async function placeMedia(el, t, next) {
    if (videoCfg.mode !== "element" && el.tagName === "VIDEO" && !mediaDead(el)) {
      var st = await videoState(el);
      if (st.decoded) return showPicture(el, st, t, next);
    }
    return seekMedia(el, t);
  }

  async function showPicture(el, st, t, next) {
    try { el.pause(); } catch (e) {}
    var info = st.info;
    var at = mediaTime(el, t, info.duration);
    if (!isFinite(at)) return;
    var index = pictureIndex(info, at);
    if (index !== st.index) {
      var load = st.next && st.next.index === index ? st.next : loadPicture(st, index);
      st.next = null;
      var img = await load.done;
      if (!img) throw new Error("the picture " + index + " of " + st.url + " could not be loaded");
      st.img = img;
      st.index = index;
    }
    st.time = at;
    // The poster comes from the image just decoded, which the document
    // already holds under the same URL.
    if (el.getAttribute("poster") !== st.img.src) origSetAttribute.call(el, "poster", st.img.src);
    // Load the picture of this tab's next frame while this one is captured.
    if (typeof next === "number" && isFinite(next)) {
      var nextAt = mediaTime(el, next, info.duration);
      var nextIndex = isFinite(nextAt) ? pictureIndex(info, nextAt) : index;
      if (nextIndex !== index) st.next = loadPicture(st, nextIndex);
    }
    var events = ["seeking", "seeked", "timeupdate"];
    for (var i = 0; i < events.length; i++) {
      try { el.dispatchEvent(new Event(events[i])); } catch (e) {}
    }
  }

  // The picture shown at `at` seconds of the clip: the last one that starts
  // at or before it.
  function pictureIndex(info, at) {
    return Math.max(0, Math.floor(at * info.fps_num / info.fps_den + 1e-6));
  }

  // Starts loading and decoding picture `index`; `done` resolves to the
  // image, or null when it cannot be loaded. Each element loads into two
  // images in turn, the one it does not show: a picture is let go as soon
  // as the next but one is loaded, not when the page's garbage is
  // collected, so a tab holds a few pictures at most.
  function loadPicture(st, index) {
    if (!st.images) st.images = [new OrigImage(), new OrigImage()];
    var img = st.images[0] === st.img ? st.images[1] : st.images[0];
    img.src = videoCfg.endpoint + "frame?src=" + encodeURIComponent(st.url) + "&i=" + index;
    return {
      index: index,
      done: img.decode().then(function () { return img; }, function () { return null; })
    };
  }

  // Elements with a `data-start` inside a `[data-composition-id]` root
  // (other than the root itself) are visible only in
  // [data-start, data-start + data-duration); a missing, unreadable or
  // non-positive duration leaves them visible to the end. Both are read as
  // plain decimal numbers, like `import-html` reads them: "2s" or
  // "intro + 0.5" are no timing at all (the element is left alone). Not done
  // with seek "function", where the page's own seek is in charge. Hidden elements get an
  // attribute matched by an `!important` rule in an adopted style sheet, so
  // the page's own inline styles (a GSAP `autoAlpha`, say) are never
  // overwritten and come back unchanged when the clip is shown again.
  var hiddenAttr = "data-ff-hidden";
  var hideSheetAdded = false;
  function addHideSheet() {
    if (hideSheetAdded) return;
    hideSheetAdded = true;
    var rule = "[" + hiddenAttr + "]{visibility:hidden!important}";
    try {
      var sheet = new CSSStyleSheet();
      sheet.replaceSync(rule);
      document.adoptedStyleSheets = document.adoptedStyleSheets.concat([sheet]);
    } catch (e) {
      var style = document.createElement("style");
      style.textContent = rule;
      (document.head || document.documentElement).appendChild(style);
    }
  }
  // While a frame of the top document is sought, its content is hidden
  // (opacity 0 on the root, from a style sheet of the shim's own) for one
  // drawn frame, and shown again before it settles. Chrome redraws only what it finds
  // changed since the last drawn frame and ignores very small transform
  // changes (it keeps the last drawn pixels until they add up), so without
  // this a frame would look slightly different after its neighbour than
  // after a jump. Content that reappears is always drawn anew.
  var veilSheet = null;
  function setVeil(on) {
    var root = document.documentElement;
    var before = on || !root ? null : root.getAnimations ? root.getAnimations() : null;
    try {
      if (!veilSheet) veilSheet = new CSSStyleSheet();
      if (document.adoptedStyleSheets.indexOf(veilSheet) < 0) {
        document.adoptedStyleSheets = document.adoptedStyleSheets.concat([veilSheet]);
      }
      veilSheet.replaceSync(on ? ":root{opacity:0!important;transition:none!important}" : "");
    } catch (e) {
      return;
    }
    if (before) {
      // A transition of the root's opacity that showing it again started is
      // not the page's: drop it.
      getComputedStyle(root).opacity;
      var after = root.getAnimations();
      for (var i = 0; i < after.length; i++) {
        var a = after[i];
        if (before.indexOf(a) < 0 && a.transitionProperty === "opacity") {
          try { a.cancel(); } catch (e) {}
        }
      }
    }
  }
  var plainNumber = /^\s*[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?\s*$/;
  function seconds(el, name) {
    var raw = el.getAttribute(name);
    if (raw === null || !plainNumber.test(raw)) return NaN;
    var v = Number(raw);
    return isFinite(v) ? v : NaN;
  }
  function timedClips() {
    var out = [];
    var seen = new Set();
    var roots = document.querySelectorAll("[data-composition-id]");
    for (var r = 0; r < roots.length; r++) {
      var clips = roots[r].querySelectorAll("[data-start]");
      for (var c = 0; c < clips.length; c++) {
        var el = clips[c];
        // The top-level root is never hidden; nested roots are clips of
        // their host composition.
        if (el.hasAttribute("data-composition-id") && !el.parentElement.closest("[data-composition-id]")) continue;
        if (!seen.has(el) && isFinite(seconds(el, "data-start"))) {
          seen.add(el);
          out.push(el);
        }
      }
    }
    return out;
  }
  function clipVisibility(t) {
    if (mode === "function") return;
    var clips = timedClips();
    for (var c = 0; c < clips.length; c++) {
      var el = clips[c];
      var start = seconds(el, "data-start");
      var dur = seconds(el, "data-duration");
      var shown = t >= start && (!(dur > 0) || t < start + dur);
      if (shown) {
        if (el.hasAttribute(hiddenAttr)) el.removeAttribute(hiddenAttr);
      } else if (!el.hasAttribute(hiddenAttr)) {
        addHideSheet();
        el.setAttribute(hiddenAttr, "");
      }
    }
  }

  // Sets this frame's clock to `t` at once (the driver runs it in every new
  // document, so a frame created during a seek starts at the frame time).
  function setTime(t) {
    clock.set(t);
    return true;
  }

  // Two rendered frames, at most 200 ms: a hidden or throttled iframe may
  // render none.
  function twoFramesBounded() {
    return Promise.race([twoFrames(), sleep(200)]);
  }

  // The seek of a frame other than the top one: the same steps, but its
  // media may not have loaded yet (the page's `ready` covers only the top
  // frame) and its rendering may be throttled.
  async function subFrame(t) {
    await prepareMedia(500);
    return frame(t, true);
  }

  // `next`, when given, is the time of the frame this tab captures after
  // this one: decoded video pictures for it start loading meanwhile.
  async function frame(t, sub, next) {
    var frames = sub ? twoFramesBounded : twoFrames;
    fontsLoadedInSeek = false;
    if (!sub) setVeil(true);
    clock.set(t);
    var ff = window.__ff || {};
    // 1. The page's own seek function.
    if (uses("function") && typeof ff.seek === "function") {
      try {
        await ff.seek(t);
      } catch (e) {
        throw new Error("window.__ff.seek(" + t + ") failed: " + message(e));
      }
    }
    // 2. Registered timelines, each from its start: a library may render
    // only what changed since its last seek (GSAP's 3D or 2D choice for a
    // transform depends on which tweens rendered last), so a seek from the
    // previous frame's time could leave other styles than one from far away.
    if (uses("timelines")) {
      var timelines = timelineValues();
      for (var i = 0; i < timelines.length; i++) {
        var tl = timelines[i];
        if (tl && typeof tl.pause === "function" && typeof tl.seek === "function") {
          tl.pause();
          tl.seek(0, false);
          tl.seek(t, false);
        }
      }
    }
    // 3. CSS animations and transitions, Web Animations.
    if (uses("animations") && document.getAnimations) {
      var anims = await pauseAnimations(t * 1000 + 1, frames);
      for (var m = 0; m < anims.length; m++) {
        try { anims[m].currentTime = t * 1000; } catch (e) {}
      }
    }
    // 4. Media elements placed on the timeline.
    var media = mediaElements();
    var waits = [];
    for (var k = 0; k < media.length; k++) waits.push(placeMedia(media[k], t, next));
    await Promise.all(waits);
    // 5. Clip visibility of HTML compositions.
    clipVisibility(t);
    // 6. Let style, layout and paint settle, loading the web fonts this
    // frame uses for the first time (a font starts loading when layout
    // first needs it), and give observers (intersection, resize, mutation)
    // a task and a frame to apply what they saw, when there are any.
    // The veil comes off at the start of the frame after the hidden one,
    // so the settling frames draw the content anew, video pictures
    // included. That frame is the first of the two settling ones.
    if (!sub) {
      try {
        await frames();
      } finally {
        setVeil(false);
      }
    }
    await settle(frames, sub ? frames : oneFrame);
    return true;
  }

  // Lets style, layout and paint settle (see step 6 of `frame`).
  //
  // The second round (a task, then two more frames) lets observers apply
  // what they saw in the first and is skipped when nothing needs it: no
  // observer was ever made in the frame or the frames inside it, no web
  // font loaded during the seek, the document did not change during the
  // first round, and every frame inside it can be checked.
  //
  // `first` waits for the first round (by default `frames`): after the
  // veil, the frame it came off in has already begun.
  async function settle(frames, first) {
    frames = frames || twoFrames;
    // Whether the page changes its document by itself while the first round
    // runs (work it queued in the seek, a scheduler of its own): then it
    // gets the second round too.
    var changed = false;
    var watch = null;
    try {
      watch = new OwnMutationObserver(function () { changed = true; });
      watch.observe(document, {
        subtree: true, childList: true, attributes: true, characterData: true
      });
    } catch (e) { changed = true; }
    await (first || frames)();
    for (var f = 0; f < 10 && document.fonts && document.fonts.status === "loading"; f++) {
      fontsLoadedInSeek = true;
      await document.fonts.ready;
      await frames();
    }
    if (watch) {
      if (watch.takeRecords().length) changed = true;
      watch.disconnect();
    }
    if (changed || fontsLoadedInSeek || observed()) {
      await sleep(0);
      await frames();
    }
    return true;
  }

  Object.defineProperty(window, "__ffShim", {
    value: Object.freeze({
      ready: ready, frame: frame, subFrame: subFrame, settle: settle, probe: probe, setTime: setTime,
      observed: observed
    }),
    enumerable: false,
    configurable: false,
    writable: false
  });
})(__FF_CONFIG__);
