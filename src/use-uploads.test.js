// useUploads 单测：并发闸/401 暂停恢复/批次合并/纯视图函数。
// XHR 以 FakeXHR 替身注入（startUpload 经全局 XMLHttpRequest 构造），apiFetch 按脚本应答。
import { test } from "node:test";
import assert from "node:assert/strict";
import { ref, toRaw, watch } from "vue";
import { withShareRun } from "./app/fileScope.js";

const { useUploads } = await import("./app/useUploads.js");

function makeHarness({ responses = [], statusResponse = { ok: true, done: false, shareRun: "initial" } } = {}) {
  const uploadsSent = [];
  const pendingLoads = [];
  let aborts = 0;
  // uploads ref 归 useUploads 内部所有（宿主模式）—— 断言必须用返回值里的
  class FakeXHR {
    constructor() {
      this.headers = {};
      this.upload = {};
      this.status = 0;
      this.responseText = "";
    }
    open(method, url) { this.method = method; this.url = url; }
    setRequestHeader(k, v) { this.headers[k] = v; }
    send(body) {
      uploadsSent.push({ url: this.url, headers: this.headers, body });
      const script = responses.shift() || { status: 200, body: {
        ok: true, final: decodeURIComponent(this.headers["X-Filename"]), size: body.size,
        shareRun: this.headers["X-CC-Share-Run"],
      } };
      if (script.throwOnSend) throw new Error("transport interrupted");
      this.status = script.status;
      this.responseText = JSON.stringify(script.body);
      const deliver = () => this[script.event || "onload"]();
      if (script.defer) pendingLoads.push(deliver);
      else setTimeout(deliver, 0);
    }
    abort() {
      aborts++;
      if (this.onabort) setTimeout(() => this.onabort(), 0);
    }
  }
  globalThis.XMLHttpRequest = FakeXHR;

  const remoteFiles = ref([]);
  const atBottom = ref(true);
  const jumpCount = ref(0);
  const needPin = ref(false);
  const serviceDown = ref(false);
  const accessPin = ref("");
  const toasts = [];
  const state = { pinPausedRestored: 0, droppedPin: 0, refreshes: 0 };
  const fileScope = ref({ run: "initial", base: "http://127.0.0.1:1688", session: 1, dir: 0, generation: 0 });
  let verifiedScope = fileScope.value;
  watch(() => fileScope.value.run, run => { verifiedScope = run ? fileScope.value : null; }, { flush: "sync" });

  const statusRequests = [];
  const harness = useUploads({
    apiFetch: async (url, opts) => {
      statusRequests.push({ url, headers: opts.headers, signal: opts.signal, isCurrent: opts.isCurrent });
      return { ok: true, json: async () => typeof statusResponse === "function" ? statusResponse() : statusResponse };
    },
    running: ref(true),
    deviceNick: () => "测试机",
    mySenderId: ref("s-test"),
    accessPin,
    fileScopeOf: () => fileScope.value,
    verifiedScopeOf: () => verifiedScope,
    serviceDownOf: () => serviceDown.value,
    needPin,
    dropAccessPin: () => { state.droppedPin++; },
    showToast: (msg, type) => toasts.push({ msg, type }),
    diagTick: () => {},
    updateWakeLock: () => {},
    loadFiles: () => { state.refreshes++; },
    remoteFiles,
    atBottom,
    jumpCount,
    scrollChats: () => {},
    pinDestination: (kind) => ({ kind, targets: [] }),
    checkDestination: () => true,
    routeCurrent: () => true,
    fmtSize: (b) => `${b}B`,
  });
  return { harness, uploads: harness.uploads, remoteFiles, atBottom, jumpCount, needPin, accessPin, toasts, uploadsSent, state, fileScope, serviceDown, pendingLoads, statusRequests, get aborts() { return aborts; } };
}


