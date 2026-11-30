import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { Script } from "node:vm";
import { ref, watch } from "vue";
import { babelParse, parse } from "vue/compiler-sfc";

// Run the component's draft watcher and sendChat together without starting
// the unrelated Tauri services, polling or UI. Observe IDs at the POST boundary.
const app = readFileSync(new URL("./App.vue", import.meta.url), "utf8");
const setup = parse(app).descriptor.scriptSetup.content;
const { body } = babelParse(setup, { sourceType: "module" }).program;
const draft = body.find(n => n.declarations?.some(d => d.id.name === "chatDraftId"));
const send = body.find(n => n.type === "FunctionDeclaration" && n.id.name === "sendChat");
const roomSend = new Script(setup.slice(draft.start, send.end) + "\nsendChat", { filename: "App.vue:room-send" });

function composer() {
  const chatInput = ref("hello");
  const quoting = ref(null);
  const posts = [];
  const noop = () => {};
  const sendChat = roomSend.runInNewContext({
    watch, chatInput, quoting, sending: ref(false), sendTargets: ref([]),
    cfg: ref({ msgMax: 100 }), curNick: ref("me"), mySenderId: ref("sender"),
    apiBase: ref(""), API: { chat: "/api/chat" }, window: { crypto: globalThis.crypto },
    saveNick: noop, atBottom: ref(true), jumpCount: ref(0), loadChat: noop,
    nextTick: noop, scrollChats: noop, setTimeout: noop, showToast: noop,
    apiFetch: (_, { body }) => new Promise(resolve => {
      posts.push({ payload: JSON.parse(body), reply: data => resolve(Response.json(data)) });
    }),
  });
  function submit() {
    const count = posts.length;
    const done = sendChat();
    assert.equal(posts.length, count + 1);
    const post = posts[count];
    assert.ok(post.payload.clientId);
    return { ...post, done };
  }
  return { chatInput, quoting, submit };
}

test("room retry keeps its ID without a receipt; sending identical text after success gets a new ID", async () => {
  const { chatInput, submit } = composer();
  const first = submit();
  first.reply({ ok: true }); // HTTP 200 without a stored message ID is ambiguous.
  await first.done;
  assert.equal(chatInput.value, "hello");

  const retry = submit();
  assert.deepEqual(retry.payload, first.payload);
  retry.reply({ ok: true, id: 1 });
  await retry.done;
  assert.equal(chatInput.value, "");

  chatInput.value = "hello";
  const next = submit();
  assert.notEqual(next.payload.clientId, first.payload.clientId);
  next.reply({ ok: true, id: 2 });
  await next.done;
});

for (const edit of ["text", "quote"]) {
  test(`a late room receipt preserves a ${edit}-edited draft and its next send gets a fresh ID`, async () => {
    const { chatInput, quoting, submit } = composer();
    quoting.value = { id: 1, message: "first" };
    const pending = submit();
    if (edit === "text") {
      chatInput.value = "retyping";
      chatInput.value = "hello"; // Same final content, but an intentional edit.
    } else {
      quoting.value = { id: 2, message: "second" };
    }
    const expectedQuote = quoting.value;
    pending.reply({ ok: true, id: 3 });
    await pending.done;
    assert.equal(chatInput.value, "hello");
    assert.equal(quoting.value, expectedQuote);

    const next = submit();
    assert.notEqual(next.payload.clientId, pending.payload.clientId);
    assert.deepEqual(next.payload.quote, expectedQuote);
    next.reply({ ok: true, id: 4 });
    await next.done;
  });
}
