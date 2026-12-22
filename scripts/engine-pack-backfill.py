#!/usr/bin/env python3
# =====================================================================
# 引擎能力包指纹回填(engine-pack.yml 工作流调用, 也可本地手动用)
# 把真实构建产物的 size/sha256 写进 src-tauri/src/engine_pack.rs 的
# 平台常量块 —— 常量是编译期钉死, 下载侧据此拒装不一致内容。
#
# 用法:
#   python3 scripts/engine-pack-backfill.py --file engine_pack.rs \
#       --set darwin-aarch64=123456,abcd... \
#       --set windows-x86_64=234567,ef01...   # 可多组
#   --dry-run  只打印将写入的差异, 不落盘
#
# 行为约定:
#   - 已一致的组跳过(幂等, 工作流靠它避免空转回环)
#   - 校验: 落盘后重新解析, 常量必须与目标一致, 否则非零退出
#   - 只动平台常量块的数字/字符串字面量行, 其余内容零改动
# =====================================================================
import argparse
import re
import sys
from pathlib import Path

# 平台段 → engine_pack.rs 的 cfg 属性(与文件内块一一对应)
PLATFORM_CFG = {
    "darwin-aarch64": 'all(target_arch = "aarch64", target_os = "macos")',
    "darwin-x86_64": 'all(target_arch = "x86_64", target_os = "macos")',
    "windows-x86_64": 'all(target_arch = "x86_64", target_os = "windows")',
}

SHA_RE = re.compile(r"^[0-9a-f]{64}$")


def block_span(text: str, cfg: str, fn_name: str) -> tuple[int, int]:
    """定位 cfg 属性引导的 fn 块的 [块起点, 块终点) 区间(含属性行, 止于首个独立 })"""
    attr = f"#[cfg({cfg})]\nfn {fn_name}"
    start = text.find(attr)
    if start < 0:
        raise SystemExit(f"✘ 未找到平台块: {cfg} + {fn_name}")
    brace = text.find("{", start)
    end = text.find("\n}", brace)
    if brace < 0 or end < 0:
        raise SystemExit(f"✘ 平台块不完整: {cfg} + {fn_name}")
    return start, end + 2


def read_const(text: str, cfg: str, fn_name: str) -> str:
    start, end = block_span(text, cfg, fn_name)
    body = text[start:end]
    if fn_name.endswith("size"):
        m = re.search(r"^\s*(\d[\d_]*)", body[body.index("{") + 1:], re.M)
        return str(int(m.group(1).replace("_", ""))) if m else ""
    m = re.search(r'"([0-9a-f]+|pending)"', body)
    return m.group(1) if m else ""


def patch_platform(text: str, platform: str, size: int, sha: str, stamp: str) -> str:
    cfg = PLATFORM_CFG[platform]
    comment = f" // engine 包(engine-pack 工作流自动回填 {stamp})"
    s_start, s_end = block_span(text, cfg, "engine_pack_size")
    size_body = text[s_start:s_end]
    size_body = re.sub(
        r"^(\s*)[\d_][^\n]*$",
        lambda m: f"{m.group(1)}{size}{comment}",
        size_body,
        count=1,
        flags=re.M,
    )
    text = text[:s_start] + size_body + text[s_end:]

    h_start, h_end = block_span(text, cfg, "engine_pack_sha256")
    sha_body = text[h_start:h_end]
    sha_body = re.sub(
        r'^(\s*)"[^"]*"[^\n]*$',
        lambda m: f'{m.group(1)}"{sha}"',
        sha_body,
        count=1,
        flags=re.M,
    )
    return text[:h_start] + sha_body + text[h_end:]


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--file", default="src-tauri/src/engine_pack.rs")
    ap.add_argument("--set", dest="sets", action="append", required=True,
                    metavar="PLATFORM=SIZE,SHA64")
    ap.add_argument("--stamp", default="", help="回填备注(如日期)")
    ap.add_argument("--dry-run", action="store_true")
    args = ap.parse_args()

    path = Path(args.file)
    original = path.read_text(encoding="utf-8")
    text = original
    changed = []
    for item in args.sets:
        platform, _, rest = item.partition("=")
        size_s, _, sha = rest.partition(",")
        if platform not in PLATFORM_CFG:
            raise SystemExit(f"✘ 未知平台: {platform}(支持: {', '.join(PLATFORM_CFG)})")
        size = int(size_s.replace("_", ""))
        if size <= 0 or not SHA_RE.match(sha):
            raise SystemExit(f"✘ 指纹不合法: {item}(size>0 且 sha256 为 64 位十六进制)")
        current_size = read_const(text, PLATFORM_CFG[platform], "engine_pack_size")
        current_sha = read_const(text, PLATFORM_CFG[platform], "engine_pack_sha256")
        if current_size == str(size) and current_sha == sha:
            print(f"= {platform}: 已一致, 跳过")
            continue
        text = patch_platform(text, platform, size, sha, args.stamp or "—")
        changed.append(f"{platform}: {current_size}/{current_sha or 'pending'} → {size}/{sha[:12]}…")

    if not changed:
        print("所有平台常量均已一致, 无需回填")
        return 0

    if args.dry_run:
        print("--dry-run, 将写入:")
        for line in changed:
            print("  " + line)
        return 0

    # 落盘后回读校验: 每个目标平台的常量必须与输入一致
    path.write_text(text, encoding="utf-8")
    verify = path.read_text(encoding="utf-8")
    for item in args.sets:
        platform, _, rest = item.partition("=")
        size_s, _, sha = rest.partition(",")
        size = int(size_s.replace("_", ""))
        got_size = read_const(verify, PLATFORM_CFG[platform], "engine_pack_size")
        got_sha = read_const(verify, PLATFORM_CFG[platform], "engine_pack_sha256")
        if got_size != str(size) or got_sha != sha:
            raise SystemExit(f"✘ 回填校验失败 {platform}: got {got_size}/{got_sha[:12]}…")
    for line in changed:
        print("✔ " + line)
    return 0


if __name__ == "__main__":
    sys.exit(main())
