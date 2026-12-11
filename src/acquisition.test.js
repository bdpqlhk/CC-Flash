import test from "node:test";
import assert from "node:assert/strict";
import { acquisitionViewCurrent, collectDroppedFiles, endpointKey, pinnedPeerAvailable, sameRoute, sortPeersForDisplay } from "./acquisition.js";
import { deliverPeers } from "./peer-send.js";

const file = name => ({ isFile: true, name, file: resolve => resolve({ name }) });
const item = entry => ({ kind: "file", webkitGetAsEntry: () => entry });
const dir = (name, ...pages) => ({
  name, isDirectory: true,
  createReader() {
    let i = 0;
    return { readEntries(resolve, reject) {
      const page = pages[i++];
      if (page instanceof Error) reject(page);
      else resolve(page || []);
    } };
  },
});

test("collects every directory page and preserves relative paths and loose files", async () => {
  const loose = { name: "standalone" };
  const items = [item(dir("root", [file("one")], [dir("sub", [file("two")])])),
    { kind: "file", getAsFile: () => loose }];
  const files = await collectDroppedFiles({ items });
  assert.deepEqual(files.map(f => f.webkitRelativePath || f.name),
    ["standalone", "root/one", "root/sub/two"]);
  assert.deepEqual(await collectDroppedFiles({ files: [loose] }), [loose]);
});

test("an unreadable late page or child rejects the whole drop", async () => {
  for (const bad of [dir("root", [file("ok")], new Error("read failed")),
    dir("root", [file("ok"), { ...file("bad"), file: (_, reject) => reject(new Error("read failed")) }])]) {
    await assert.rejects(collectDroppedFiles({ items: [item(bad)] }), /read failed/);
  }
  await assert.rejects(collectDroppedFiles({ items: [item(file("ok")), { kind: "file", getAsFile: () => null }] }));
});

test("read-only File(WebKit) falls back to __ccRelPath instead of failing the drop", async () => {
  const locked = { name: "leaf" };
  Object.defineProperty(locked, "webkitRelativePath", { value: "", configurable: false });
  const root = dir("root", [{ isFile: true, name: "leaf", file: resolve => resolve(locked) }]);
  const [f] = await collectDroppedFiles({ items: [{ kind: "file", webkitGetAsEntry: () => root }] });
  assert.equal(f.__ccRelPath, "root/leaf");
  assert.equal(f.__ccRelPath || f.webkitRelativePath || f.name, "root/leaf");
});

test("a ninth path segment rejects the batch; eight are supported", async () => {
  let entry = file("leaf");
  for (let i = 0; i < 7; i++) entry = dir("d", [entry]);
  assert.equal((await collectDroppedFiles({ items: [item(entry)] }))[0].webkitRelativePath.split("/").length, 8);
  await assert.rejects(collectDroppedFiles({ items: [item(file("ok")), item(dir("extra", [entry]))] }));
});

test("refreshing peer metadata preserves identity; changing address or port does not", () => {
  const peer = { id: "p", ip: "192.168.1.1", port: 1688 };
  assert.equal(endpointKey(peer), endpointKey({ ...peer, nickname: "new", port: "1688" }));
  for (const changed of [{ id: "q" }, { ip: "192.168.1.2" }, { port: 1689 }])
    assert.notEqual(endpointKey(peer), endpointKey({ ...peer, ...changed }));
});

test("discovery changes skip individual pinned peers without replacing the batch", async () => {
  const pinned = ["gone", "moved", "offline", "healthy"].map((id, i) => ({ id, ip: `192.168.1.${i + 1}`, port: 1688 }));
  const selected = [{ ...pinned[1], port: 1689 }, pinned[2], { ...pinned[3], nickname: "new" }];
  const deliver = list => deliverPeers(pinned, p =>
    pinnedPeerAvailable(p, list, target => target.id !== "offline") ? "sent" : "skipped");
  assert.deepEqual(await deliver(selected), { sent: [pinned[3]], skipped: pinned.slice(0, 3), failed: [] });
  assert.deepEqual(await deliver([]), { sent: [], skipped: pinned, failed: [] });
});

test("nearby device order ignores last_seen churn but keeps favorites and liveness on top", () => {
  const a = { id: "a", nickname: "小A", online: true, last_seen: 100 };
  const b = { id: "b", nickname: "小B", online: true, last_seen: 101 };
  const c = { id: "c", nickname: "小C", online: false, last_seen: 102 };
  const order = list => sortPeersForDisplay(list, new Set()).map(p => p.id);
  // 心跳先后刷新 last_seen 不改变顺序(旧实现按 last_seen 排会反复互换)
  assert.deepEqual(order([a, b, c]), ["a", "b", "c"]);
  assert.deepEqual(order([{ ...a, last_seen: 999 }, { ...b, last_seen: 1 }, { ...c, last_seen: 500 }]), ["a", "b", "c"]);
  // away 沉底, 收藏置顶
  assert.deepEqual(order([c, b, { ...a, online: false }]), ["b", "a", "c"]);
  assert.deepEqual(sortPeersForDisplay([a, b], new Set(["b"])).map(p => p.id), ["b", "a"]);
});

test("leaving transfer invalidates acquisition, not an already queued local send", () => {
  const pin = { kind: "composer", viewRevision: 0, available: true, epoch: 1, base: "http://localhost:1688", room: 0, revision: 3 };
  assert.ok(acquisitionViewCurrent(pin, "transfer", 0));
  assert.equal(acquisitionViewCurrent(pin, "settings", 1), false);
  assert.equal(acquisitionViewCurrent(pin, "transfer", 2), false);
  assert.ok(sameRoute(pin, { ...pin, viewRevision: 1 }));
  for (const change of [{ available: false }, { epoch: 2 }, { base: "" }, { room: 1 }, { revision: 5 }]) {
    assert.equal(sameRoute(pin, { ...pin, ...change }), false);
  }
});
