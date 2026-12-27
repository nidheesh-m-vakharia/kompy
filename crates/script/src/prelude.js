// Kompy expression prelude: deterministic helpers available to every
// expression. No Math.random or Date: the same frame always gives the same
// value.
"use strict";
Math.random = function () {
  throw new Error("Math.random is not available: an expression must give the same value every time; use random(seed) or noise(time)");
};
globalThis.Date = function () {
  throw new Error("Date is not available in expressions; use time (seconds) or frame");
};

// Element-wise helper over numbers or arrays.
function __map2(a, b, f) {
  if (Array.isArray(a)) return a.map((x, i) => f(x, Array.isArray(b) ? b[i] : b));
  if (Array.isArray(b)) return b.map((y) => f(a, y));
  return f(a, b);
}

function clamp(x, lo, hi) {
  return __map2(x, 0, (v) => Math.min(Math.max(v, lo), hi));
}

function mix(a, b, t) {
  return __map2(a, b, (x, y) => x + (y - x) * t);
}
const lerp = mix;

// Integer hash -> [0, 1). Deterministic, platform independent.
function __hash(n) {
  n = (n | 0) ^ 0x9e3779b9;
  n = Math.imul(n ^ (n >>> 16), 0x85ebca6b);
  n = Math.imul(n ^ (n >>> 13), 0xc2b2ae35);
  n = n ^ (n >>> 16);
  return (n >>> 0) / 4294967296;
}

function __hash2(x, y, s) {
  return __hash(Math.imul(x | 0, 73856093) ^ Math.imul(y | 0, 19349663) ^ Math.imul(s | 0, 83492791));
}

// random(seed) in [0, 1); random(seed, max); random(seed, min, max).
function random(seed, a, b) {
  const r = __hash(Math.floor(seed * 1000003) ^ Math.floor(seed));
  if (a === undefined) return r;
  if (b === undefined) return r * a;
  return a + r * (b - a);
}

function __smooth(t) {
  return t * t * (3 - 2 * t);
}

// Smooth value noise in [-1, 1]: noise(x) or noise(x, y); optional seed.
function noise(x, y, seed) {
  y = y || 0;
  seed = seed || 0;
  const xi = Math.floor(x), yi = Math.floor(y);
  const fx = __smooth(x - xi), fy = __smooth(y - yi);
  const v00 = __hash2(xi, yi, seed), v10 = __hash2(xi + 1, yi, seed);
  const v01 = __hash2(xi, yi + 1, seed), v11 = __hash2(xi + 1, yi + 1, seed);
  const a = v00 + (v10 - v00) * fx, b = v01 + (v11 - v01) * fx;
  return (a + (b - a) * fy) * 2 - 1;
}

// Wiggle around `v`: `freq` wiggles per second, at most `amp` away (times
// the octave sum). Each component of an array wiggles independently.
function __wiggle(v, freq, amp, octaves, ampMult, t, seed) {
  octaves = Math.max(1, Math.min(10, Math.floor(octaves === undefined ? 1 : octaves)));
  ampMult = ampMult === undefined ? 0.5 : ampMult;
  const one = (base, c) => {
    let sum = 0, a = 1, f = 1;
    for (let o = 0; o < octaves; o++) {
      sum += noise(t * freq * f, c * 17.13 + o * 3.7, seed + o) * a;
      a *= ampMult;
      f *= 2;
    }
    return base + sum * amp;
  };
  return Array.isArray(v) ? v.map((x, c) => one(x, c)) : one(v, 0);
}

function __remap(args, curve) {
  // (t, tMin, tMax, a, b) or (t, a, b) with t in [0, 1].
  let t, tMin, tMax, a, b;
  if (args.length >= 5) [t, tMin, tMax, a, b] = args;
  else [t, a, b] = args, (tMin = 0), (tMax = 1);
  const u = tMax === tMin ? (t >= tMax ? 1 : 0) : Math.min(Math.max((t - tMin) / (tMax - tMin), 0), 1);
  return mix(a, b, curve(u));
}

