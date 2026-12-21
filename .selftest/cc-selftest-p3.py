#!/usr/bin/env python3
"""CC Flash 自测 第 3 遍：API 边界（Range/PIN/票据/限额）+ 服务端行为回归"""
import json, os, pathlib, sys, urllib.request, urllib.error

OUT = pathlib.Path("/tmp/ccflash-selftest"); OUT.mkdir(exist_ok=True)
RES = []
def check(name, ok, detail=""):
    RES.append((name, bool(ok), detail))
    print(("PASS " if ok else "FAIL ") + name + (" | " + str(detail) if detail else ""))

PORT_FILE = pathlib.Path.home() / ".ccflash-port"
PORT = os.environ.get("CCFLASH_SELFTEST_PORT") or (PORT_FILE.read_text().strip() if PORT_FILE.exists() else "1688")
BASE = f"http://127.0.0.1:{PORT}"
opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

def req(method, path, data=None, headers=None, raw=False):
    r = urllib.request.Request(BASE + path, data=data, method=method, headers=headers or {})
    try:
        resp = opener.open(r, timeout=15)
        body = resp.read()
        return resp.status, dict(resp.headers), body if raw else body.decode("utf-8", "replace")
    except urllib.error.HTTPError as e:
        body = e.read()
        return e.code, dict(e.headers), body if raw else body.decode("utf-8", "replace")

# 0) 服务健康
st, hd, body = req("GET", "/api/info")
info = json.loads(body)
check("API /api/info 健康", st == 200 and info.get("running") is True, f"port={info.get('port')} ver={info.get('version')}")

# 1) 上传一个基准文件（整文件直传协议；文件名带轮次时间戳，多轮重跑互不干扰）
import time as _t
NAME = f"p3-{int(_t.time())}-baseline.txt"
payload = "第三遍自测基准内容-" + "X" * 5000
st, hd, body = req("POST", "/api/upload", payload.encode(), {
    "X-Filename": NAME, "X-File-Size": str(len(payload.encode())),
    "Content-Type": "application/octet-stream"})
check("整文件直传 200", st == 200, body[:80])

# 2) 同名再传 → 顺延 (1)
st, hd, body = req("POST", "/api/upload", payload.encode(), {
    "X-Filename": NAME, "X-File-Size": str(len(payload.encode()))})
check("同名顺延 final=(1)", st == 200 and f"{NAME[:-4]}(1).txt" in body, body[:100])

# 3) 谎报大小 → 413/400 且无残留
st, hd, body = req("POST", "/api/upload", b"short", {
    "X-Filename": "p3-liar.txt", "X-File-Size": "999999"})
check("谎报大小被拒", st in (400, 413), st)
st, hd, body = req("GET", "/api/files")
check("谎报上传无残留文件", "p3-liar.txt" not in body)

# 4) Range 下载：206 / ETag / If-Range / 416
st, hd, body = req("GET", f"/api/download/{NAME}", headers={"Range": "bytes=10-19"}, raw=True)
check("Range 206", st == 206 and len(body) == 10, st)
etag = hd.get("ETag") or hd.get("etag") or ""
st, hd2, body2 = req("GET", f"/api/download/{NAME}", headers={"Range": "bytes=0-9", "If-Range": etag}, raw=True)
check("If-Range 匹配走 206", st == 206, st)
st, hd3, _ = req("GET", f"/api/download/{NAME}", headers={"Range": "bytes=0-9", "If-Range": '"stale"'}, raw=True)
check("If-Range 失配回 200 全量", st == 200, st)
st, _, _ = req("GET", f"/api/download/{NAME}", headers={"Range": "bytes=999999-"})
check("越界 Range 416", st == 416, st)
st, _, body = req("GET", f"/api/download/{NAME}", headers={"Range": "bytes=-10"}, raw=True)
check("后缀 Range -10", st == 206 and len(body) == 10, f"{st},{len(body)}")

# 5) 路径安全
st, _, _ = req("GET", "/api/download/..%2F..%2Fetc%2Fpasswd")
check("路径穿越被拒", st in (400, 403, 404), st)
st, _, _ = req("GET", f"/api/download/.{NAME}.ccup")
check("内部标记不可下载", st == 404, st)

# 6) 聊天：上限/空消息/幂等
st, _, body = req("POST", "/api/chat", json.dumps({"nickname": "p3", "message": "你好 " * 1}).encode(), {"Content-Type": "application/json"})
j = json.loads(body); mid = j.get("id"); cid = j
check("聊天发送 200", st == 200)
st, _, body = req("POST", "/api/chat", json.dumps({"nickname": "p3", "message": "你好", "clientId": "p3-idem-1"}).encode(), {"Content-Type": "application/json"})
check("幂等键首次入队", st == 200)
st, _, body = req("POST", "/api/chat", json.dumps({"nickname": "p3", "message": "你好", "clientId": "p3-idem-1"}).encode(), {"Content-Type": "application/json"})
j2 = json.loads(body)
check("幂等重试返回 duplicate", j2.get("duplicate") is True, body[:80])
long_msg = "超" * 200001
st, _, body = req("POST", "/api/chat", json.dumps({"nickname": "p3", "message": long_msg}).encode(), {"Content-Type": "application/json"})
check("20万+1 字符 400", st == 400, st)
if mid:
    st, _, _ = req("DELETE", f"/api/chat/{mid}")
    check("删除消息 200", st == 200, st)

# 7) 剪贴板：发布/读取/空拒/清空
st, _, _ = req("POST", "/api/clipboard", json.dumps({"text": "p3 剪贴板内容", "from": "p3"}).encode(), {"Content-Type": "application/json"})
check("剪贴板发布", st == 200, st)
st, _, body = req("GET", "/api/clipboard")
check("剪贴板读回一致", "p3 剪贴板内容" in body)
st, _, _ = req("POST", "/api/clipboard", json.dumps({"text": "   "}).encode(), {"Content-Type": "application/json"})
check("空剪贴板 400", st == 400, st)
st, _, _ = req("DELETE", "/api/clipboard")
check("剪贴板清空", st == 200, st)

# 8) 控制接口（回环可读；停服后监听已撤、无 HTTP 通道重启属预期——
#    真实重启走 Tauri IPC(桌面/移动设置页/托盘)，此处只验停服与失联，
#    环境恢复由 run-selftest.sh 重新拉起应用完成）
st, _, body = req("GET", "/api/control/logs")
check("日志接口回环可读", st == 200 and "logs" in body)
st, _, body = req("POST", "/api/control/stop")
check("停服 200", st == 200, st)
try:
    req("GET", "/api/info")
    refused = False
except Exception:
    refused = True
check("停服后 API 不可达(监听已撤)", refused)

fails = [r for r in RES if not r[1]]
print(f"\n=== 第3遍(API 边界/服务端): {len(RES)-len(fails)}/{len(RES)} 通过, {len(fails)} 失败 ===")
sys.exit(1 if fails else 0)