// 确定性等待: 轮询条件成立(多级宏任务链走完)而非赌固定睡眠时长 ——
// CPU 满载(如同机 cargo 编译)下 setTimeout(10) 醒来时链路可能未走完, 曾致 10 连跑偶发 1 红。
async function waitUntil(fn, timeoutMs = 2000, label = "") {
  const start = Date.now();
  while (!fn()) {
    if (Date.now() - start > timeoutMs) {
      throw new Error(`waitUntil 超时(${label || "未命名"}): ${String(fn).slice(0, 120)}`);
    }
    await new Promise((r) => setTimeout(r, 2));
  }
}

function makeFile(name, size) {
  return { name, size, __ccUploadId: undefined };
}

test("并发闸: 一次入队 5 个仅 3 个在传, 完成后出队续传", async () => {
  const h = makeHarness();
  const files = Array.from({ length: 5 }, (_, i) => makeFile(`f${i}.txt`, 10));
  h.harness.handleFiles(files, { kind: "composer", targets: [] });
  await Promise.resolve(); await Promise.resolve(); await Promise.resolve();   // flush microtasks: 队列 fn 经 Promise.resolve().then 执行
  assert.equal(h.uploads.value.length, 5);
  assert.equal(h.harness.uploadCount.value, 5, "全部处于 waiting/uploading");
  const uploading = h.uploads.value.filter((u) => u.status === "uploading");
  assert.equal(uploading.length, 3, "并发闸 3: 只有 3 个真正在传");
  // 等待首批完成释放槽位（FakeXHR onload 异步）
  await waitUntil(() => h.uploads.value.filter((u) => u.status === "done").length === 5, 2000, "并发闸全部完成");
  assert.equal(h.uploads.value.filter((u) => u.status === "done").length, 5, "全部完成");
  assert.equal(h.harness.uploadCount.value, 0);
  assert.equal(h.remoteFiles.value.length, 0);
});

test("401 pinRequired: 清码+弹框+暂停队列; 恢复后继续泵送", async () => {
  const h = makeHarness({
    responses: [
      { status: 401, body: { error: "需要配对码", pinRequired: true } },
      { status: 200, body: { ok: true, final: "b.txt", size: 2, shareRun: "initial" } },
    ],
  });
  h.accessPin.value = "123456";
  h.harness.handleFiles([makeFile("a.txt", 1), makeFile("b.txt", 2)], { kind: "composer", targets: [] });
  await waitUntil(() => h.needPin.value === true
  && h.uploads.value[0].status === "error"
  && h.uploads.value[1].status === "done", 2000, "401 暂停态就绪");
  assert.equal(h.needPin.value, true, "401 弹配对框");
  assert.equal(h.state.droppedPin, 1, "旧码已清除");
  assert.equal(h.harness.uploadPinPaused.value, true, "队列已暂停");
  // 并发闸 3 > 本批 2: 两个都在途, 401 暂停挡的是"后续泵送"而非在途请求 ——
  // a.txt 401 打成 error, b.txt 已在途正常完成(产品语义: 在途请求各自见 401/200)
  assert.equal(h.uploads.value[0].status, "error", "401 文件打成 error");
  assert.equal(h.uploads.value[1].status, "done", "已在途文件不受暂停影响");
  // 配对成功路径恢复: 暂停期间新入队的文件不被泵送, 恢复后继续
  h.harness.handleFiles([makeFile("c.txt", 3)], { kind: "composer", targets: [] });
  await waitUntil(() => h.uploads.value.length >= 3 && h.uploads.value[2].status === "waiting", 2000, "暂停中新文件停在等待");
  assert.equal(h.uploads.value[2].status, "waiting", "暂停中新文件停在等待");
  h.harness.uploadPinPaused.value = false;
  h.harness.pumpUploadQueue();
  await waitUntil(() => (h.uploads.value[2] || {}).status === "done", 2000, "恢复后完成");
  assert.equal(h.uploads.value[2].status, "done", "恢复后继续上传");
});

