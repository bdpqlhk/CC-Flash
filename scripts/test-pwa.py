"""npm run build && python3 scripts/test-pwa.py <evidence-directory>"""
import re
import subprocess
import sys
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread

from playwright.sync_api import sync_playwright


class Static(SimpleHTTPRequestHandler):
    def __init__(self, conn, addr, server):
        super().__init__(conn, addr, server, directory=str(server.root))

    def log_message(self, *args):
        pass

    def end_headers(self):
        self.send_header("Cache-Control", "no-store")
        super().end_headers()

    def do_GET(self):
        if self.path == "/api/probe":
            self.path = "/modern.js"  # 真实 200，离线仍须失败
        elif self.path == self.server.fault:
            if self.path != "/":
                return self.send_error(404)
            self.directory = str(old)  # 部署错位：新 SW 读到旧 HTML
        super().do_GET()


def entries(root):
    html = (root / "index.html").read_text()
    return re.findall(r'"(/assets/[^"]+\.(?:js|css))"', html)


def update(page, expected):
    page.evaluate("""async () => {
      const reg = await navigator.serviceWorker.ready;
      window.result = '';
      reg.addEventListener('updatefound', () => {
        const w = reg.installing;
        w.onstatechange = () => window.result = w.state;
      }, {once:true});
      await reg.update();
    }""")
    page.wait_for_function("['redundant','activated'].includes(window.result)")
    assert page.evaluate("window.result") == expected


def run(browser, server, width, height, fault, tag):
    server.root, server.fault = old, None
    ctx = browser.new_context(viewport=dict(width=width, height=height), is_mobile=width < 600)
    page = ctx.new_page()
    page.goto(f"http://127.0.0.1:{server.server_port}/")
    page.wait_for_function("!!navigator.serviceWorker.controller")
    page.evaluate("caches.open('ccflash-shell-other').then(c => c.put('/', new Response('other')))")
    assert page.evaluate("fetch('/api/probe').then(r=>r.ok)")
    before = page.evaluate("caches.keys()")

    def offline(root, stage):
        ctx.set_offline(True)
        assert page.reload().from_service_worker
        page.wait_for_selector("#app[data-v-app] > *")
        assert page.evaluate("!!document.querySelector('link[rel=stylesheet]').sheet")
        assert page.locator("script[type=module]").get_attribute("src") in entries(root)
        assert page.evaluate("fetch('/api/probe').then(()=>false,()=>true)")
        assert page.evaluate("caches.match('/api/probe').then(r=>!r)")
        page.screenshot(path=out / f"{tag}-{stage}.png")
        ctx.set_offline(False)

    offline(old, "installed")
    server.root, server.fault = current, fault
    update(page, "redundant")
    assert page.evaluate("caches.keys()") == before
    offline(old, "fallback")
    server.fault = None
    update(page, "activated")
    ctx.set_offline(True)
    assert page.evaluate("url=>fetch(url).then(r=>r.ok)", entries(old)[0])
    offline(current, "updated")
    keys = page.evaluate("caches.keys()")
    assert set(before) < set(keys)
    paths = page.evaluate("""async name => (await (await caches.open(name)).keys())
        .map(r => new URL(r.url).pathname)""", keys[-1])
    assert {"/", "/gate.js", "/modern.js", *("/"+str(p.relative_to(current))
            for p in (current / "assets").glob("*"))} <= set(paths)
    print(tag, width, height, fault, "PASS installed → redundant → activated", len(paths), keys)
    ctx.close()


if __name__ == "__main__":
    out = Path(sys.argv[1])
    current, old = Path("dist"), out / "previous"
    subprocess.run(["node", "-e", """
      import('vite').then(({build}) => build({ logLevel:'error', build:{outDir:process.argv[1], rollupOptions:{
        output:{entryFileNames:'assets/old-[hash].js',assetFileNames:'assets/old-[hash][extname]'}
      }}}));
    """, str(old)], check=True)
    assert entries(old) != entries(current)
    with ThreadingHTTPServer(("127.0.0.1", 0), Static) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch()
        print("Chromium", browser.version, entries(old), entries(current))
        for i, fault in enumerate([*entries(current), "/"], 1):
            for w, h in [(1440, 900), (390, 844)]:
                run(browser, server, w, h, fault, f"{i}-{w}")
        browser.close()
        server.shutdown()
