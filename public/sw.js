// 仅生产构建注入。未构建的模板不能替换已安装的壳。
const { version, shell } = /* BUILD */ null;
const cacheName = `ccflash-shell-${version}`;
const owned = /^ccflash-shell-(?:v6|[a-f0-9]{64})$/;

self.addEventListener("install", (event) => {
  event.waitUntil((async () => {
    // addAll 原子写入；完整性校验也能拦下部署中途的错版 HTML 和 200 兜底页。
    const requests = Object.entries(shell).map(([path, integrity]) =>
      new Request(path, { cache: "reload", redirect: "error", integrity })
    );
    const existed = await caches.has(cacheName);
    const cache = await caches.open(cacheName);
    try {
      await cache.addAll(requests);
    } catch (error) {
      if (!existed) await caches.delete(cacheName);
      throw error;
    }
    await self.skipWaiting();
  })());
});

self.addEventListener("activate", (event) => {
  event.waitUntil((async () => {
    // 保留上一版供尚未刷新的标签页加载旧 hash 分块。
    const old = (await caches.keys()).filter((key) => owned.test(key) && key !== cacheName);
    await Promise.all(old.slice(0, -1).map((key) => caches.delete(key)));
    await self.clients.claim();
  })());
});

self.addEventListener("fetch", (event) => {
  const request = event.request;
  const { origin, pathname } = new URL(request.url);
  if (request.method !== "GET" || origin !== self.location.origin ||
      /^\/(?:api|ws)(?:\/|$)/.test(pathname)) return;

  // 不用网络 HTML 单独覆盖当前壳；只在新版本完整安装后切换。
  const navigation = request.mode === "navigate" && !pathname.includes(".");
  const path = navigation || pathname === "/index.html" ? "/" : pathname;
  if (shell[path]) {
    event.respondWith(caches.match(path, { cacheName }).then((hit) => hit || fetch(request)));
  } else if (path.startsWith("/assets/")) {
    event.respondWith((async () => {
      const previous = (await caches.keys()).find((key) => owned.test(key) && key !== cacheName);
      const hit = previous && await caches.match(path, { cacheName: previous });
      return hit || fetch(request);
    })());
  }
});
