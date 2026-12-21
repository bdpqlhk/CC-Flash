#!/usr/bin/env python3
"""UX 深查：8 档视口截图 + 溢出/遮挡/触屏规格检查"""
import os, pathlib, sys

OUT = pathlib.Path("/tmp/ccflash-selftest"); OUT.mkdir(exist_ok=True)
PORT_FILE = pathlib.Path.home() / ".ccflash-port"
PORT = os.environ.get("CCFLASH_SELFTEST_PORT") or (PORT_FILE.read_text().strip() if PORT_FILE.exists() else "1688")
BASE_URL = f"http://127.0.0.1:{PORT}"
RES = []
def check(name, ok, detail=""):
    RES.append((name, bool(ok), detail))
    print(("PASS " if ok else "FAIL ") + name + (" | " + str(detail) if detail else ""))

from playwright.sync_api import sync_playwright

VIEWPORTS = [
    ("1280x840", 1280, 840, False, ""),
    ("1180x800", 1180, 800, False, ""),
    ("1000x800", 1000, 800, False, ""),
    ("900x800",  900,  800, False, ""),
    ("768x1024", 768, 1024, True,  "Mozilla/5.0 (iPad; CPU OS 16_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/16.0 Mobile/15E148 Safari/604.1"),
    ("560x700",  560,  700, True,  ""),
    ("393x852",  393,  852, True,  ""),
    ("320x700",  320,  700, True,  ""),
]

with sync_playwright() as p:
    browser = p.chromium.launch(headless=True)
    for label, w, h, touch, ua in VIEWPORTS:
        kw = dict(viewport={"width": w, "height": h}, locale="zh-CN",
                  reduced_motion="reduce" if label == "393x852" else "no-preference")
        if touch:
            kw["has_touch"] = True
            kw["user_agent"] = ua or "Mozilla/5.0 (Linux; Android 13; M2102J20SG) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120 Mobile Safari/537.36"
        ctx = browser.new_context(**kw)
        pg = ctx.new_page()
        pg.goto(f"{BASE_URL}/", wait_until="networkidle")
        pg.wait_for_timeout(900)
        pg.screenshot(path=str(OUT / f"ux-{label}.png"))
        ov = pg.evaluate("document.scrollingElement.scrollWidth - window.innerWidth")
        check(f"[{label}] 无横向溢出", ov <= 0, ov)
        # 输入栏贴底可见（不被遮/不被顶出）
        composer = pg.locator(".tx-composer")
        if composer.count():
            box = composer.bounding_box()
            vh = pg.evaluate("window.innerHeight")
            visible = box and box["y"] + box["height"] <= vh + 2 and box["y"] >= -2
            check(f"[{label}] 输入栏在视口内", visible, f"y={box['y'] if box else '-'}, vh={vh}")
        # 触屏档：16px 输入
        if touch and label in ("393x852", "320x700", "768x1024"):
            fs = pg.evaluate("parseFloat(getComputedStyle(document.querySelector('.tx-input')).fontSize)")
            check(f"[{label}] 触屏输入 16px", fs >= 16, fs)
        ctx.close()

    # 减弱动态效果上下文已用于 393 档（页面可正常渲染即通过）
    browser.close()

fails = [r for r in RES if not r[1]]
print(f"\n=== UX 深查: {len(RES)-len(fails)}/{len(RES)} 通过, {len(fails)} 失败 ===")
sys.exit(1 if fails else 0)
