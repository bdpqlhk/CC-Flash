#!/usr/bin/env python3
"""Browser smoke for the V6 remote workspace preview.

Run through webapp-testing/scripts/with_server.py so port 5173 is owned by the
helper. The preview path is development-only and never exposed in production.
"""

from __future__ import annotations

import os
import sys
from pathlib import Path

from playwright.sync_api import Page, sync_playwright


BASE_URL = os.environ.get("CCFLASH_V6_UI_URL", "http://localhost:5173")
ROOT = Path(__file__).resolve().parents[1]
OUT_DIR = ROOT / "docs" / "assets" / "screenshots" / "v6"


def assert_no_horizontal_overflow(page: Page, label: str) -> None:
    metrics = page.evaluate(
        """() => ({
          viewport: window.innerWidth,
          document: document.documentElement.scrollWidth,
          body: document.body.scrollWidth,
        })"""
    )
    widest = max(metrics["document"], metrics["body"])
    if widest > metrics["viewport"] + 1:
        raise AssertionError(
            f"{label}: horizontal overflow {widest}px > viewport {metrics['viewport']}px"
        )


def assert_mobile_targets(page: Page) -> None:
    small = page.evaluate(
        """() => Array.from(document.querySelectorAll("button"))
          .filter((node) => {
            const style = getComputedStyle(node);
            const rect = node.getBoundingClientRect();
            return style.display !== "none" && style.visibility !== "hidden"
              && rect.width > 0 && rect.height > 0 && !node.disabled;
          })
          .map((node) => ({
            text: (node.textContent || "").trim().slice(0, 32),
            height: node.getBoundingClientRect().height,
          }))
          .filter((item) => item.height < 44)"""
    )
    if small:
        raise AssertionError(f"mobile touch targets below 44px: {small}")


def goto_preview(page: Page, query: str) -> None:
    page.goto(f"{BASE_URL}/?remotePreview=1{query}", wait_until="networkidle")
    page.locator(".remote-workspace").wait_for(state="visible")
    page.locator(".rw-spinner").wait_for(state="detached", timeout=10_000)


def set_theme(page: Page, theme: str, mode: str) -> None:
    page.evaluate(
        """([theme, mode]) => {
          if (theme === "default") delete document.documentElement.dataset.theme;
          else document.documentElement.dataset.theme = theme;
          document.documentElement.dataset.mode = mode;
        }""",
        [theme, mode],
    )
    page.wait_for_timeout(120)


