import test from "node:test";
import assert from "node:assert/strict";
import { createShareTicketCache } from "./share-ticket-cache.js";

const file = { name: "report", size: 10, modified: 100 };
const other = { ...file, name: "photo" };

for (const change of [{ size: 11 }, { modified: 101 }]) {
  test(`refresh drops the replaced file's ticket on ${Object.keys(change)[0]} change only`, async () => {
    const cache = createShareTicketCache(async name => `${name}-ticket`);
    await cache.prefetch(file.name);
    await cache.prefetch(other.name);
    cache.reconcile([file, other], [{ ...other }, { ...file, ...change }]);
    assert.equal(cache.take(file.name), null);
    assert.equal(cache.take(other.name), "photo-ticket");
    assert.equal(cache.take(other.name), null);
  });
}

for (const invalidate of [
  cache => cache.reconcile([file], [{ ...file, modified: 101 }]),
  cache => cache.reconcile([file], []),
  cache => cache.clear(),
]) {
  test(`late responses cannot repopulate or unlock a new prefetch: ${invalidate}`, async () => {
    const requests = [];
    const cache = createShareTicketCache(() => new Promise(resolve => requests.push(resolve)));
    const stale = cache.prefetch(file.name);
    const cold = cache.issueCurrent(file.name);
    invalidate(cache);
    const replacement = cache.prefetch(file.name);
    assert.equal(requests.length, 3);
    requests[0]("stale");
    requests[1]("stale-cold");
    await stale;
    assert.equal(await cold, null);
    assert.equal(cache.take(file.name), null);
    await cache.prefetch(file.name);
    assert.equal(requests.length, 3);
    requests[2]("fresh");
    await replacement;
    assert.equal(cache.take(file.name), "fresh");
  });
}

test("unchanged refresh retains a pending ticket until its TTL", async () => {
  let time = 0, calls = 0;
  const cache = createShareTicketCache(async () => String(++calls), 100, () => time);
  const pending = cache.prefetch(file.name);
  cache.reconcile([file], [{ ...file }]);
  await pending;
  await cache.prefetch(file.name);
  assert.equal(calls, 1);
  time = 100;
  assert.equal(cache.take(file.name), null);
  await cache.prefetch(file.name);
  assert.equal(cache.take(file.name), "2");
});
