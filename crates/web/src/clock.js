// fastframes virtual clock. A function of a global object (a window or a
// worker's global scope) and a salt (0 for the top frame and workers, a
// number derived from the frame's place in the frame tree for iframes) that
// installs the virtual clock and deterministic random numbers there and
// returns a handle to move them: `clock.set(t)` sets the time to t seconds
// and reseeds `Math.random` from (t, salt).
//
// The global sees the seek time: `Date.now()`, `new Date()`, `Date()`, the
// argument-less `Intl.DateTimeFormat` methods and `Temporal.Now` give
// 2000-01-01T00:00:00Z plus t, `performance.now()` gives t in milliseconds
// and `performance.timeOrigin` is 2000-01-01T00:00:00Z.
// Frames are independent captures, so the clock moves backwards when a render
// seeks backwards.
(function (g, salt) {
  "use strict";
  salt = salt >>> 0;
  var EPOCH_MS = 946684800000;
  var state = { seconds: 0, seed: (0x5eed ^ salt) >>> 0 };
  // Whole milliseconds, like the real Date.now().
  var virtualNow = function () { return Math.floor(EPOCH_MS + state.seconds * 1000); };

  try {
    Object.defineProperty(g.performance, "now", {
      value: function now() { return state.seconds * 1000; }, configurable: true, writable: true
    });
    // So that timeOrigin + now() is the virtual Date.now().
    Object.defineProperty(g.performance, "timeOrigin", { value: EPOCH_MS, configurable: true });
  } catch (e) {}

  var OrigDate = g.Date;
  // `Date` with the virtual time for the no-argument forms; every argument
  // form, the statics (UTC, parse), the prototype and `instanceof` are the
  // original's.
  var VirtualDate = function Date(year, month, day, hours, minutes, seconds, ms) {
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
    Object.defineProperty(g, "Date", { value: VirtualDate, configurable: true, writable: true });
  } catch (e) {}

  // Intl.DateTimeFormat formats "now" when called without a date.
  var DTF = g.Intl && g.Intl.DateTimeFormat;
  if (typeof DTF === "function") {
    var proto = DTF.prototype;
    var formatDesc = Object.getOwnPropertyDescriptor(proto, "format");
    if (formatDesc && typeof formatDesc.get === "function") {
      var origGet = formatDesc.get;
      var bound = new WeakMap();
      try {
        Object.defineProperty(proto, "format", {
          configurable: true,
          enumerable: formatDesc.enumerable,
          get: function () {
            var f = origGet.call(this);
            var w = bound.get(this);
            if (!w) {
              w = function (date) { return f(date === undefined ? virtualNow() : date); };
              bound.set(this, w);
            }
            return w;
          }
        });
      } catch (e) {}
    }
    var origParts = proto.formatToParts;
    if (typeof origParts === "function") {
      try {
        Object.defineProperty(proto, "formatToParts", {
          configurable: true, writable: true,
          value: function formatToParts(date) {
            return origParts.call(this, date === undefined ? virtualNow() : date);
          }
        });
      } catch (e) {}
    }
  }

  // Temporal.Now, where the engine has it.
  var T = g.Temporal;
  if (T && T.Now && T.Instant) {
    var Now = T.Now;
    var instant = function instant() {
      return T.Instant.fromEpochMilliseconds(virtualNow());
    };
    var zoned = function zonedDateTimeISO(tz) {
      return instant().toZonedDateTimeISO(tz === undefined ? Now.timeZoneId() : tz);
    };
    var defs = {
      instant: instant,
      zonedDateTimeISO: zoned,
      plainDateTimeISO: function plainDateTimeISO(tz) { return zoned(tz).toPlainDateTime(); },
      plainDateISO: function plainDateISO(tz) { return zoned(tz).toPlainDate(); },
      plainTimeISO: function plainTimeISO(tz) { return zoned(tz).toPlainTime(); }
    };
    Object.keys(defs).forEach(function (k) {
      try {
        Object.defineProperty(Now, k, { value: defs[k], configurable: true, writable: true });
      } catch (e) {}
    });
  }

  // The machine is not the page's business: a fixed language list, number
  // of processors and memory size, the same in every page and worker
  // (time zone and locale are fixed by the driver).
  var fixed = {
    language: "en-US",
    languages: Object.freeze(["en-US"]),
    hardwareConcurrency: 4,
    deviceMemory: 8
  };
  var nav = g.navigator;
  if (nav) {
    Object.keys(fixed).forEach(function (k) {
      try {
        Object.defineProperty(nav, k, {
          configurable: true, enumerable: true,
          get: function () { return fixed[k]; }
        });
      } catch (e) {}
    });
  }

  // Deterministic random numbers: Mulberry32 seeded with 0x5EED at start, and
  // reseeded from the time by `set`, so a frame's pixels do not depend on
  // which frames were captured before.
  function seedFor(t) {
    var us = Math.round(t * 1e6);
    var lo = us % 4294967296;
    var hi = Math.floor(us / 4294967296);
    return (0x5eed ^ Math.imul(lo | 0, 0x9e3779b1) ^ Math.imul(hi | 0, 0x85ebca6b)) >>> 0;
  }
  g.Math.random = function random() {
    state.seed = (state.seed + 0x6d2b79f5) >>> 0;
    var t = state.seed;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };

  return {
    set: function (t) { state.seconds = t; state.seed = (seedFor(t) ^ salt) >>> 0; },
    seconds: function () { return state.seconds; }
  };
})
