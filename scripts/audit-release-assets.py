#!/usr/bin/env python3
"""最新已公开 Release 的资产完整性巡检(只读)。

发布红线见 .github/workflows/release.yml 文件头: "草稿 → 正式"的唯一合法入口是
release.yml 的 publish 作业。拥有仓库写权限的 PAT 仍可能绕过 Actions 直接调
Releases API 公开残缺草稿, 本脚本以与发布时 release-assets.py verify 相同的
allowlist 口径对最新已公开 Release 做校验: 不一致即非零退出 + ::error 告警,
不做任何自动修改(回滚/补传由人工决定)。
"""
import json
import os
import subprocess
import sys


def main() -> int:
    repo = os.environ["GITHUB_REPOSITORY"]
    releases = json.loads(subprocess.check_output(
        ["gh", "api", f"repos/{repo}/releases?per_page=30"], text=True))
    published = [r for r in releases if not r["draft"]]
    if not published:
        print("无已公开 Release, 跳过巡检")
        return 0
    rel = published[0]  # API 按创建时间倒序, 首个即最新
    tag = rel["tag_name"]
    version = tag[1:] if tag.startswith("v") else tag
    # 与 scripts/release-assets.py 的发布前断言同口径: 缺一不可, 且不允许额外资产
    expected = {
        f"CC-Flash_{version}_aarch64.dmg",
        f"CC-Flash_{version}_x64.dmg",
        f"CC-Flash_{version}_x64-setup.exe",
        f"CC-Flash-{tag}-android-arm64-v8a.apk",
    }
    actual = {a["name"] for a in rel["assets"]}
    missing, extra = expected - actual, actual - expected
    if missing or extra:
        print(f"::error::Release {tag} 资产不完整: 缺 {sorted(missing)}, 多 {sorted(extra)}; "
              "发布只允许 release.yml 的 publish 作业执行, 请核查是否被绕过")
        return 1
    print(f"Release {tag} 资产完整({len(actual)} 个), 校验通过")
    return 0


if __name__ == "__main__":
    sys.exit(main())
