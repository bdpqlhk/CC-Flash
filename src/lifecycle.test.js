import test from "node:test";
import assert from "node:assert/strict";
import { createLifecycle } from "./app/createLifecycle.js";

function target() {
  const listeners = new Map();
  return {
    listeners,
    addEventListener(type, fn) { listeners.set(type, fn); },
    removeEventListener(type, fn) { if (listeners.get(type) === fn) listeners.delete(type); },
  };
}

test("listeners and cleanups run once, in reverse order", () => {
  let unmount;
  const calls = [];
  const el = target();
  const lifecycle = createLifecycle({ onUnmounted: fn => { unmount = fn; } });
  lifecycle.addListener(el, "change", () => calls.push("change"));
  lifecycle.addCleanup(() => calls.push("first"));
  lifecycle.addCleanup(() => calls.push("second"));
  assert.equal(el.listeners.size, 1);
  unmount();
  unmount();
  assert.equal(el.listeners.size, 0);
  assert.deepEqual(calls, ["second", "first"]);
});

test("legacy MediaQueryList addListener is paired with removeListener", () => {
  let unmount;
  let added = 0, removed = 0;
  const mq = {
    addListener(fn) { added++; assert.equal(typeof fn, "function"); },
    removeListener() { removed++; },
  };
  const lifecycle = createLifecycle({ onUnmounted: fn => { unmount = fn; } });
  lifecycle.addListener(mq, "change", () => {});
  unmount();
  assert.equal(added, 1);
  assert.equal(removed, 1);
});

test("tracked timers are cleared and late cleanups execute immediately", () => {
  let unmount;
  const cleared = [];
  let nextId = 1;
  const lifecycle = createLifecycle({
    onUnmounted: fn => { unmount = fn; },
    setTimer: () => nextId++,
    clearTimer: id => cleared.push(id),
  });
  const id = lifecycle.setTimeout(() => {}, 10);
  unmount();
  assert.deepEqual(cleared, [id]);
  const late = [];
  lifecycle.addCleanup(() => late.push("late"));
  assert.deepEqual(late, ["late"]);
});

test("cleanup errors are reported without blocking other resources", () => {
  let unmount;
  const errors = [];
  const after = [];
  const lifecycle = createLifecycle({
    onUnmounted: fn => { unmount = fn; },
    onError: e => errors.push(e),
  });
  lifecycle.addCleanup(() => after.push("still-runs"));
  lifecycle.addCleanup(() => { throw new Error("boom"); });
  unmount();
  assert.deepEqual(after, ["still-runs"]);
  assert.equal(errors.length, 1);
  assert.equal(errors[0].message, "boom");
});