test("429 无 pinRequired(并发闸busy)不清码不暂停", async () => {
  const h = makeHarness({
    responses: [{ status: 429, body: { error: "上传并发过多，请稍后重试" } }],
  });
  h.accessPin.value = "123456";
  h.harness.handleFiles([makeFile("a.txt", 1)], { kind: "composer", targets: [] });
  await waitUntil(() => (h.uploads.value[0] || {}).status === "error", 2000, "首传落 error");
  assert.equal(h.needPin.value, false);
  assert.equal(h.state.droppedPin, 0, "busy 429 不清码");
  assert.equal(h.harness.uploadPinPaused.value, false);
  assert.equal(h.uploads.value[0].status, "error");
});

test("同名自动改名: final 回写完整相对路径并移除重复远端卡", async () => {
  const h = makeHarness({
    responses: [{ status: 200, body: { ok: true, final: "docs/报告(1).pdf", size: 5, shareRun: "initial" } }],
  });
  h.remoteFiles.value = [{ name: "docs/报告(1).pdf", size: 1, ts: 0 }];
  h.harness.handleFiles([makeFile("docs/报告.pdf", 5)], { kind: "composer", targets: [] });
  await waitUntil(() => h.uploads.value[0].final === "docs/报告(1).pdf" && h.remoteFiles.value.length === 0, 2000, "改名回执写回");
  assert.equal(h.uploads.value[0].final, "docs/报告(1).pdf", "保存完整相对路径");
  assert.equal(h.remoteFiles.value.length, 0, "改名后移除重复远端卡");
});

test("批次合并: 60s 内连续 handleFiles 归入同一 batch", () => {
  const h = makeHarness();
  h.harness.handleFiles([makeFile("a.txt", 1)], { kind: "composer", targets: [] });
  h.harness.handleFiles([makeFile("b.txt", 1)], { kind: "composer", targets: [] });
  assert.equal(h.uploads.value[0].batch, h.uploads.value[1].batch);
  assert.equal(h.uploads.value[1].batchSize, 2);
});

test("纯视图函数: uploadName/uploadDisplayName/uploadStatusText", () => {
  const h = makeHarness();
  assert.equal(h.harness.uploadName({ name: "a/b.txt", final: "a/b(1).txt" }), "a/b(1).txt");
  assert.equal(h.harness.uploadDisplayName({ name: "a/b.txt" }), "b.txt");
  assert.equal(h.harness.uploadStatusText({ status: "waiting" }), "等待中");
  assert.equal(h.harness.uploadStatusText({ status: "uploading", pct: 50, speed: "1MB/s" }), "50% · 1MB/s");
  assert.equal(h.harness.uploadStatusText({ status: "done", final: "x/y.pdf" }), "已存为 y.pdf");
  assert.equal(h.harness.uploadStatusText({ status: "error" }), "上传失败");
  assert.equal(h.harness.uploadStatusText({ status: "unknown", message: "待核对" }), "待核对");
});

test("uploadRelName: 相对路径优先级 __ccRelPath > webkitRelativePath > name", () => {
  const h = makeHarness();
  assert.equal(h.harness.uploadRelName({ __ccRelPath: "a/b", webkitRelativePath: "c/d", name: "e" }), "a/b");
  assert.equal(h.harness.uploadRelName({ webkitRelativePath: "c/d", name: "e" }), "c/d");
  assert.equal(h.harness.uploadRelName({ name: "e" }), "e");
});

test("HTTP 200 的失败或无效回执不能显示完成，原文件保留供重试", async () => {
  for (const body of [
    { ok: false, error: "disk full" },
    { ok: true, final: "a.txt", size: 4 },
    { ok: true, final: "../a.txt", size: 3 },
  ]) {
    const file = makeFile("a.txt", 3);
    const h = makeHarness({ responses: [{ status: 200, body }] });
    h.harness.handleFiles([file], { kind: "composer", targets: [] });
    await waitUntil(() => (h.uploads.value[0] || {}).status === "error", 2000, "首传落 error");
    assert.equal(h.uploads.value[0].status, "error");
    assert.equal(toRaw(h.uploads.value[0].file), file);
    assert.equal(h.uploads.value[0].xhr, null);
    assert.equal(h.harness.uploadCount.value, 0);
    assert.equal(h.toasts.at(-1).type, "error");
    if (body.error) assert.match(h.toasts.at(-1).msg, /disk full/);
  }
});

