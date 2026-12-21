#!/usr/bin/env python3
"""CC Flash 电脑浏览器端自测（分页感知 + 每轮唯一文件名 + 本轮作用域断言）"""
import json, os, pathlib, sys, time, urllib.request

OUT = pathlib.Path("/tmp/ccflash-selftest"); OUT.mkdir(exist_ok=True)
PORT_FILE = pathlib.Path.home() / ".ccflash-port"
PORT = os.environ.get("CCFLASH_SELFTEST_PORT") or (PORT_FILE.read_text().strip() if PORT_FILE.exists() else "1688")
BASE_URL = f"http://127.0.0.1:{PORT}"
RES = []
def check(name, ok, detail=""):
    RES.append((name, bool(ok), detail))
    print(("PASS " if ok else "FAIL ") + name + (" | " + str(detail) if detail else ""))

EPOCH = str(int(time.time()))[-6:]
BASE = f"中文自测-{EPOCH}.zip"          # 每轮唯一 → 首传不触发改名
html_name = f"页面自测-{EPOCH}.html"
f1 = OUT / BASE; f1.write_text("自测内容 A" * 100, encoding="utf-8")
html_f = OUT / html_name; html_f.write_text("<h1>x</h1>", encoding="utf-8")

_op = urllib.request.build_opener(urllib.request.ProxyHandler({}))
def api_chat():
    return json.loads(_op.open(_op_request(f"{BASE_URL}/api/chat"), timeout=8).read())
def _op_request(url):
    return urllib.request.Request(url)

from playwright.sync_api import sync_playwright

