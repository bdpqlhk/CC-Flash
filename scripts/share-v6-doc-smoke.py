#!/usr/bin/env python3
"""Render-check the three V6 HTML design documents and local assets."""

from __future__ import annotations

from pathlib import Path

from playwright.sync_api import sync_playwright


ROOT = Path(__file__).resolve().parents[1]
DOCS = [
    ROOT / "docs/design/CC-Flash-远程设备需求设计方案-v6.html",
    ROOT / "docs/design/CC-Flash-远程设备技术实现方案-v6.html",
    ROOT / "docs/design/CC-Flash-远程设备UI设计稿-v6.html",
]


def assert_page(page, label: str) -> None:
    images = page.locator("img")
    for index in range(images.count()):
        image = images.nth(index)
        width = image.evaluate("node => node.naturalWidth")
        if not width:
            raise AssertionError(f"{label}: image {index} did not load")
    metrics = page.evaluate(
        """() => ({
          viewport: window.innerWidth,
          document: document.documentElement.scrollWidth,
          body: document.body.scrollWidth,
          sheetCount: document.styleSheets.length,
        })"""
    )
    if metrics["sheetCount"] < 1:
        raise AssertionError(f"{label}: stylesheet did not load")
    widest = max(metrics["document"], metrics["body"])
    if widest > metrics["viewport"] + 1:
        raise AssertionError(
            f"{label}: horizontal overflow {widest}px > viewport {metrics['viewport']}px"
        )


def main() -> int:
    errors: list[str] = []
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch(headless=True)
        page = browser.new_page(viewport={"width": 1280, "height": 900})
        page.on(
            "pageerror",
            lambda error: errors.append(f"pageerror: {error}"),
        )
        page.on(
            "console",
            lambda message: errors.append(f"console: {message.text}")
            if message.type == "error"
            else None,
        )
        for path in DOCS:
            if not path.is_file():
                raise AssertionError(f"missing document: {path}")
            page.set_viewport_size({"width": 1280, "height": 900})
            page.goto(path.as_uri(), wait_until="load")
            assert_page(page, f"{path.name} desktop")
            page.set_viewport_size({"width": 390, "height": 844})
            page.goto(path.as_uri(), wait_until="load")
            assert_page(page, f"{path.name} mobile")
        browser.close()
    if errors:
        raise AssertionError(f"document render errors: {errors}")
    print(f"V6 document smoke passed: {len(DOCS)} pages, desktop + mobile")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