test("零字节文件有完整回执时正常完成", async () => {
  const h = makeHarness();
  h.harness.handleFiles([makeFile("empty.txt", 0)], { kind: "composer", targets: [] });
  await waitUntil(() => (h.uploads.value[0] || {}).status === "done", 2000, "卡片完成");
  assert.equal(h.uploads.value[0].status, "done");
});

test("重试查询若返回不完整或未核实的回执，不误标成功也不重复上传", async () => {
  for (const statusResponse of [
    { ok: true, done: true, publicationVerified: true, name: "a.txt", size: 2, shareRun: "initial" },
    { ok: true, done: true, name: "a.txt", size: 3, shareRun: "initial" },
    { ok: true, unconfirmed: true, shareRun: "initial" },
    { ok: true, done: false, unconfirmed: true, shareRun: "initial" },
    { ok: true, done: true, publicationVerified: true, name: "a.txt", size: 3, shareRun: "other" },
    { ok: true, done: false },
  ]) {
    const file = makeFile("a.txt", 3);
    const h = makeHarness({ responses: [{ status: 200, body: { ok: false } }], statusResponse });
    h.harness.handleFiles([file], { kind: "composer", targets: [] });
    await waitUntil(() => (h.uploads.value[0] || {}).status === "error", 2000, "首传落 error");
    await h.harness.retryUpload(h.uploads.value[0]);
    assert.equal(h.uploads.value[0].status, "error");
    assert.equal(toRaw(h.uploads.value[0].file), file);
    assert.equal(h.uploadsSent.length, 1);
  }
});

test("明确未找到回执时复用原标识重试", async () => {
  const h = makeHarness({ responses: [{ status: 200, body: { ok: false } }] });
  h.harness.handleFiles([makeFile("a.txt", 3)], { kind: "composer", targets: [] });
  await waitUntil(() => (h.uploads.value[0] || {}).status === "error", 2000, "首传落 error");
  await h.harness.retryUpload(h.uploads.value[0]);
  await waitUntil(() => h.uploadsSent.length === 2, 2000, "重试后第二次发送");
  assert.equal(h.uploadsSent.length, 2);
  assert.ok(h.uploadsSent[0].headers["X-Upload-Id"]);
  assert.equal(h.uploadsSent[1].headers["X-Upload-Id"], h.uploadsSent[0].headers["X-Upload-Id"]);
});

test("重试查询拿到完整完成回执后恢复成功，不重复上传", async () => {
  const file = makeFile("a.txt", 3);
  const h = makeHarness({
    responses: [{ status: 200, body: { ok: false } }],
    statusResponse: { ok: true, done: true, publicationVerified: true, name: "a(1).txt", size: 3, shareRun: "initial" },
  });
  h.harness.handleFiles([file], { kind: "composer", targets: [] });
  await waitUntil(() => (h.uploads.value[0] || {}).status === "error", 2000, "首传落 error");
  await h.harness.retryUpload(h.uploads.value[0]);
  assert.equal(h.uploads.value[0].status, "done");
  assert.equal(h.uploads.value[0].final, "a(1).txt");
  assert.equal(h.uploadsSent.length, 1);
  assert.equal(h.statusRequests[0].headers["X-CC-Share-Run"], "initial");
});

