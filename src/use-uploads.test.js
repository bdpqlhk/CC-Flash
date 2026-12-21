// useUploads 单测：并发闸/401 暂停恢复/批次合并/纯视图函数。
// XHR 以 FakeXHR 替身注入（startUpload 经全局 XMLHttpRequest 构造），apiFetch 按脚本应答。
import { test } from "node:test";
import assert from "node:assert/strict";
import { ref, toRaw } from "vue";

const { useUploads } = await import("./app/useUploads.js");

function makeHarness({ responses = [], statusResponse = { ok: true, done: false } } = {}) {
  const uploadsSent = [];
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
      const script = responses.shift() || { status: 200, body: { ok: true, final: decodeURIComponent(this.headers["X-Filename"]), size: body.size } };
      this.status = script.status;
      this.responseText = JSON.stringify(script.body);
      if (this.onload) setTimeout(() => this.onload(), 0);
    }
    abort() { if (this.onabort) setTimeout(() => this.onabort(), 0); }
  }
  globalThis.XMLHttpRequest = FakeXHR;

  const remoteFiles = ref([]);
  const atBottom = ref(true);
  const jumpCount = ref(0);
  const needPin = ref(false);
  const accessPin = ref("");
  const toasts = [];
  const state = { pinPausedRestored: 0, droppedPin: 0 };

  const harness = useUploads({
    apiBase: ref("http://127.0.0.1:1688"),
    apiFetch: async (url) => {
      // upload_status 幂等查询: 默认未完成
      return { ok: true, json: async () => statusResponse };
    },
    running: ref(true),
    deviceNick: () => "测试机",
    mySenderId: ref("s-test"),
    accessPin,
    sessionEpochOf: () => 1,
    serviceDownOf: () => false,
    needPin,
    dropAccessPin: () => { state.droppedPin++; },
    showToast: (msg, type) => toasts.push({ msg, type }),
    diagTick: () => {},
    updateWakeLock: () => {},
    loadFiles: () => {},
    remoteFiles,
    atBottom,
    jumpCount,
    scrollChats: () => {},
    pinDestination: (kind) => ({ kind, targets: [] }),
    checkDestination: () => true,
    routeCurrent: () => true,
    fmtSize: (b) => `${b}B`,
  });
  return { harness, uploads: harness.uploads, remoteFiles, atBottom, jumpCount, needPin, accessPin, toasts, uploadsSent, state };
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
  await new Promise((r) => setTimeout(r, 10));
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(h.uploads.value.filter((u) => u.status === "done").length, 5, "全部完成");
  assert.equal(h.harness.uploadCount.value, 0);
  assert.equal(h.remoteFiles.value.length, 0);
});

test("401 pinRequired: 清码+弹框+暂停队列; 恢复后继续泵送", async () => {
  const h = makeHarness({
    responses: [
      { status: 401, body: { error: "需要配对码", pinRequired: true } },
      { status: 200, body: { ok: true, final: "b.txt", size: 2 } },
    ],
  });
  h.accessPin.value = "123456";
  h.harness.handleFiles([makeFile("a.txt", 1), makeFile("b.txt", 2)], { kind: "composer", targets: [] });
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(h.needPin.value, true, "401 弹配对框");
  assert.equal(h.state.droppedPin, 1, "旧码已清除");
  assert.equal(h.harness.uploadPinPaused.value, true, "队列已暂停");
  // 并发闸 3 > 本批 2: 两个都在途, 401 暂停挡的是"后续泵送"而非在途请求 ——
  // a.txt 401 打成 error, b.txt 已在途正常完成(产品语义: 在途请求各自见 401/200)
  assert.equal(h.uploads.value[0].status, "error", "401 文件打成 error");
  assert.equal(h.uploads.value[1].status, "done", "已在途文件不受暂停影响");
  // 配对成功路径恢复: 暂停期间新入队的文件不被泵送, 恢复后继续
  h.harness.handleFiles([makeFile("c.txt", 3)], { kind: "composer", targets: [] });
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(h.uploads.value[2].status, "waiting", "暂停中新文件停在等待");
  h.harness.uploadPinPaused.value = false;
  h.harness.pumpUploadQueue();
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(h.uploads.value[2].status, "done", "恢复后继续上传");
});

test("429 无 pinRequired(并发闸busy)不清码不暂停", async () => {
  const h = makeHarness({
    responses: [{ status: 429, body: { error: "上传并发过多，请稍后重试" } }],
  });
  h.accessPin.value = "123456";
  h.harness.handleFiles([makeFile("a.txt", 1)], { kind: "composer", targets: [] });
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(h.needPin.value, false);
  assert.equal(h.state.droppedPin, 0, "busy 429 不清码");
  assert.equal(h.harness.uploadPinPaused.value, false);
  assert.equal(h.uploads.value[0].status, "error");
});

test("同名自动改名: final 回写完整相对路径并移除重复远端卡", async () => {
  const h = makeHarness({
    responses: [{ status: 200, body: { ok: true, final: "docs/报告(1).pdf", size: 5 } }],
  });
  h.remoteFiles.value = [{ name: "docs/报告(1).pdf", size: 1, ts: 0 }];
  h.harness.handleFiles([makeFile("docs/报告.pdf", 5)], { kind: "composer", targets: [] });
  await new Promise((r) => setTimeout(r, 10));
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
    await new Promise((r) => setTimeout(r, 10));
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
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(h.uploads.value[0].status, "done");
});

test("重试查询若返回不完整完成回执，不误标成功也不重复上传", async () => {
  const file = makeFile("a.txt", 3);
  const h = makeHarness({
    responses: [{ status: 200, body: { ok: false } }],
    statusResponse: { ok: true, done: true, name: "a.txt", size: 2 },
  });
  h.harness.handleFiles([file], { kind: "composer", targets: [] });
  await new Promise((r) => setTimeout(r, 10));
  await h.harness.retryUpload(h.uploads.value[0]);
  assert.equal(h.uploads.value[0].status, "error");
  assert.equal(toRaw(h.uploads.value[0].file), file);
  assert.equal(h.uploadsSent.length, 1);
});

test("重试查询拿到完整完成回执后恢复成功，不重复上传", async () => {
  const file = makeFile("a.txt", 3);
  const h = makeHarness({
    responses: [{ status: 200, body: { ok: false } }],
    statusResponse: { ok: true, done: true, name: "a(1).txt", size: 3 },
  });
  h.harness.handleFiles([file], { kind: "composer", targets: [] });
  await new Promise((r) => setTimeout(r, 10));
  await h.harness.retryUpload(h.uploads.value[0]);
  assert.equal(h.uploads.value[0].status, "done");
  assert.equal(h.uploads.value[0].final, "a(1).txt");
  assert.equal(h.uploadsSent.length, 1);
});
