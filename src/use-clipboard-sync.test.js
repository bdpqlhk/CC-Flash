import assert from "node:assert/strict";
import test from "node:test";
import { ref } from "vue";
import { useClipboardSync } from "./composables/useClipboardSync.js";

async function harness(t) {
  t.mock.timers.enable({ apis: ["setInterval", "setTimeout"] });
  let epoch = 0;
  let snapshot = { text: "", updatedAt: 0 };
  let clipboard = "baseline";
  let read;
  let failPublish = false;
  const writes = [];
  const posts = [];
  const globals = {
    localStorage: { getItem: () => "1" },
    document: { visibilityState: "visible" },
    // node 20 无内置 navigator(21+ 才有): 补桩, 否则 userAgent 检测 ReferenceError
    navigator: { userAgent: "Mozilla/5.0 (X11; Linux x86_64) Node" },
    window: { __TAURI_INTERNALS__: {
      invoke(cmd, args) {
        if (cmd === "plugin:clipboard-manager|read_text") return read ? read : Promise.resolve(clipboard);
        assert.equal(cmd, "plugin:clipboard-manager|write_text");
        writes.push(args.text);
        clipboard = args.text;
        return Promise.resolve();
      },
    } },
  };
  for (const [name, value] of Object.entries(globals)) {
    const previous = Object.getOwnPropertyDescriptor(globalThis, name);
    Object.defineProperty(globalThis, name, { configurable: true, value });
    t.after(() => previous ? Object.defineProperty(globalThis, name, previous) : delete globalThis[name]);
  }
  const sync = useClipboardSync({
    apiFetch: async (_, options) => {
      if (options?.method === "POST") {
        const data = JSON.parse(options.body);
        posts.push(data.text);
        if (failPublish) return { ok: false, json: async () => ({}) };
        snapshot = { ...data, updatedAt: snapshot.updatedAt + 1 };
      }
      const current = snapshot;
      return { ok: true, json: async () => current };
    },
    apiBase: ref("http://local"), running: ref(true), isDesktop: true,
    sessionEpoch: () => epoch, curNickOf: () => ({ value: "local" }),
    diagTick() {}, showToast() {}, serviceDown: () => false,
  });
  t.after(sync.stopClipboardSync);
  await sync.initClipboardSync();
  async function advance(ms) {
    t.mock.timers.tick(ms);
    await new Promise(resolve => setImmediate(resolve));
  }
  return {
    sync, writes, posts, advance,
    setRemote(text) { snapshot = { text, updatedAt: snapshot.updatedAt + 1, from: "peer" }; },
    async queueRemote(text) {
      this.setRemote(text);
      await sync.loadSharedClip();
      await sync.applyRemoteClipboard();
    },
    holdRead() {
      let finish;
      read = new Promise(resolve => { finish = resolve; });
      return text => { clipboard = text; read = null; finish(text); };
    },
    failPublish(value) { failPublish = value; },
    switchEpoch() { epoch++; },
  };
}

test("changed local copy wins over the remote snapshot queued during the poll read", async (t) => {
  const h = await harness(t);
  const finish = h.holdRead();
  await h.advance(500);
  await h.queueRemote("queued");
  finish("local copy");
  await h.advance(0);
  await h.advance(0);
  assert.deepEqual(h.posts, ["local copy"]);
  assert.deepEqual(h.writes, []);
  await h.queueRemote("new remote");
  assert.deepEqual(h.writes, ["new remote"]);
});

test("an unchanged local read allows the queued remote update", async (t) => {
  const h = await harness(t);
  const finish = h.holdRead();
  await h.advance(500);
  await h.queueRemote("queued");
  finish("baseline");
  await h.advance(0);
  await h.advance(0);
  assert.deepEqual(h.posts, []);
  assert.deepEqual(h.writes, ["queued"]);
});

test("a failed local POST keeps the local copy and retries, not the losing remote snapshot", async (t) => {
  const h = await harness(t);
  const finish = h.holdRead();
  await h.advance(500);
  await h.queueRemote("queued");
  h.failPublish(true);
  finish("local copy");
  await h.advance(0);
  await h.advance(0);
  await h.sync.applyRemoteClipboard();
  assert.deepEqual(h.posts, ["local copy"]);
  assert.deepEqual(h.writes, []);
  h.failPublish(false);
  await h.advance(500);
  assert.deepEqual(h.posts, ["local copy", "local copy"]);
  assert.deepEqual(h.writes, []);
});

test("the fallback pulls remote state but checks for a new local copy before applying it", async (t) => {
  const h = await harness(t);
  await h.advance(500);
  await h.advance(500);
  h.setRemote("fallback");
  h.holdRead()("local copy");
  await h.advance(500);
  assert.deepEqual(h.posts, ["local copy"]);
  assert.deepEqual(h.writes, []);
});

for (const invalidate of ["epoch", "generation"]) {
  test(`invalidating the ${invalidate} drops the old poll read and its pending remote write`, async (t) => {
    const h = await harness(t);
    const finish = h.holdRead();
    await h.advance(500);
    await h.queueRemote("queued");
    if (invalidate === "epoch") h.switchEpoch();
    else h.sync.stopClipboardSync();
    finish("old read");
    await h.advance(0);
    await h.advance(0);
    assert.deepEqual(h.posts, []);
    assert.deepEqual(h.writes, []);
  });
}