test("scoped upload requires the publishing router's run before marking the card done", async () => {
  for (const shareRun of [undefined, "other", "initial"]) {
    const h = makeHarness({ responses: [{
      status: 200, body: { ok: true, final: "note.txt", size: 1, shareRun },
    }] });
    h.harness.handleFiles([makeFile("note.txt", 1)]);
    await waitUntil(() => ["done", "error"].includes((h.uploads.value[0] || {}).status), 2000, "回执链路收束");
    assert.equal(h.uploadsSent[0].headers["X-CC-Share-Run"], "initial");
    const matched = shareRun === "initial";
    assert.equal(h.uploads.value[0].status, matched ? "done" : "error");
    assert.equal(h.state.refreshes, matched ? 1 : 0);
  }
});

test("system browser download URL keeps its ticket and carries the file run", () => {
  const url = "http://127.0.0.1:1688/api/download/note.pdf?inline=1&ticket=fixture";
  const scoped = new URL(withShareRun(url, { run: "initial" }));
  assert.equal(scoped.pathname, "/api/download/note.pdf");
  assert.equal(scoped.searchParams.get("ticket"), "fixture");
  assert.equal(scoped.searchParams.get("inline"), "1");
  assert.equal(scoped.searchParams.get("shareRun"), "initial");
  assert.equal(withShareRun(url, { run: "" }), url);
});

test("completed cards are pruned on a run change and the next batch has its own scope", async () => {
  const h = makeHarness();
  h.harness.handleFiles([makeFile("first.txt", 1)]);
  await waitUntil(() => (h.uploads.value[0] || {}).status === "done", 2000, "卡片完成");
  const first = h.uploads.value[0];
  assert.equal(first.status, "done");
  assert.equal(first.fileScope.run, "initial");
  h.fileScope.value = { ...h.fileScope.value, run: "next" };
  h.harness.discardStaleUploads();
  assert.equal(h.uploads.value.length, 0);
  h.harness.handleFiles([makeFile("second.txt", 1)]);
  await waitUntil(() => h.uploads.value.length === 1 && h.uploads.value[0].status === "done"
  && h.uploads.value[0].fileScope.run === "next", 2000, "下一批次完成");
  assert.equal(h.uploads.value[0].fileScope.run, "next");
  assert.notEqual(h.uploads.value[0].batch, first.batch);
});

test("瞬断未核实会话只悬挂完成卡不剪除, run 重新发布后按原样恢复", async () => {
  const h = makeHarness();
  h.harness.handleFiles([makeFile("keep.txt", 1)]);
  await waitUntil(() => (h.uploads.value[0] || {}).status === "done", 2000, "卡片完成");
  const card = h.uploads.value[0];
  assert.equal(card.status, "done");
  // 模拟 WS 瞬断: resetFilesInflight 清发布 run → verifiedScope 为 null
  h.fileScope.value = { ...h.fileScope.value, run: "" };
  h.harness.discardStaleUploads();
  assert.equal(h.uploads.value.length, 1, "完成卡不得在瞬断时被清出时间线");
  assert.equal(card.status, "suspended");
  // 同一会话的 run 重新发布: 恢复为 done, 不重发不重查
  h.fileScope.value = { ...h.fileScope.value, run: "initial" };
  h.harness.resumeSuspendedUploads();
  assert.equal(card.status, "done");
  assert.equal(h.uploadsSent.length, 1);
  assert.equal(h.statusRequests.length, 0);
});

test("obsolete upload completion does not update the current timeline or refresh files", async () => {
  const h = makeHarness({ responses: [
    { status: 200, body: { ok: true, final: "saved.txt", size: 1, shareRun: "initial" }, defer: true },
  ] });
  h.harness.handleFiles([makeFile("first.txt", 1)]);
  await Promise.resolve();
  const row = h.uploads.value[0];
  assert.equal(row.status, "uploading");
  h.fileScope.value = { ...h.fileScope.value, run: "next" };
  h.remoteFiles.value = [{ name: "saved.txt" }];
  h.atBottom.value = false;
  h.jumpCount.value = 2;
  h.pendingLoads[0]();
  assert.notEqual(row.status, "done");
  assert.equal(h.state.refreshes, 0);
  assert.equal(h.remoteFiles.value.length, 1);
  assert.equal(h.atBottom.value, false);
  assert.equal(h.jumpCount.value, 2);
  assert.deepEqual(h.toasts, []);
  h.harness.discardStaleUploads();
  assert.equal(h.uploads.value[0].status, "suspended");
  assert.ok(h.uploads.value[0].file);
});

