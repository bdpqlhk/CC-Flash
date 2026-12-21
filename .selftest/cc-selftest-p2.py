#!/usr/bin/env python3
"""CC Flash 自测 第 2 遍：手机浏览器(iPhone 393×852 触屏) + iPad(820×1180) 视口"""
import os, pathlib, sys

OUT = pathlib.Path("/tmp/ccflash-selftest"); OUT.mkdir(exist_ok=True)
PORT_FILE = pathlib.Path.home() / ".ccflash-port"
PORT = os.environ.get("CCFLASH_SELFTEST_PORT") or (PORT_FILE.read_text().strip() if PORT_FILE.exists() else "1688")
BASE_URL = f"http://127.0.0.1:{PORT}"
RES = []
def check(name, ok, detail=""):
    RES.append((name, bool(ok), detail))
    print(("PASS " if ok else "FAIL ") + name + (" | " + str(detail) if detail else ""))

fm = OUT / "手机端照片-聚会合影.txt"; fm.write_text("手机上传内容 M" * 200, encoding="utf-8")
fi = OUT / "平板端纪要.txt"; fi.write_text("iPad 上传内容 T" * 200, encoding="utf-8")

from playwright.sync_api import sync_playwright


def ui_pick(page, path):
    # 走真实「＋ → 文件」入口，确保 openPinnedChooser 先绑定上传目标；
    # 直接 set_input_files(#fileInput) 不会经过 chooserPins，会被目标校验拒绝。
    page.locator(".tx-plus").click()
    with page.expect_file_chooser() as fc_info:
        page.locator(".tx-pa", has_text="文件").first.click()
    fc_info.value.set_files(path)

with sync_playwright() as p:
    browser = p.chromium.launch(headless=True)

    # ---------- iPhone 触屏 ----------
    iphone = p.devices["iPhone 13"]
    ctx = browser.new_context(**iphone, locale="zh-CN")
    page = ctx.new_page()
    overflows = []
    page.goto(f"{BASE_URL}/", wait_until="networkidle")
    page.wait_for_timeout(1200)
    page.screenshot(path=str(OUT / "p2-mobile-01-initial.png"))

    check("手机浏览器无底部四页标签(设计口径)", page.locator(".mobile-tabs").count() == 0)
    check("触屏标记 is-touch", page.evaluate("document.documentElement.classList.contains('is-touch')"))

    # 输入框字号 ≥16px（防 iOS 聚焦自动放大）
    fs = page.evaluate("parseFloat(getComputedStyle(document.querySelector('.tx-input')).fontSize)")
    check("触屏输入框 16px", fs >= 16, fs)

    # 上传
    ui_pick(page, str(fm))
    page.wait_for_timeout(2500)
    check("手机上传完成", "手机端照片-聚会合影" in page.content())
    page.screenshot(path=str(OUT / "p2-mobile-02-uploaded.png"))

    # 发送消息
    page.fill(".tx-input", "手机浏览器消息测试")
    page.locator(".tx-send").click()
    page.wait_for_timeout(1500)
    check("手机发送成功", "手机浏览器消息测试" in page.content())

    # 共享文件 sheet（顶部文件夹按钮 → sheet 打开 → 完成关闭）
    page.locator(".tx-file-entry button").first.click()
    page.wait_for_timeout(800)
    sheet_on = page.locator(".tx-files.sheet.open").count() > 0
    check("文件 sheet 打开(open 态)", sheet_on)
    page.screenshot(path=str(OUT / "p2-mobile-03-filesheet.png"))
    close_btn = page.locator(".tx-files-close")
    if close_btn.count():
        close_btn.first.click()
        page.wait_for_timeout(500)

    # 关键触控目标 ≥ 40px（发送按钮/＋按钮）
    h_send = page.evaluate("document.querySelector('.tx-send')?.getBoundingClientRect().height || 0")
    h_plus = page.evaluate("document.querySelector('.tx-plus')?.getBoundingClientRect().height || 0")
    check("发送按钮热区≥40px", h_send >= 40, h_send)
    check("＋按钮热区≥40px", h_plus >= 40, h_plus)

    ov = page.evaluate("document.scrollingElement.scrollWidth - window.innerWidth")
    check("手机无横向溢出", ov <= 0, ov)

    # iOS 视口变量存在（visualViewport 跟随）
    vh = page.evaluate("getComputedStyle(document.documentElement).getPropertyValue('--app-vh')")
    check("--app-vh 变量已同步", bool(vh.strip()), vh)
    ctx.close()

    # ---------- iPad ----------
    ipad = browser.new_context(viewport={"width": 820, "height": 1180}, has_touch=True,
                               user_agent="Mozilla/5.0 (iPad; CPU OS 16_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/16.0 Mobile/15E148 Safari/604.1",
                               locale="zh-CN")
    ip = ipad.new_page()
    ip.goto(f"{BASE_URL}/", wait_until="networkidle")
    ip.wait_for_timeout(1000)
    ip.screenshot(path=str(OUT / "p2-ipad-01.png"))
    fs2 = ip.evaluate("parseFloat(getComputedStyle(document.querySelector('.tx-input')).fontSize)")
    check("iPad 输入框 16px(触屏 UA)", fs2 >= 16, fs2)
    ui_pick(ip, str(fi))
    ip.wait_for_timeout(2500)
    check("iPad 上传完成", "平板端纪要" in ip.content())
    ov2 = ip.evaluate("document.scrollingElement.scrollWidth - window.innerWidth")
    check("iPad 无横向溢出", ov2 <= 0, ov2)
    ip.screenshot(path=str(OUT / "p2-ipad-02-uploaded.png"))
    ipad.close()

    browser.close()

fails = [r for r in RES if not r[1]]
print(f"\n=== 第2遍(手机+iPad 视口): {len(RES)-len(fails)}/{len(RES)} 通过, {len(fails)} 失败 ===")
sys.exit(1 if fails else 0)
