// fastframes seek shim. Installed before any page script runs; the Rust side
// appends the configuration object ({vars, mode}) as the call argument.
//
// It virtualizes the clock (performance.now, Date.now and requestAnimationFrame
// timestamps follow the seek time), seeds Math.random, exposes window.__ff and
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

  // Clock.
  var nowMs = function () { return seconds * 1000; };
  try {
    Object.defineProperty(window.performance, "now", {
      value: nowMs, configurable: true, writable: true
    });
  } catch (e) {}
  Date.now = function () { return 946684800000 + seconds * 1000; };

  // Deterministic random numbers: Mulberry32 seeded with 0x5EED.
  var seed = 0x5eed >>> 0;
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
      media: document.querySelectorAll("video[data-start], audio[data-start]").length,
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

  async function ready() {
    await loaded();
    if (document.fonts && document.fonts.ready) await document.fonts.ready;
    var r = window.__ff && window.__ff.ready;
    if (r && typeof r.then === "function") await r;
    var g = window.gsap;
    if (g && g.globalTimeline && typeof g.globalTimeline.pause === "function") {
      g.globalTimeline.pause();
    }
    return probe();
  }

  function seekMedia(el, t) {
    var start = parseFloat(el.getAttribute("data-start"));
    if (!isFinite(start)) return Promise.resolve();
    var offset = parseFloat(el.getAttribute("data-media-start"));
    if (!isFinite(offset)) offset = 0;
    var target = Math.max(0, t - start + offset);
    return new Promise(function (resolve) {
      el.addEventListener("seeked", function () { resolve(); }, { once: true });
      try { el.pause(); } catch (e) {}
      el.currentTime = target;
    });
  }

  async function frame(t) {
    seconds = t;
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
    var media = document.querySelectorAll("video[data-start], audio[data-start]");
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