function disconnect(h) {
  h.serviceDown.value = true;
  // resetFilesInflight increments generation before clearing the published run.
  h.fileScope.value = { ...h.fileScope.value, generation: h.fileScope.value.generation + 1 };
  h.harness.discardStaleUploads();
  h.fileScope.value = { ...h.fileScope.value, run: "" };
  h.harness.discardStaleUploads();
}

test("offline preserves active, scheduled, and queued files until the original run is verified", async () => {
  const files = Array.from({ length: 5 }, (_, i) => makeFile(`f${i}.txt`, 1));
  const h = makeHarness({
    responses: [{ status: 200, body: { ok: true, final: "f0.txt", size: 1, shareRun: "initial" }, defer: true }],
    statusResponse: { ok: true, done: true, publicationVerified: true, name: "f0.txt", size: 1, shareRun: "initial" },
  });
  h.harness.handleFiles(files.slice(0, 1));
  await Promise.resolve();
  h.harness.handleFiles(files.slice(1));
  const ids = h.uploads.value.map(u => u.uploadId);
  disconnect(h);
  assert.deepEqual(h.uploads.value.map(u => u.status), Array(5).fill("suspended"));
  assert.deepEqual(h.uploads.value.map(u => toRaw(u.file)), files);
  assert.equal(h.harness.uploadCount.value, 0);
  assert.equal(h.aborts, 1);
  assert.match(h.harness.uploadStatusText(h.uploads.value[0]), /暂停/);
  h.pendingLoads[0]();

  h.serviceDown.value = false;
  h.harness.handleFiles([makeFile("too-early.txt", 1)]);
  h.harness.resumeSuspendedUploads();
  await h.harness.retryUpload(h.uploads.value[1]);
  await h.harness.recheckUpload(h.uploads.value[0]);
  assert.equal(h.uploadsSent.length, 1);
  assert.equal(h.uploads.value.length, 5);
  assert.equal(h.statusRequests.length, 0);
  assert.equal(h.state.refreshes, 0);

  h.fileScope.value = { ...h.fileScope.value, run: "initial" };
  h.harness.resumeSuspendedUploads();
  await waitUntil(() => h.uploads.value.length === 5 && h.uploads.value.every(u => u.status === "done"), 2000, "恢复后五卡全部完成");
  assert.deepEqual(h.uploads.value.map(u => u.status), Array(5).fill("done"));
  assert.deepEqual(h.uploadsSent.map(r => r.headers["X-Upload-Id"]), ids);
  assert.deepEqual(h.uploadsSent.map(r => toRaw(r.body)), files);
  assert.equal(h.statusRequests.length, 1);
  assert.equal(h.statusRequests[0].headers["X-CC-Share-Run"], "initial");
  assert.equal(h.uploads.value[0].file, null);
});

test("a replacement run, endpoint, session, or directory never receives suspended work", async () => {
  for (const replacement of [
    { run: "next" }, { base: "http://127.0.0.1:1689" }, { session: 2 }, { dir: 1 },
  ]) {
    const h = makeHarness({ responses: [{ status: 200, body: {}, defer: true }] });
    const files = [makeFile("active.txt", 1), makeFile("waiting.txt", 1)];
    h.harness.handleFiles(files.slice(0, 1));
    await Promise.resolve();
    h.harness.handleFiles(files.slice(1));
    disconnect(h);
    h.serviceDown.value = false;
    h.fileScope.value = { ...h.fileScope.value, run: "initial", ...replacement };
    h.harness.resumeSuspendedUploads();
    for (const row of h.uploads.value) {
      await h.harness.retryUpload(row);
      await h.harness.recheckUpload(row);
      assert.equal(row.status, "suspended");
      assert.match(h.harness.uploadStatusText(row), /未继续/);
    }
    assert.deepEqual(h.uploads.value.map(u => toRaw(u.file)), files);
    assert.equal(h.uploadsSent.length, 1);
    assert.equal(h.statusRequests.length, 0);
    h.harness.cancelUpload(h.uploads.value[0]);
    assert.equal(h.uploads.value.length, 1);
  }
});

