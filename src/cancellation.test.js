import test from "node:test";
import assert from "node:assert/strict";
import { checkCancellation, interruptUpload } from "./cancellation.js";
import { fileReceipt } from "./peer-send.js";

test("abort marks the outcome unknown before synchronous transport callbacks", () => {
  const row = { status: "uploading", uploadId: "attempt", file: {}, size: 0 };
  let observed;
  row.xhr = { abort() { observed = [row.status, row.file, row.xhr]; } };
  interruptUpload(row);
  assert.deepEqual(observed, ["unknown", null, null]);
  assert.equal(row.uploadId, "attempt");
});

test("miss, lookup failure and invalid receipts leave the attempt available for a later confirmation", async () => {
  const row = { status: "unknown", size: 0 };
  const check = lookup => checkCancellation(row, lookup, () => row.status === "unknown", name => {
    row.status = "done";
    row.final = name;
  });
  const receipt = { ok: true, done: true, publicationVerified: true, name: "folder/copy(1)", size: 0 };
  for (const lookup of [() => null, () => Promise.reject(new Error("offline")),
    () => fileReceipt({ ...receipt, size: 1 }, 0, true),
    () => fileReceipt({ ...receipt, name: "../other" }, 0, true)]) {
    await check(lookup);
    assert.equal(row.status, "unknown");
    assert.equal(row.checking, false);
    assert.ok(row.message);
  }
  await check(() => fileReceipt(receipt, row.size, true));
  assert.equal(row.status, "done");
  assert.equal(row.final, receipt.name);
});

test("checks are single-flight and a stale response cannot confirm an attempt", async () => {
  const row = {};
  let current = true, release, calls = 0, confirmed = 0;
  const check = () => checkCancellation(row, () => {
    calls++;
    return new Promise(resolve => { release = resolve; });
  }, () => current, () => confirmed++);
  const pending = check();
  await check();
  current = false;
  release("late");
  await pending;
  assert.equal(calls, 1);
  assert.equal(confirmed, 0);
  assert.equal(row.checking, false);
});
