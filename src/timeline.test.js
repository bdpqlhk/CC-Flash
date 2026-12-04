import test from "node:test";
import assert from "node:assert/strict";
import { mergeTimeline, uploadName } from "./timeline.js";

const chatHtml = (m) => `<p>${m.message}</p>`;
const msg = (id, text, ts, nick = "n") => ({ id, nickname: nick, message: text, timestamp: ts });
const now = 1000;

test("mergeTimeline: 清空水位/事件去重/本地上传抑制", () => {
  const items = mergeTimeline({
    chatMsgs: [msg(1, "保留", 1000), msg(2, "已清空", 500)],
    clearedTs: 700,
    chatHtml,
    fileEvents: [
      { name: "a.pdf", size: 1, timestamp: 1100, uploader: "x" },
      { name: "a.pdf", size: 1, timestamp: 1200, uploader: "x" },   // 同名取最新
    ],
    uploads: [],
    remoteFiles: [{ key: "r1", ts: 1300, name: "a.pdf", size: 1 }],  // 事件优先, 不重复
    pendingPeerOutcomes: [],
    directReceipts: [],
  });
  const kinds = items.map((i) => i.kind);
  assert.ok(!items.some((i) => i.ts <= 700), "水位前消息应被跳过");
  const remotes = items.filter((i) => i.kind === "remote");
  assert.equal(remotes.length, 1, "事件+快照同名只出一张卡");
  assert.equal(remotes[0].r.uploader, "x");
});

test("mergeTimeline: 本机上传抑制远端卡与批量分组", () => {
  const uploads = [
    { id: "u1", batch: "b1", batchSize: 5, t0: 1200, status: "uploading", name: "batch/1.zip", final: "" },
    { id: "u2", batch: "b1", batchSize: 5, t0: 1201, status: "uploading", name: "batch/2.zip", final: "" },
    { id: "u3", batch: "b1", batchSize: 5, t0: 1202, status: "uploading", name: "batch/3.zip", final: "" },
    { id: "u4", batch: "b1", batchSize: 5, t0: 1203, status: "uploading", name: "batch/4.zip", final: "" },
    { id: "u9", batch: "", t0: 1250, status: "done", name: "solo.txt", final: "solo.txt" },
  ];
  const items = mergeTimeline({
    chatMsgs: [], clearedTs: 0, chatHtml,
    fileEvents: [{ name: "batch/1.zip", size: 1, timestamp: 1300, uploader: "self" }],
    uploads,
    remoteFiles: [],
    pendingPeerOutcomes: [],
    directReceipts: [],
  });
  const groups = items.filter((i) => i.kind === "group");
  assert.equal(groups.length, 1, "batchSize>3 合成组卡");
  assert.equal(groups[0].items.length, 4);
  // b1 为在途: 即便 fileEvents 有同名也不出远端卡(本地上传抑制)
  assert.ok(!items.some((i) => i.kind === "remote" && i.r.name === "batch/1.zip"));
  const solos = items.filter((i) => i.kind === "file");
  assert.equal(solos.length, 1, "非批量单卡");
  assert.equal(uploadName(solos[0].u), "solo.txt");
});

test("mergeTimeline: 清空水位前完成卡跳过, 在途保留", () => {
  const uploads = [
    { id: "u1", batch: "", t0: 100, status: "done", name: "old.txt", final: "" },
    { id: "u2", batch: "", t0: 200, status: "uploading", name: "new.txt", final: "" },
  ];
  const items = mergeTimeline({
    chatMsgs: [], clearedTs: 150, chatHtml, fileEvents: [], uploads,
    remoteFiles: [], pendingPeerOutcomes: [], directReceipts: [],
  });
  assert.ok(!items.some((i) => i.kind === "file" && i.u.name === "old.txt"), "水位前完成卡跳过");
  assert.ok(items.some((i) => i.kind === "file" && i.u.name === "new.txt"), "在途卡保留");
});