test("an interrupted upload with no completion receipt is not resent", async () => {
  const h = makeHarness({ responses: [{ status: 200, body: {}, defer: true }] });
  const file = makeFile("interrupted.txt", 1);
  h.harness.handleFiles([file]);
  await Promise.resolve();
  disconnect(h);
  h.serviceDown.value = false;
  h.fileScope.value = { ...h.fileScope.value, run: "initial" };
  h.needPin.value = true;
  h.harness.resumeSuspendedUploads();
  assert.equal(h.statusRequests.length, 0);
  h.needPin.value = false;
  h.harness.resumeSuspendedUploads();
  await waitUntil(() => (h.uploads.value[0] || {}).status === "unknown" && h.uploads.value[0].checking === false, 2000, "中断查询收束");
  const row = h.uploads.value[0];
  assert.equal(row.status, "unknown");
  assert.match(h.harness.uploadStatusText(row), /未重新发送/);
  assert.equal(toRaw(row.file), file);
  assert.equal(h.uploadsSent.length, 1);
  assert.equal(h.statusRequests.length, 1);
});

test("a reachable endpoint and a stale run cannot admit or dispatch files in a new generation", async () => {
  const h = makeHarness();
  const file = makeFile("scheduled.txt", 1);
  h.harness.handleFiles([file]);
  // The generation can advance before the old run is cleared.
  h.fileScope.value = { ...h.fileScope.value, generation: 1 };
  h.harness.handleFiles([makeFile("unverified.txt", 1)]);
  await Promise.resolve();
  assert.equal(h.uploads.value.length, 1);
  assert.equal(h.uploads.value[0].status, "suspended");
  assert.equal(toRaw(h.uploads.value[0].file), file);
  assert.equal(h.uploadsSent.length, 0);

  h.fileScope.value = { ...h.fileScope.value, run: "" };
  h.harness.handleFiles([makeFile("legacy.txt", 1)]);
  h.harness.resumeSuspendedUploads();
  assert.equal(h.uploads.value.length, 1);
  assert.equal(h.uploadsSent.length, 0);
  assert.equal(h.statusRequests.length, 0);

  h.fileScope.value = { ...h.fileScope.value, run: "initial" };
  h.harness.resumeSuspendedUploads();
  await waitUntil(() => (h.uploads.value[0] || {}).status === "done" && h.uploadsSent.length === 1, 2000, "恢复发送完成");
  assert.equal(h.uploads.value[0].status, "done");
  assert.equal(h.uploadsSent.length, 1);
  assert.equal(h.uploadsSent[0].headers["X-CC-Share-Run"], "initial");
});

test("ambiguous XHR failures preserve the file and only query receipts, even on a miss", async () => {
  for (const response of [
    { event: "onerror" }, { event: "ontimeout" }, { event: "onabort" },
    { status: 0 }, { throwOnSend: true },
  ]) {
    const file = makeFile("interrupted.txt", 1);
    const h = makeHarness({ responses: [response] });
    h.harness.handleFiles([file]);
    await waitUntil(() => (h.uploads.value[0] || {}).status === "unknown" && h.uploads.value[0].checking === false, 2000, "中断查询收束");
    const row = h.uploads.value[0];
    assert.equal(row.status, "unknown");
    assert.equal(toRaw(row.file), file);
    assert.equal(row.xhr, null);
    assert.equal(h.harness.uploadCount.value, 0);
    assert.equal(h.statusRequests.length, 1);
    assert.equal(h.statusRequests[0].headers["X-CC-Share-Run"], "initial");
    assert.match(row.message, /未重新发送/);
    await h.harness.retryUpload(row);
    assert.equal(h.uploadsSent.length, 1);
  }
});

