import { test } from "node:test";
import assert from "node:assert/strict";
import { ref, computed } from "vue";
import { useSeenWatermark } from "./app/useSeenWatermark.js";

function setup({ msgs = [], covered = false, atBottom = true, visibility = "visible", focus = true } = {}) {
  const chatMsgs = ref(msgs);
  const chatCovered = computed(() => covered);
  const bottom = ref(atBottom);
  const wm = useSeenWatermark({
    chatMsgs, chatCovered, atBottom: bottom,
    visibility: () => visibility, hasFocus: () => focus,
  });
  return { wm, chatMsgs, bottom };
}

test("unread: 只统计 id 大于已读水位的消息", () => {
  const { wm, chatMsgs } = setup({ msgs: [{ id: 1 }, { id: 2 }, { id: 3 }] });
  wm.seenChatId.value = 1;
  assert.equal(wm.unread.value, 2);
  wm.seenChatId.value = 3;
  assert.equal(wm.unread.value, 0);
  chatMsgs.value = [...chatMsgs.value, { id: 9 }];
  assert.equal(wm.unread.value, 1);
});

test("setSeenToLatest: 追平到最后一条; 空数组归零", () => {
  const { wm, chatMsgs } = setup({ msgs: [{ id: 5 }, { id: 8 }] });
  wm.setSeenToLatest();
  assert.equal(wm.seenChatId.value, 8);
  chatMsgs.value = [];
  wm.setSeenToLatest();
  assert.equal(wm.seenChatId.value, 0);
});

test("markChatSeen: 被弹层遮住/页面隐藏/失焦/上翻历史 都不追平", () => {
  for (const [label, patch] of [
    ["遮住", { covered: true }],
    ["隐藏", { visibility: "hidden" }],
    ["失焦", { focus: false }],
    ["上翻", { atBottom: false }],
  ]) {
    const { wm } = setup({ msgs: [{ id: 7 }], ...patch });
    wm.markChatSeen();
    assert.equal(wm.seenChatId.value, 0, label);
  }
});

test("markChatSeen: 前台贴底无遮挡时追平", () => {
  const { wm } = setup({ msgs: [{ id: 7 }] });
  wm.markChatSeen();
  assert.equal(wm.seenChatId.value, 7);
});

test("fmtUnread: 99+ 封顶", () => {
  const { wm } = setup();
  assert.equal(wm.fmtUnread(1), "1");
  assert.equal(wm.fmtUnread(99), "99");
  assert.equal(wm.fmtUnread(120), "99+");
});

test("resetSeen: 服务端 id 回退时清零水位", () => {
  const { wm } = setup({ msgs: [{ id: 7 }] });
  wm.setSeenToLatest();
  wm.resetSeen();
  assert.equal(wm.seenChatId.value, 0);
});