def main() -> int:
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    console_errors: list[str] = []
    page_errors: list[str] = []

    def record_console(message) -> None:
        if message.type != "error":
            return
        text = message.text
        # Vite preview has no local CC Flash API. The surrounding app still
        # probes files/chat, so only ignore those expected preview 500s.
        expected = (
            "status of 500" in text
            or "文件列表加载失败" in text
            or "消息加载失败" in text
        )
        if not expected:
            console_errors.append(text)

    with sync_playwright() as playwright:
        browser = playwright.chromium.launch(headless=True)
        context = browser.new_context(viewport={"width": 1440, "height": 1000})
        page = context.new_page()
        page.on("console", record_console)
        page.on("pageerror", lambda error: page_errors.append(str(error)))

        goto_preview(page, "")
        page.get_by_text("服务在线 · 局域网可达", exact=False).wait_for()
        page.locator(".ap-home-surface").wait_for()
        page.get_by_text("这台电脑", exact=True).wait_for()
        page.get_by_text("连接远程设备", exact=True).wait_for()
        page.get_by_text("网络状态", exact=True).wait_for()
        page.get_by_text("本机连接码", exact=True).wait_for()
        for removed in (
            "共享桌面",
            "一次性链接",
            "批准设备",
            "二维码",
            "连接流程",
            "最近设备",
            "默认只读",
        ):
            if page.get_by_text(removed, exact=False).count():
                raise AssertionError(f"removed legacy flow still visible: {removed}")
        assert_no_horizontal_overflow(page, "desktop home")
        geometry = page.evaluate(
            """() => {
              const workspace = document.querySelector('.remote-workspace');
              const surface = document.querySelector('.ap-home-surface');
              const workspaceRect = workspace?.getBoundingClientRect();
              const surfaceRect = surface?.getBoundingClientRect();
              return {
                workspaceWidth: workspaceRect?.width || 0,
                workspaceBottom: workspaceRect?.bottom || 0,
                surfaceWidth: surfaceRect?.width || 0,
                surfaceBottom: surfaceRect?.bottom || 0,
                surfaceHeight: surfaceRect?.height || 0,
              };
            }"""
        )
        if geometry["workspaceBottom"] - geometry["surfaceBottom"] > 90:
            raise AssertionError(f"desktop home leaves a large blank tail: {geometry}")
        if geometry["surfaceWidth"] < geometry["workspaceWidth"] * 0.88:
            raise AssertionError(f"desktop home leaves too much side whitespace: {geometry}")
        if geometry["surfaceHeight"] < 560:
            raise AssertionError(f"desktop home workspace is too short: {geometry}")
        page.screenshot(
            path=OUT_DIR / "remote-preview-desktop.png",
            full_page=True,
        )

        page.set_viewport_size({"width": 1731, "height": 945})
        goto_preview(page, "")
        page.get_by_text("网络状态", exact=True).wait_for()
        fullscreen_geometry = page.evaluate(
            """() => {
              const workspace = document.querySelector('.remote-workspace');
              const content = document.querySelector('.app-content');
              const surface = document.querySelector('.ap-home-surface');
              const workspaceRect = workspace?.getBoundingClientRect();
              const contentRect = content?.getBoundingClientRect();
              const surfaceRect = surface?.getBoundingClientRect();
              return {
                workspaceWidth: workspaceRect?.width || 0,
                contentWidth: contentRect?.width || 0,
                workspaceBottom: workspaceRect?.bottom || 0,
                surfaceBottom: surfaceRect?.bottom || 0,
              };
            }"""
        )
        if (
            fullscreen_geometry["contentWidth"]
            < fullscreen_geometry["workspaceWidth"] * 0.88
        ):
            raise AssertionError(
                f"fullscreen home leaves too much side whitespace: {fullscreen_geometry}"
            )
        if (
            fullscreen_geometry["workspaceBottom"]
            - fullscreen_geometry["surfaceBottom"]
            > 90
        ):
            raise AssertionError(
                f"fullscreen home leaves too much bottom whitespace: {fullscreen_geometry}"
            )
        assert_no_horizontal_overflow(page, "fullscreen home")
        page.screenshot(
            path=OUT_DIR / "remote-preview-fullscreen.png",
            full_page=True,
        )

        for theme, mode, name in (
            ("signal", "dark", "signal-dark"),
            ("default", "dark", "default-dark"),
            ("rose", "dark", "rose-dark"),
            ("mint", "dark", "mint-dark"),
            ("purple", "dark", "purple-dark"),
            ("amber", "light", "amber-light"),
        ):
            set_theme(page, theme, mode)
            theme_geometry = page.evaluate(
                """() => {
                  const read = (selector) => {
                    const node = document.querySelector(selector);
                    const style = getComputedStyle(node);
                    return {
                      background: style.backgroundColor,
                      color: style.color,
                      border: style.borderColor,
                    };
                  };
                  return {
                    workspace: read('.remote-workspace'),
                    surface: read('.ap-home-surface'),
                    top: read('.app-top'),
                    input: read('.ap-quick-connect input'),
                    primary: read('.ap-btn.primary'),
                  };
                }"""
            )
            if mode == "dark":
                for label, style in theme_geometry.items():
                    if style["background"] == "rgb(255, 255, 255)":
                        raise AssertionError(
                            f"{theme}/{mode}: {label} ignored the selected skin"
                        )
            page.screenshot(
                path=OUT_DIR / f"remote-theme-{name}.png",
                full_page=True,
            )

        page.set_viewport_size({"width": 1440, "height": 1000})
        goto_preview(page, "")
        set_theme(page, "mint", "dark")
        page.get_by_text("局域网直连", exact=True).first.wait_for()
        if page.get_by_text("公网中继", exact=False).count():
            raise AssertionError("public relay UI is still visible")
        assert_no_horizontal_overflow(page, "LAN device workspace")

        code_input = page.get_by_label("输入对方 6 位连接码")
        code_input.fill("482193")
        page.get_by_role("button", name="连接控制", exact=True).click()
        page.wait_for_function(
            """() => document.querySelector(
              'input[aria-label="输入对方 6 位连接码"]'
            )?.value === "" """
        )

        page.get_by_role("button", name="设备管理", exact=True).first.click()
        page.get_by_text("我的设备", exact=True).first.wait_for()
        device_theme = page.evaluate(
            """() => ({
              list: getComputedStyle(document.querySelector('.ap-list-panel')).backgroundColor,
              network: getComputedStyle(document.querySelector('.ap-network-panel')).backgroundColor,
            })"""
        )
        if "rgb(255, 255, 255)" in device_theme.values():
            raise AssertionError(f"device management ignored the selected skin: {device_theme}")
        page.get_by_role("button", name="连接 MacBook Pro", exact=True).click()
        assert_no_horizontal_overflow(page, "device management")
        page.get_by_label("返回上一页").click()
        page.get_by_text("这台电脑", exact=True).wait_for()

        page.set_viewport_size({"width": 390, "height": 844})
        goto_preview(page, "")
        page.get_by_text("连接远程设备", exact=True).wait_for()
        assert_no_horizontal_overflow(page, "mobile home")
        assert_mobile_targets(page)
        page.screenshot(
            path=OUT_DIR / "remote-preview-mobile.png",
            full_page=True,
        )

        got_diagnostics = False
        try:
            page.goto(
                f"{BASE_URL}/?remotePreview=1",
                wait_until="networkidle",
            )
            page.locator(".remote-workspace").wait_for(state="visible")
            page.locator(".rw-spinner").wait_for(state="detached", timeout=10_000)
            set_theme(page, "mint", "dark")
            page.get_by_role("button", name="诊断与设置", exact=True).click()
            page.get_by_text("连接诊断", exact=True).wait_for()
            page.get_by_text("设备身份", exact=True).wait_for()
            diagnostic_theme = page.evaluate(
                """() => ({
                  diagnostic: getComputedStyle(document.querySelector('.ap-diag-panel')).backgroundColor,
                  settings: getComputedStyle(document.querySelector('.ap-settings-panel')).backgroundColor,
                })"""
            )
            if "rgb(255, 255, 255)" in diagnostic_theme.values():
                raise AssertionError(
                    f"diagnostics ignored the selected skin: {diagnostic_theme}"
                )
            page.get_by_role("button", name="管理我的设备", exact=True).click()
            page.get_by_text("我的设备", exact=True).wait_for()
            assert_mobile_targets(page)
            assert_no_horizontal_overflow(page, "mobile diagnostics")
            page.get_by_label("返回上一页").click()
            page.get_by_text("连接诊断", exact=True).first.wait_for()
            page.screenshot(
                path=OUT_DIR / "remote-diagnostics-mobile.png",
                full_page=True,
            )
            got_diagnostics = True
        except Exception as error:
            print(f"diagnostics screenshot skipped: {error}", file=sys.stderr)

        browser.close()

    if console_errors:
        raise AssertionError(f"console errors: {console_errors}")
    if page_errors:
        raise AssertionError(f"page errors: {page_errors}")
    if not got_diagnostics:
        raise AssertionError("mobile diagnostics flow did not complete")
    print(f"V6 UI smoke passed; screenshots: {OUT_DIR}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
