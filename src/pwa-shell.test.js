import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { runInNewContext } from "node:vm";

test("PWA serves two prior versions of lazy chunks and reload resolves to the current shell", async () => {
  const [v1, v2, v3, v4] = ["ccflash-shell-v6", ...["a", "b", "c"].map((x) => `ccflash-shell-${x.repeat(64)}`)];
  const store = new Map([
    ["unrelated", { "/": "untouched" }],
    [v1, { "/assets/legacy.js": "legacy" }],
    [v2, { "/assets/lazy-v2.js": "v2" }],
    [v3, { "/assets/lazy-v3.js": "v3" }],
    [v4, { "/": "current HTML" }],
  ]);
  const listeners = {};
  const origin = "https://example.test";
  runInNewContext(
    readFileSync(new URL("../public/sw.js", import.meta.url), "utf8")
      .replace("/* BUILD */ null", JSON.stringify({ version: "c".repeat(64), shell: { "/": "integrity" } })),
    {
      URL,
      self: {
        addEventListener: (type, cb) => { listeners[type] = cb; },
        location: { origin },
        clients: { claim() {} },
      },
      caches: {
        keys: async () => [...store.keys()],
        match: async (path, { cacheName }) => store.get(cacheName)?.[path],
        delete: async (key) => store.delete(key),
      },
      fetch: async () => ({ status: 404 }),
    },
  );
  const fetchThroughWorker = (path, mode = "cors") => {
    let response;
    listeners.fetch({
      request: { url: origin + path, method: "GET", mode },
      respondWith: (p) => { response = p; },
    });
    return response;
  };
  let activation;
  listeners.activate({ waitUntil: (p) => { activation = p; } });
  await activation;
  assert.deepEqual([...store.keys()], ["unrelated", v2, v3, v4]);
  assert.equal(await fetchThroughWorker("/assets/lazy-v2.js"), "v2");
  assert.equal(await fetchThroughWorker("/assets/lazy-v3.js"), "v3");
  assert.equal((await fetchThroughWorker("/assets/legacy.js")).status, 404);
  assert.equal(await fetchThroughWorker("/?view=transfer", "navigate"), "current HTML");
  assert.equal(fetchThroughWorker("/api/clipboard"), undefined);
});
