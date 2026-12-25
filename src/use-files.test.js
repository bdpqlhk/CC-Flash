import test from "node:test";
import assert from "node:assert/strict";
import { ref } from "vue";
import { useFiles } from "./app/useFiles.js";
import { sameFileScope, withFileAsset } from "./app/fileScope.js";
import { useChat } from "./app/useChat.js";
import { mergeTimeline } from "./timeline.js";

function harness() {
  const allFiles = ref([]);
  const fileShareRun = ref("");
  const selected = ref(new Set());
  const remoteFiles = ref([]);
  const pending = [];
  let epoch = 0;
  const calls = useFiles({
    apiFetch: (url, opts) => new Promise(resolve => pending.push({
      url, opts, reply: (shareRun, name) => resolve({
        ok: true, json: async () => ({ shareRun, files: [{ name, size: 1 }] }),
      }),
    })),
    apiBase: ref(""), running: ref(true), isDesktop: false, deviceNick: () => "",
    sessionEpochOf: () => 0, dirEpochOf: () => epoch,
    allFiles, filesTruncated: ref(false), remoteFiles, refreshing: ref(false), fileShareRun,
    currentPage: ref(1), totalPages: ref(1), selected, loadMeta: {}, uploads: ref([]),
    shareTicketCache: { reconcile() {} }, atBottom: ref(true), scrollChats() {},
    REMOTE_CARDS_MAX: 100,
  });
  return {
    ...calls, allFiles, fileShareRun, pending, selected, remoteFiles,
    switchDirectory() { epoch++; calls.resetFilesInflight(); },
  };
}

test("directory refresh drops obsolete results without consuming the current queue", async () => {
  const h = harness();
  const obsolete = h.loadFiles(true);
  h.switchDirectory();
  const current = h.loadFiles(true);
  await h.loadFiles(true);
  assert.equal(h.pending[0].opts.isCurrent(), false);
  h.pending[0].reply("old-run", "old.txt");
  await obsolete;
  assert.equal(h.pending.length, 2);
  assert.equal(h.fileShareRun.value, "");
  h.pending[1].reply("new-run", "new.txt");
  await current;
  assert.equal(h.pending.length, 3);
  h.pending[2].reply("new-run", "updated.txt");
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(h.fileShareRun.value, "new-run");
  assert.equal(h.allFiles.value[0].name, "updated.txt");
  h.resetFilesInflight();
});

test("a new router invalidates selections even when the file names match", async () => {
  const h = harness();
  let list = h.loadFiles(true);
  h.pending[0].reply("a", "same.txt");
  await list;
  const previous = h.allFiles.value[0];
  assert.equal(previous.fileScope.run, "a");
  h.selected.value = new Set(["same.txt"]);
  h.remoteFiles.value = [{ name: "same.txt" }];
  list = h.loadFiles(true);
  h.pending[1].reply("b", "same.txt");
  await list;
  assert.equal(h.fileShareRun.value, "b");
  assert.equal(h.allFiles.value[0].fileScope.run, "b");
  assert.equal(previous.fileScope.run, "a");
  assert.equal(h.selected.value.size, 0);
  assert.deepEqual(h.remoteFiles.value, []);
});

test("asset dispatcher preserves the source scope across asynchronous actions", () => {
  const fileScope = { run: "run", base: "", session: 1, dir: 0, generation: 0 };
  let active = fileScope;
  const isCurrent = scope => sameFileScope(scope, active);
  const asset = { name: "notes.txt", fileScope };
  let guard;
  withFileAsset(asset, isCurrent, (name, current, scope) => {
    assert.equal(name, "notes.txt");
    assert.equal(scope, fileScope);
    guard = current;
  });
  assert.equal(guard(), true);
  for (const change of [{ run: "other" }, { base: "other" }, { session: 2 }, { dir: 1 }, { generation: 1 }]) {
    active = { ...fileScope, ...change };
    assert.equal(guard(), false);
    withFileAsset(asset, isCurrent, () => assert.fail("outdated asset should not dispatch"));
  }
});

test("timeline file events keep the request scope and ignore obsolete responses", async () => {
  let scope = { run: "initial", base: "", session: 1, dir: 0, generation: 0 };
  const fileEvents = ref([]);
  const pending = [];
  const { loadChat } = useChat({
    chatMsgs: ref([]), clearedTs: ref(0), clearedId: ref(0), fileEvents,
    fileScopeOf: () => scope, sessionEpochOf: () => 1,
    apiBase: ref(""), running: ref(true), deviceNick: () => "",
    apiFetch: () => new Promise(resolve => pending.push(resolve)),
    loadMeta: {}, wsBus: { on() {} }, recoveredOfflineOf: () => false,
    seenWatermark: { markChatSeen() {} }, atBottom: ref(true), scrollChats() {},
  });
  const reply = (index, name) => pending[index]({
    ok: true, json: async () => ({ files: [{ name, timestamp: 1, size: 2 }] }),
  });
  let load = loadChat();
  reply(0, "initial.txt");
  await load;
  assert.equal(mergeTimeline({ fileEvents: fileEvents.value })[0].r.fileScope.run, "initial");

  load = loadChat();
  scope = { ...scope, run: "next" };
  reply(1, "obsolete.txt");
  await load;
  assert.deepEqual(fileEvents.value.map(f => f.name), ["initial.txt"]);
  load = loadChat();
  reply(2, "initial.txt");
  await load;
  assert.equal(mergeTimeline({ fileEvents: fileEvents.value })[0].r.fileScope.run, "next");
});
