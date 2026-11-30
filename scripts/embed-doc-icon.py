#!/usr/bin/env python3
"""把 icns 注入到文件的资源 fork（macOS 自定义文件图标）。

git 不保存资源 fork 与 FinderInfo xattr，所以必须在打包期执行（rebuild-dmg.sh 调用）。
- Rez 单行有长度限制：按 16 组×4字节/行分块（仿 DeRez 输出格式），否则报
  "Hex string spans lines"（2026-11-28 实测 25KB 单行必挂）。
- SetFile -a C 置 kHasCustomIcon 标志位，缺它 Finder 不读资源图标。

用法: embed-doc-icon.py <icon.icns> <target-file>
"""
import os
import subprocess
import sys
import tempfile


def main() -> int:
    if len(sys.argv) != 3:
        print(__doc__)
        return 2
    icns, target = sys.argv[1], sys.argv[2]
    data = open(icns, "rb").read()
    hexs = data.hex().upper()
    groups = [hexs[i:i + 8] for i in range(0, len(hexs), 8)]
    lines, cur = [], []
    for g in groups:
        cur.append(g)
        if len(cur) == 16:
            lines.append('$"' + " ".join(cur) + '"')
            cur = []
    if cur:
        lines.append('$"' + " ".join(cur) + '"')
    src = "data 'icns' (-16455) {\n" + "\n".join(lines) + "\n};\n"
    with tempfile.NamedTemporaryFile("w", suffix=".rsrc", delete=False) as f:
        f.write(src)
        tmp = f.name
    try:
        subprocess.run(["Rez", "-append", tmp, "-o", target], check=True, capture_output=True)
        subprocess.run(["SetFile", "-a", "C", target], check=True, capture_output=True)
    finally:
        os.unlink(tmp)
    return 0


if __name__ == "__main__":
    sys.exit(main())
