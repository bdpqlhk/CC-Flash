import test from "node:test";
import assert from "node:assert/strict";
import { discoveredPeer, checkReceiver, deliverPeers, fileReceipt, uploadStatusReceipt, uploadPeerFile } from "./peer-send.js";

const peer = { id: "p1", ip: "192.168.1.11", port: 1688, online: true };

test("a stale peer and a PIN refusal do not send to the stale address or starve a healthy peer", async () => {
  const targets = [peer, { ...peer, id: "locked", port: 1689 }, { ...peer, id: "ok", port: 1690 }];
  const posts = [];
  const result = await deliverPeers(targets, async p => {
    try { discoveredPeer(targets.slice(1), p); } catch { return "skipped"; }
    posts.push(p.id);
    return p.id === "locked" ? "failed" : "sent";
  });
  assert.deepEqual(posts, ["locked", "ok"]);
  assert.deepEqual(result, { sent: [targets[2]], failed: [targets[1]], skipped: [peer] });
});

test("discovery must confirm one live ID at the selected address", () => {
  for (const list of [null, [], [peer, peer], [{ ...peer, online: false }],
    [{ ...peer, ip: "192.168.1.12" }], [{ ...peer, port: 1689 }], [{ ...peer, id: "p2" }]]) {
    assert.throws(() => discoveredPeer(list, peer));
  }
  assert.equal(discoveredPeer([peer], peer), peer);
  const manual = { ...peer, id: "manual" };
  assert.equal(discoveredPeer([peer], manual, true), peer);
  assert.throws(() => discoveredPeer([peer, { ...peer, id: "other" }], manual, true));
});

test("identity sends only the receiver header; no cache, redirects, cookies or referrer", async () => {
  const base = "http://192.168.1.11:1688";
  for (const [status, payload, valid] of [[200, '{"receiverId":"p1"}', true], [200, "legacy SPA"],
    [200, '{"receiverId":"other"}'], [401, '{"receiverId":"p1"}'], [409, "{}"], [428, "{}"]]) {
    const check = checkReceiver(base, peer.id, undefined, async (url, opts) => {
      assert.equal(url, base + "/api/receiver-check");
      assert.deepEqual(opts, { credentials: "omit", redirect: "error", cache: "no-store",
        referrerPolicy: "no-referrer", headers: { "X-Receiver-Id": "p1" }, signal: undefined });
      return new Response(payload, { status });
    });
    if (valid) await check; else await assert.rejects(check);
  }
});

test("direct and recovered receipts require exact bytes and a stored relative path", () => {
  const good = { ok: true, final: "dir/a (1).txt", size: 0 };
  assert.equal(fileReceipt(good, 0), good.final);
  const status = { ok: true, done: true, name: good.final, size: 0 };
  assert.equal(uploadStatusReceipt({ ...status, publicationVerified: true }, 0), good.final);
  // 本机链路(默认严格): 字段缺失也不得当作完成(不变量, verifyReceiptRun 在前)
  assert.throws(() => uploadStatusReceipt(status, 0));
  // 直发对端链路(legacyTolerant): 旧接收端(≤1.3.3.1)无该字段但自带 stat 校验, 接受
  assert.equal(uploadStatusReceipt(status, 0, true), good.final);
  // 字段存在但为 false: 两种模式都不得当作完成
  assert.throws(() => uploadStatusReceipt({ ...status, publicationVerified: false }, 0));
  assert.throws(() => uploadStatusReceipt({ ...status, publicationVerified: false }, 0, true));
  assert.throws(() => uploadStatusReceipt({ ok: true, unconfirmed: true }, 0));
  assert.throws(() => uploadStatusReceipt({ ok: true, done: false, unconfirmed: true }, 0));
  assert.equal(uploadStatusReceipt({ ok: true, done: false }, 0), null);
  for (const delta of [{ ok: false }, { size: 1 }, { size: "0" }, { final: null }, { final: "" },
    { final: "../a" }, { final: "/a" }, { final: "a\\b" }]) assert.throws(() => fileReceipt({ ...good, ...delta }, 0));
  assert.throws(() => fileReceipt(good, 0, true));
  assert.throws(() => fileReceipt({ ...good, name: "x", done: false }, 0, true));
});

test("file transport measures inactivity, not time since start; abort cleans up", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let xhr, frame, policy;
  class Xhr {
    upload = {};
    constructor() { xhr = this; }
    open() {} setRequestHeader() {} send() { this.sent = true; } abort() { this.aborted = true; }
  }
  const doc = { createElement: () => ({}), head: { append(meta) { policy = meta.content; } } };
  globalThis.document = { body: { append() {} }, createElement() {
    return frame = { contentDocument: doc, contentWindow: { XMLHttpRequest: Xhr }, remove() { this.removed = true; } };
  } };
  t.after(() => { delete globalThis.document; });
  const run = signal => uploadPeerFile("http://192.168.1.11:1688", "/api/upload", {}, { size: 7 }, signal, () => {});
  const result = run();
  assert.equal(policy, "connect-src http://192.168.1.11:1688");
  for (let loaded = 1; loaded <= 7; loaded++) {
    t.mock.timers.tick(100000);
    xhr.upload.onprogress({ loaded });
    assert.ok(!xhr.aborted);
  }
  xhr.status = 200;
  xhr.responseURL = "http://192.168.1.11:1688/api/upload";
  xhr.responseText = '{"ok":true,"final":"renamed.txt","size":7}';
  xhr.onload();
  assert.equal(await result, "renamed.txt");
  assert.equal(frame.removed, true);

  const stalled = run();
  xhr.upload.onprogress({ loaded: 2 });
  t.mock.timers.tick(100000);
  xhr.upload.onprogress({ loaded: 2 });
  t.mock.timers.tick(25001);
  await assert.rejects(stalled, /timeout/);
  assert.equal(xhr.aborted, true);
  const ctl = new AbortController();
  const canceled = run(ctl.signal);
  ctl.abort();
  await assert.rejects(canceled, /aborted/);
  assert.equal(frame.removed, true);
});

test("receiver-check: 对端更新(v>本端)拦截并标记 newerPeer", async () => {
  const mock = async () => ({ status: 200, json: async () => ({ receiverId: "x", v: 99 }) });
  await assert.rejects(checkReceiver("http://x", "x", undefined, mock),
    (e) => e.newerPeer === true && /升级/.test(e.message));
});

test("receiver-check: 旧版(无 v)/同版本放行", async () => {
  const mock = async () => ({ status: 200, json: async () => ({ receiverId: "x" }) });
  await assert.doesNotReject(checkReceiver("http://x", "x", undefined, mock));
  const mock2 = async () => ({ status: 200, json: async () => ({ receiverId: "x", v: 1 }) });
  await assert.doesNotReject(checkReceiver("http://x", "x", undefined, mock2));
});

test("receiver-check: 非本机目标仍按 identityError 拒绝", async () => {
  const mock = async () => ({ status: 200, json: async () => ({ receiverId: "other" }) });
  await assert.rejects(checkReceiver("http://x", "x", undefined, mock),
    (e) => e.newerPeer === undefined && /目标已更改/.test(e.message));
});
