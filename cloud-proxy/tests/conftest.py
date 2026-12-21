import sys
from pathlib import Path

# 允许测试直接 import cloud-proxy/app.py（目录名含连字符，不能作为包名）
ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))