test("receipt recovery restarts on each verified generation and ignores stale success, miss and cleanup", async () => {
  const receipts = [];
  const file = makeFile("first.txt", 1);
  const h = makeHarness({
    responses: [{ event: "onerror", defer: true }],
    statusResponse: () => new Promise(resolve => receipts.push(resolve)),
  });
  h.harness.handleFiles([file]);
  await Promise.resolve();
  h.pendingLoads[0]();
  await Promise.resolve();
  const row = h.uploads.value[0];
  for (let generation = 1; generation <= 2; generation++) {
    disconnect(h);
    assert.equal(row.status, "suspended");
    assert.equal(row.checking, false);
    assert.equal(h.statusRequests[generation - 1].signal.aborted, true);
    assert.equal(h.statusRequests[generation - 1].isCurrent(), false);
    h.serviceDown.value = false;
    h.harness.resumeSuspendedUploads();
    assert.equal(receipts.length, generation);
    h.fileScope.value = { ...h.fileScope.value, run: "initial" };
    h.harness.resumeSuspendedUploads();
    await h.harness.recheckUpload(row);
    assert.equal(receipts.length, generation + 1);
  }
  const receipt = { ok: true, done: true, publicationVerified: true, name: "first(1).txt", size: 1, shareRun: "initial" };
  receipts[0](receipt);
  receipts[1]({ ok: true, done: false, shareRun: "initial" });
  await waitUntil(() => row.status === "unknown" && row.checking === true, 2000, "回执悬置 unknown+checking");
  assert.equal(row.status, "unknown");
  assert.equal(row.checking, true);
  assert.equal(toRaw(row.file), file);
  assert.equal(h.state.refreshes, 0);
  receipts[2](receipt);
  await waitUntil(() => row.status === "done" && row.checking === false && row.final === receipt.name, 2000, "第三代回执收束 done");
  assert.equal(row.status, "done");
  assert.equal(row.checking, false);
  assert.equal(row.final, receipt.name);
  assert.equal(row.file, null);
  assert.equal(h.state.refreshes, 1);
  assert.equal(h.uploadsSent.length, 1);
  assert.ok(h.statusRequests.every(request => request.url === h.statusRequests[0].url));
});

test("an explicit retry interrupted during receipt lookup resumes as receipt-only", async () => {
  const receipts = [];
  const h = makeHarness({
    responses: [{ status: 200, body: { ok: false } }],
    statusResponse: () => new Promise(resolve => receipts.push(resolve)),
  });
  h.harness.handleFiles([makeFile("first.txt", 1)]);
  await waitUntil(() => (h.uploads.value[0] || {}).status === "error", 2000, "首传落 error");
  const row = h.uploads.value[0];
  const retry = h.harness.retryUpload(row);
  await Promise.resolve();
  disconnect(h);
  h.serviceDown.value = false;
  h.fileScope.value = { ...h.fileScope.value, run: "initial" };
  h.harness.resumeSuspendedUploads();
  await Promise.resolve();
  assert.equal(receipts.length, 2);
  receipts[0]({ ok: true, done: false, shareRun: "initial" });
  await retry;
  assert.equal(row.status, "unknown");
  assert.equal(row.checking, true);
  receipts[1]({ ok: true, done: false, shareRun: "initial" });
  await waitUntil(() => row.status === "unknown" && row.checking === false, 2000, "中断重试收束");
  assert.equal(row.status, "unknown");
  assert.equal(row.checking, false);
  assert.equal(h.state.refreshes, 0);
  assert.equal(h.uploadsSent.length, 1);
});
