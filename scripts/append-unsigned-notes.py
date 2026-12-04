#!/usr/bin/env python3
"""publish job 用: 幂等维护 Release 正文的"未签名/未公证"说明块(P3-7)。

- 用 HTML 注释锚点对 <!-- unsigned-notes --> ... <!-- /unsigned-notes --> 界定块,
  存在则整体替换, 不存在则追加 —— 不再依赖正则回删历史文案的形状。
- 用法: python3 scripts/append-unsigned-notes.py <notes.md>
"""
import sys

path = sys.argv[1]
s = open(path, encoding="utf-8").read()
START = "<!-- unsigned-notes -->"
END = "<!-- /unsigned-notes -->"
FOOTER = (
    "> 未签名/未公证构建：macOS 首次打开请右键 → 打开；"
    "Windows 若出现 SmartScreen，请选择“更多信息 → 仍要运行”。"
)
block = f"{START}\n{FOOTER}\n{END}"

si = s.find(START)
if si != -1:
    ei = s.find(END, si)
    if ei == -1:
        ei = len(s)          # 旧块缺结尾锚: 视为延伸到文末, 一并重建
        tail = ""
    else:
        tail = s[ei + len(END):]
    s = (s[:si] + block + tail).rstrip("\n") + "\n"
else:
    s = s.rstrip("\n") + "\n\n" + block + "\n"
open(path, "w", encoding="utf-8").write(s)
