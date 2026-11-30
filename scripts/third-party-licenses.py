#!/usr/bin/env python3
"""Generate THIRD_PARTY_LICENSES.md from Cargo metadata and package-lock.json.

Usage: python3 scripts/third-party-licenses.py > THIRD_PARTY_LICENSES.md
This inventories dependency names/versions/licenses; it does not replace the
full license texts shipped by upstream packages.
"""
from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def cargo_packages() -> list[dict]:
    out = subprocess.check_output(
        ["cargo", "metadata", "--manifest-path", str(ROOT / "src-tauri/Cargo.toml"),
         "--format-version", "1", "--locked"],
        cwd=ROOT,
    )
    meta = json.loads(out)
    rows = []
    for p in meta.get("packages", []):
        if p.get("source") is None:
            continue  # local workspace package
        rows.append({
            "ecosystem": "Rust",
            "name": p.get("name", "?"),
            "version": p.get("version", "?"),
            "license": p.get("license") or "UNKNOWN",
            "repo": p.get("repository") or "",
        })
    return rows


def npm_packages() -> list[dict]:
    lock = json.loads((ROOT / "package-lock.json").read_text(encoding="utf-8"))
    rows = []
    for key, pkg in (lock.get("packages") or {}).items():
        if not key or key == "":
            continue
        if not key.startswith("node_modules/"):
            continue
        name = pkg.get("name") or key.rsplit("node_modules/", 1)[-1]
        rows.append({
            "ecosystem": "npm",
            "name": name,
            "version": pkg.get("version", "?"),
            "license": pkg.get("license") or "UNKNOWN",
            "repo": pkg.get("repository", {}).get("url", "") if isinstance(pkg.get("repository"), dict) else "",
        })
    return rows


def main() -> None:
    rows = cargo_packages() + npm_packages()
    rows.sort(key=lambda r: (r["ecosystem"], r["name"].lower(), r["version"]))
    print("# 第三方依赖许可证清单 · Third-Party Licenses\n")
    print("> 本文件由 `scripts/third-party-licenses.py` 生成，列出 `Cargo.lock` / `package-lock.json`")
    print("> 中依赖的名称、版本与 SPDX 许可证表达式。它不是许可证全文；请以各上游包内")
    print("> `LICENSE` / `COPYING` 文件为准。字体、图标与品牌资产的许可见")
    print("> [`docs/assets/fonts/FONT-LICENSES.md`](docs/assets/fonts/FONT-LICENSES.md)、")
    print("> [`ASSETS.md`](ASSETS.md)、[`TRADEMARK.md`](TRADEMARK.md)。\n")
    print("| 生态 | 包 | 版本 | 许可证 / SPDX |")
    print("| --- | --- | --- | --- |")
    for r in rows:
        lic = str(r["license"]).replace("|", "\\|")
        name = str(r["name"]).replace("|", "\\|")
        print(f"| {r['ecosystem']} | `{name}` | `{r['version']}` | {lic} |")
    print(f"\n共 {len(rows)} 个第三方包（Rust + npm，含开发/构建依赖）。\n")
    print("## 非代码资产\n")
    print("- 文档站点字体：Cubic 11、Silkscreen、ZCOOL QingKe HuangYou，SIL Open Font License 1.1；")
    print("  详见 [docs/assets/fonts/FONT-LICENSES.md](docs/assets/fonts/FONT-LICENSES.md)。")
    print("- 安装窗帮助文档图标：Material Icons `help` 形状，Apache License 2.0；")
    print("  由项目重新着色/描摹，详见 [ASSETS.md](ASSETS.md)。")
    print("- 应用图标、Logo、截图、安装窗背景/猫插画：项目品牌资产，见 [TRADEMARK.md](TRADEMARK.md)。")
    print("- 系统 WebView（WKWebView / WebView2 / Android WebView）与操作系统库不随本仓库分发。")


if __name__ == "__main__":
    sys.exit(main())