function linear(...args) {
  return __remap(args, (u) => u);
}
function ease(...args) {
  return __remap(args, (u) => u * u * (3 - 2 * u));
}
function easeIn(...args) {
  return __remap(args, (u) => u * u * u);
}
function easeOut(...args) {
  return __remap(args, (u) => 1 - Math.pow(1 - u, 3));
}

// A spring settling from 0 to 1: overshoots, then rests. `freq` bounces per
// second, `decay` how fast it calms down.
function spring(t, freq, decay) {
  freq = freq === undefined ? 2 : freq;
  decay = decay === undefined ? 5 : decay;
  if (t <= 0) return 0;
  return 1 - Math.exp(-decay * t) * Math.cos(2 * Math.PI * freq * t);
}

// Triangle wave from 0 up to `length` and back, period 2 * length.
function pingpong(t, length) {
  if (length <= 0) return 0;
  const m = ((t % (2 * length)) + 2 * length) % (2 * length);
  return m <= length ? m : 2 * length - m;
}

// Builds the per-call helpers that read this expression's context.
function __bind(c) {
  const time = c.time;
  return {
    wiggle: (freq, amp, octaves, ampMult, t, seed) =>
      __wiggle(c.value, freq, amp, octaves, ampMult, t === undefined ? time : t, seed === undefined ? c.seed : seed),
    valueAtTime: (t) => __vat(c.id, c.param, t),
    param: (node, name, t) => __param(node, name, t === undefined ? time : t),
    loopCycle: () => {
      if (!(c.k1 > c.k0) || time <= c.k1) return c.value;
      return __vat(c.id, c.param, c.k0 + ((time - c.k0) % (c.k1 - c.k0)));
    },
    loopPingPong: () => {
      if (!(c.k1 > c.k0) || time <= c.k1) return c.value;
      return __vat(c.id, c.param, c.k0 + pingpong(time - c.k0, c.k1 - c.k0));
    },
    // value faded in and out. fade(inDur = 0.3, outDur = inDur) ramps at
    // the layer's own in and out points; fade(inStart, inDur, outEnd,
    // outDur) uses explicit times (seconds). A duration of 0 skips that ramp.
    fade: (...a) => {
      let inStart = c.self.inPoint, inDur = 0.3, outEnd = c.self.outPoint, outDur;
      if (a.length >= 4) [inStart, inDur, outEnd, outDur] = a;
      else {
        if (a.length >= 1) inDur = a[0];
        outDur = a.length >= 2 ? a[1] : inDur;
      }
      const up = inDur > 0 ? Math.min(Math.max((time - inStart) / inDur, 0), 1) : 1;
      const down = outDur > 0 ? Math.min(Math.max((outEnd - time) / outDur, 0), 1) : 1;
      return __map2(c.value, 0, (v) => v * up * down);
    },
    // value scaled by a spring from 0 that starts at `at` (default: the
    // layer's in point): for scale params (a number or [x, y]).
    popIn: (at, freq, decay) => {
      const s = spring(time - (at === undefined ? c.self.inPoint : at), freq === undefined ? 2.4 : freq, decay === undefined ? 6 : decay);
      return __map2(c.value, 0, (v) => v * s);
    },
    // value plus an offset `from` that eases out to nothing over `dur`
    // seconds from `at` (default: the layer's in point).
    slideIn: (from, at, dur) => {
      const t0 = at === undefined ? c.self.inPoint : at;
      const k = 1 - easeOut(time, t0, t0 + (dur === undefined ? 0.7 : dur), 0, 1);
      return __map2(c.value, from, (v, f) => v + f * k);
    },
    // value bobbing on a sine: `freq` times a second, `amp` pixels (on y
    // for a point; the value itself for a number).
    bob: (freq, amp) => {
      const d = Math.sin(2 * Math.PI * (freq === undefined ? 1 : freq) * time) * (amp === undefined ? 8 : amp);
      return Array.isArray(c.value) ? c.value.map((v, i) => (i === 1 ? v + d : v)) : c.value + d;
    },
  };
}
