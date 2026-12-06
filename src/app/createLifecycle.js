// 组件级资源生命周期: 统一登记监听器和定时器, 卸载时按逆序清理。
// 兼容旧 MediaQueryList.addListener API, 每个资源只清理一次。
import { onUnmounted as registerVueUnmounted } from "vue";

export function createLifecycle({
  onUnmounted = registerVueUnmounted,
  onError = () => {},
  setTimer = globalThis.setTimeout.bind(globalThis),
  clearTimer = globalThis.clearTimeout.bind(globalThis),
} = {}) {
  const cleanups = [];
  const timers = new Set();
  let disposed = false;

  function runCleanup(fn) {
    try { fn(); } catch (e) { onError(e); }
  }

  function addCleanup(fn) {
    if (typeof fn !== "function") return () => {};
    if (disposed) { runCleanup(fn); return () => {}; }
    let active = true;
    const cleanup = () => {
      if (!active) return;
      active = false;
      runCleanup(fn);
    };
    cleanups.push(cleanup);
    return cleanup;
  }

  function addListener(target, type, listener, options) {
    if (!target || typeof listener !== "function") return () => {};
    if (typeof target.addEventListener === "function") {
      target.addEventListener(type, listener, options);
      return addCleanup(() => target.removeEventListener(type, listener, options));
    }
    if (typeof target.addListener === "function") {
      target.addListener(listener);
      return addCleanup(() => {
        if (typeof target.removeListener === "function") target.removeListener(listener);
      });
    }
    return () => {};
  }

  function setTimeout(fn, ms, ...args) {
    if (disposed) return 0;
    const id = setTimer(() => {
      timers.delete(id);
      fn(...args);
    }, ms);
    timers.add(id);
    return id;
  }

  function clearTimeout(id) {
    if (id == null) return;
    timers.delete(id);
    clearTimer(id);
  }

  function dispose() {
    if (disposed) return;
    disposed = true;
    for (let i = cleanups.length - 1; i >= 0; i--) cleanups[i]();
    cleanups.length = 0;
    for (const id of timers) clearTimer(id);
    timers.clear();
  }

  onUnmounted(dispose);
  return Object.freeze({ addListener, addCleanup, setTimeout, clearTimeout, dispose });
}
