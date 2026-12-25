import { test } from "node:test";
import assert from "node:assert/strict";
import { ref } from "vue";
import { useXfyunVoice } from "./app/useXfyunVoice.js";

async function setup(t) {
  const sockets = [];
  const stopTrack = t.mock.fn();
  const source = { connect() {}, disconnect: t.mock.fn() };
  const processor = { connect() {}, disconnect: t.mock.fn() };
  const closeAudio = t.mock.fn(async () => {});
  const page = new EventTarget();
  function stubGlobal(name, value) {
    const descriptor = Object.getOwnPropertyDescriptor(globalThis, name);
    Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
    t.after(() => {
      if (descriptor) Object.defineProperty(globalThis, name, descriptor);
      else delete globalThis[name];
    });
  }
  stubGlobal("window", page);
  stubGlobal("navigator", {
    mediaDevices: { getUserMedia: async () => ({ getTracks: () => [{ stop: stopTrack }] }) },
  });
  stubGlobal("AudioContext", class {
    createMediaStreamSource() { return source; }
    createScriptProcessor() { return processor; }
    close = closeAudio;
  });
  stubGlobal("WebSocket", class {
    static OPEN = 1;
    readyState = 0;
    send = t.mock.fn();
    constructor() { sockets.push(this); }
    open() { this.readyState = 1; this.onopen(); }
    close() { this.readyState = 3; this.onclose(); }
    message(frame) { this.onmessage({ data: JSON.stringify(frame) }); }
    result(text, type = "1") {
      this.message({ msg_type: "result", data: { cn: { st: {
        type, rt: [{ ws: [{ cw: [{ w: text }] }] }],
      } } } });
    }
  });
  t.mock.timers.enable({ apis: ["setTimeout"] });

  const chatInput = ref("Draft: ");
  const voice = useXfyunVoice({ chatInput, voiceWsUrl: () => "ws://voice.invalid", cfg: ref({ msgMax: 100 }) });
  const onFinished = t.mock.fn();
  t.after(() => voice.dispose());
  const start = async () => {
    await voice.start({ onFinished });
    const socket = sockets.at(-1);
    socket.open();
    return socket;
  };
  const socket = await start();
  return {
    voice, page, socket, start, chatInput, processor, source, stopTrack, closeAudio,
    outcomes: () => onFinished.mock.calls.map(({ arguments: args }) => args),
  };
}

test("voice Stop releases media immediately and accepts final text until end/done", async (t) => {
  const h = await setup(t);
  h.socket.result("partial");
  const queuedAudio = h.processor.onaudioprocess;
  h.voice.stop();
  h.voice.stop();
  assert.equal(h.voice.xfyunListening.value, false);
  assert.equal(h.processor.onaudioprocess, null);
  assert.equal(h.processor.disconnect.mock.callCount(), 1);
  assert.equal(h.source.disconnect.mock.callCount(), 1);
  assert.equal(h.stopTrack.mock.callCount(), 1);
  assert.equal(h.closeAudio.mock.callCount(), 1);
  assert.equal(h.socket.readyState, WebSocket.OPEN);
  queuedAudio({ inputBuffer: { getChannelData: () => new Float32Array(1) } });
  assert.deepEqual(h.socket.send.mock.calls.map(({ arguments: args }) => args), [["stop"]]);

  h.socket.result("final", "0");
  h.socket.message({ type: "end", reason: "done" });
  t.mock.timers.tick(8000);
  assert.equal(h.chatInput.value, "Draft: final");
  assert.equal(h.socket.readyState, 3);
  assert.deepEqual(h.outcomes(), []);
});

const sendError = "语音数据未能完整发送至识别服务，请重试";
for (const [label, terminate, expected] of [
  ["server xf_send", (s) => s.message({ type: "error", code: "xf_send", message: sendError }), ["error", sendError]],
  ["unexpected end", (s) => s.message({ type: "end", reason: "read_err" }), ["closed"]],
  ["socket close", (s) => s.close(), ["closed"]],
]) {
  test(`voice drain reports ${label} once and retains heard text`, async (t) => {
    const h = await setup(t);
    h.socket.result("heard");
    h.voice.stop();
    terminate(h.socket);
    t.mock.timers.tick(8000);
    h.socket.close();
    assert.deepEqual(h.outcomes(), [expected]);
    assert.equal(h.chatInput.value, "Draft: heard");
    assert.equal(h.socket.readyState, 3);
  });
}

test("voice drain times out as incomplete and retains text received while draining", async (t) => {
  const h = await setup(t);
  h.voice.stop();
  h.socket.result("heard");
  t.mock.timers.tick(7999);
  assert.deepEqual(h.outcomes(), []);
  assert.equal(h.socket.readyState, WebSocket.OPEN);
  t.mock.timers.tick(1);
  assert.equal(h.outcomes().length, 1);
  assert.equal(h.outcomes()[0][0], "error");
  assert.match(h.outcomes()[0][1], /超时/);
  assert.equal(h.chatInput.value, "Draft: heard");
  assert.equal(h.socket.readyState, 3);
});

test("voice end/no_audio after Stop is silent", async (t) => {
  const h = await setup(t);
  h.voice.stop();
  h.socket.message({ type: "end", reason: "no_audio" });
  t.mock.timers.tick(8000);
  assert.equal(h.socket.readyState, 3);
  assert.equal(h.chatInput.value, "Draft: ");
  assert.deepEqual(h.outcomes(), []);
});

test("voice pagehide abandons a drain silently and permits restarting", async (t) => {
  const h = await setup(t);
  h.socket.result("heard");
  h.voice.stop();
  h.page.dispatchEvent(new Event("pagehide"));
  assert.equal(h.socket.readyState, 3);
  const next = await h.start();
  h.socket.message({ type: "error", code: "xf_send", message: sendError });
  t.mock.timers.tick(8000);
  assert.equal(next.readyState, WebSocket.OPEN);
  assert.equal(h.chatInput.value, "Draft: heard");
  assert.deepEqual(h.outcomes(), []);
});
