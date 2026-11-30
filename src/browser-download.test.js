import test from "node:test";
import assert from "node:assert/strict";
import { downloadBlob } from "./browser-download.js";

function request(t) {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let xhr;
  class MockXHR {
    open(method, url) {
      assert.equal(method, "GET");
      assert.equal(url, "/file");
    }
    send() { xhr = this; }
    abort() { this.aborted = true; this.onabort(); this.onloadend(); }
    headers(status = 200) {
      this.readyState = 2;
      this.status = status;
      this.onreadystatechange();
    }
  }
  const previous = Object.getOwnPropertyDescriptor(globalThis, "XMLHttpRequest");
  globalThis.XMLHttpRequest = MockXHR;
  t.after(() => {
    if (previous) Object.defineProperty(globalThis, "XMLHttpRequest", previous);
    else delete globalThis.XMLHttpRequest;
  });
  const result = downloadBlob("/file", 100);
  return { xhr, result, tick: (ms) => t.mock.timers.tick(ms) };
}

test("headers and increasing byte counts extend the deadline beyond total duration", async (t) => {
  const { xhr, result, tick } = request(t);
  tick(90);
  xhr.headers();
  for (let loaded = 1; loaded <= 5; loaded++) {
    tick(90);
    xhr.onprogress({ loaded, lengthComputable: false });
  }
  xhr.response = new Blob(["hello"]);
  xhr.onload();
  xhr.onloadend();
  assert.deepEqual(await result, { status: 200, blob: xhr.response });
  tick(101);
  assert.ok(!xhr.aborted);
});

for (const stage of ["before headers", "before first byte", "after partial body"]) {
  test(`inactivity aborts ${stage}`, async (t) => {
    const { xhr, result, tick } = request(t);
    if (stage !== "before headers") xhr.headers();
    if (stage === "after partial body") xhr.onprogress({ loaded: 2 });
    tick(90);
    xhr.onprogress({ loaded: stage === "after partial body" ? 2 : 0 });
    tick(10);
    assert.ok(xhr.aborted);
    await assert.rejects(result, /stalled/);
  });
}

test("HTTP failure does not read the error body or request a retry", async (t) => {
  const { xhr, result } = request(t);
  xhr.headers(403);
  assert.deepEqual(await result, { status: 403 });
  assert.ok(xhr.aborted);
});

test("network failure releases the timer and allows a fresh-ticket fallback", async (t) => {
  const { xhr, result, tick } = request(t);
  xhr.onerror();
  xhr.onloadend();
  await assert.rejects(result, /interrupted/);
  tick(101);
  assert.ok(!xhr.aborted);
});