with sync_playwright() as p:
    browser = p.chromium.launch(headless=True)
    ctx = browser.new_context(viewport={"width": 1280, "height": 840}, locale="zh-CN")
    ctx.grant_permissions(["clipboard-read", "clipboard-write"], origin=BASE_URL)
    page = ctx.new_page()
    errors = []
    page.on("pageerror", lambda e: errors.append(str(e)))

    page.goto(f"{BASE_URL}/", wait_until="networkidle")
    page.wait_for_timeout(1200)
    page.screenshot(path=str(OUT / "p1-desktop-01-initial.png"))

    def ui_pick(path):
        # 必须走真实「＋ → 文件」入口：openPinnedChooser 会先绑定上传目标，
        # 直接 set_input_files(#fileInput) 拿不到 chooserPins，会被目标校验拒绝。
        page.locator(".tx-plus").click()
        with page.expect_file_chooser() as fc_info:
            page.locator(".tx-pa", has_text="文件").first.click()
        fc_info.value.set_files(path)

    running_txt = page.locator(".tx-room-head .chip-label").inner_text() if page.locator(".tx-room-head .chip-label").count() else ""
    check("服务运行中(chip)", "实时" in running_txt, running_txt)

    # 1. 上传唯一名文件
    ui_pick(str(f1))
    page.wait_for_timeout(2500)
    body = page.content()
    check("上传完成卡片出现", BASE in body)
    cnt = page.locator(".tx-file-entry b").first.inner_text() if page.locator(".tx-file-entry b").count() else "0"
    check("文件计数>0", int(cnt) >= 1, cnt)

    # 2. 聊天 Markdown
    page.fill(".tx-input", "# 标题一\n**加粗** 与 `代码`")
    page.keyboard.press("Enter")
    page.wait_for_timeout(1500)
    body = page.content()
    check("消息气泡出现", "tx-msg" in body)
    check("Markdown 渲染(标题)", "chat-h1" in body)
    check("Markdown 渲染(粗体+行内码)", "<strong>" in body and "chat-inline" in body)

    # 3. 引用最新消息 → 发送 → 删除被引用消息 → 本轮作用域断言
    page.keyboard.press("Escape")
    msgs = page.locator(".tx-msg")
    btn = msgs.last.locator(".tx-msg-acts button[title='引用']")
    if btn.count():
        btn.evaluate("el => el.click()")
        page.wait_for_timeout(300)
        check("引用条出现", page.locator(".tx-quoting").count() > 0)
        page.fill(".tx-input", "本轮引用测试")
        page.keyboard.press("Enter")
        page.wait_for_timeout(1500)
        check("引用气泡渲染(本轮消息带quote)", "tx-quote" in page.content())
        # 删除被引用的那条 = 倒数第二条
        msgs = page.locator(".tx-msg")
        target = msgs.nth(max(0, msgs.count() - 2))
        del_btn = target.locator(".tx-msg-acts button.danger")
        if del_btn.count():
            del_btn.evaluate("el => el.click()")
            page.locator(".app-confirm .btn-danger").wait_for(state="visible", timeout=5000)
            page.locator(".app-confirm .btn-danger").click()
            # Python 侧轮询（CSP 禁 wait_for_function 字符串求值）
            ui_cleared = False
            for _ in range(24):
                last_bubble = page.locator(".tx-msg").last
                if last_bubble.count() and last_bubble.locator(".tx-quote").count() == 0:
                    ui_cleared = True; break
                page.wait_for_timeout(250)
            check("删除后引用被级联清空(UI,本轮消息)", ui_cleared)
            server_cleared = False
            for _ in range(8):
                chat = api_chat()
                mine = [m for m in chat.get("messages", []) if m.get("message") == "本轮引用测试"]
                if mine and mine[-1].get("quote") is None:
                    server_cleared = True; break
                page.wait_for_timeout(400)
            check("删除后引用服务端已清(API,本轮消息)", server_cleared,
                  f"本轮消息quote={mine[-1].get('quote') if mine else '消息未找到'}")

    # 4. 同名再传 → (1) 顺延
    ui_pick(str(f1))
    page.wait_for_timeout(2500)
    check("同名自动顺延(1)", f"{BASE[:-4]}(1).zip" in page.content())

    # 5. 打开抽屉（唯一名文件最新 → 必在第 1 页）
    page.locator(".tx-file-entry button").first.click()
    page.wait_for_timeout(800)
    row = page.locator(".tx-frow").filter(has_text=BASE).first
    row.wait_for(state="visible", timeout=8000)
    check("抽屉可打开且本轮文件在第1页", row.count() > 0)
    page.screenshot(path=str(OUT / "p1-desktop-05-drawer.png"))

    # 6. 下载（DOM 直接触发；桌面按钮 hover 门控 + 缩略图同名 title）
    try:
        with page.expect_download(timeout=8000) as dl_info:
            row.locator("button[title='下载']").evaluate("el => el.click()")
        dl = dl_info.value
        save_to = OUT / dl.suggested_filename
        dl.save_as(str(save_to))
        check("下载触发并落盘", save_to.exists() and save_to.stat().st_size > 0, save_to.stat().st_size)
        check("下载内容一致", save_to.read_bytes() == f1.read_bytes())
    except Exception as e:
        check("下载触发并落盘", False, str(e)[:120])

    # 7. 分享链接（未开 PIN：直连地址入剪贴板；URL 路径段为百分号编码）
    try:
        from urllib.parse import quote as _quote
        row.locator("button.tx-share[title='分享']").evaluate("el => el.click()")
        clip = ""
        for _ in range(10):
            page.wait_for_timeout(400)
            clip = page.evaluate("navigator.clipboard.readText()")
            if "/api/download/" in clip: break
        ok_clip = (f"/api/download/{_quote(BASE)}" in clip) or (f"/api/download/{BASE}" in clip)
        check("分享链接入剪贴板", ok_clip, clip[:90])
    except Exception as e:
        check("分享链接入剪贴板", False, str(e)[:120])

    # 8. html 不提供内联预览（仅下载按钮）
    ui_pick(str(html_f)); page.wait_for_timeout(2000)
    hrow = page.locator(".tx-frow").filter(has_text=html_name).first
    hrow.wait_for(state="visible", timeout=8000)
    has_preview_btn = hrow.locator("button[title='预览']").count() > 0
    check("html 行无预览按钮(仅下载)", not has_preview_btn)

    # 9. WS 实时（第二页面发消息，第一页面即时可见）
    page2 = ctx.new_page()
    page2.goto(f"{BASE_URL}/", wait_until="networkidle")
    ws_text = f"WS 实时同步 {EPOCH}"
    page2.fill(".tx-input", ws_text)
    page2.keyboard.press("Enter")
    seen = False
    for _ in range(12):
        page.wait_for_timeout(300)
        if ws_text in page.content(): seen = True; break
    check("WS 实时：另一页面即时收到", seen)
    page2.close()

    # 10. 清空消息水位
    page.locator(".tx-clear-btn").click()
    page.wait_for_timeout(600)
    check("清空后时间线为空", page.locator(".tx-msg").count() == 0)
    page.fill(".tx-input", "水位后新消息")
    page.keyboard.press("Enter")
    page.wait_for_timeout(1500)
    txts = page.locator(".tx-msg").all_inner_texts()
    check("水位生效：仅新消息可见", len(txts) == 1 and "水位后新消息" in txts[0], txts)

    # 11. 删除本轮 html 文件（等目标行消失；分页补位不改行数）
    try:
        drow = page.locator(".tx-frow").filter(has_text=html_name).first
        drow.locator("button[title='删除']").evaluate("el => el.click()")
        page.locator(".app-confirm .btn-danger").wait_for(state="visible", timeout=5000)
        page.locator(".app-confirm .btn-danger").click()
        gone = False
        for _ in range(20):
            page.wait_for_timeout(400)
            if page.locator(".tx-frow").filter(has_text=html_name).count() == 0:
                gone = True; break
        check("删除文件后行消失", gone)
    except Exception as e:
        check("删除文件后行消失", False, str(e)[:120])

    # 12. 无横向溢出
    overflow = page.evaluate("document.scrollingElement.scrollWidth - window.innerWidth")
    check("无横向溢出(桌面)", overflow <= 0, overflow)

    check("无 JS 页面错误", len(errors) == 0, errors[:3])
    page.screenshot(path=str(OUT / "p1-desktop-99-final.png"))

    browser.close()

fails = [r for r in RES if not r[1]]
print(f"\n=== 第1遍(桌面浏览器): {len(RES)-len(fails)}/{len(RES)} 通过, {len(fails)} 失败 ===")
sys.exit(1 if fails else 0)
