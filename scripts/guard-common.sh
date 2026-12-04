#!/usr/bin/env bash
# 守卫共享库(2026-12-04, 审计 P2-14): release.sh 与 api-push.sh 的私钥/凭据扫描
# 此前是复制维护的双源 —— 应急通道漏改一处正则就会把凭据推上公开仓库。
# 两脚本各自 source 本文件后调用 scan_secret_files <文件列表命令>。
# 语义: 命中任何一层即非零打印, 调用方负责 exit 1。

# 文件名扩展名/敏感路径正则(与历史 KEY_NAME_RE 同源, 唯一出处在此)
SECRET_KEY_NAME_RE='\.(keystore|jks|p12|mobileprovision|b64|p8|key|cer|der|pfx|pem|ppk|gpg|jceks|bks|p7b|p7c)$|(^|/)\.env($|\.)|(^|/)key\.properties$|(^|/)keystore\.properties$|(^|/)id_(rsa|ed25519|ecdsa|dsa)$|(^|/)\.netrc$|(^|/)\.npmrc$|(^|/)credentials$'

# 内容 PEM 明文 / base64 PEM 前缀(类括号防本文件自匹配)
SECRET_CONTENT_RE='BEGIN [A-Z ]*PRIVATE KEY|LS0tLS1CRUdJ[T]i'

# 单文件魔数/base64 判定: 命中返回 0 并向 stderr 打原因。
# showref: "HEAD"(api-push) 或 ":0"(release 暂存区) 等可被 git show 接受的引用。
secret_magic_hit() {
  local f="$1" showref="$2"
  local magic first head_b64 b64magic
  set +o pipefail
  magic=$(git show "$showref:$f" 2>/dev/null | head -c 4 | od -An -tx1 | tr -d ' \n')
  first=$(git show "$showref:$f" 2>/dev/null | head -c 8)
  set -o pipefail
  case "$magic" in
    feedfeed|3082*) echo "二进制 keystore/证书(PKCS12/JKS 魔数)"; return 0 ;;
  esac
  case "$first" in
    MII*) echo "以 MII 开头, 疑似 base64 证书/keystore"; return 0 ;;
  esac
  head_b64=$(git show "$showref:$f" 2>/dev/null | LC_ALL=C sed '/^[[:space:]]*#/d' | head -c 8192 | LC_ALL=C tr -d ' \t\r\n')
  if [ "${#head_b64}" -ge 512 ]; then
    case "$head_b64" in
      *[!A-Za-z0-9+/=]*) ;;
      *)
        b64magic=$(printf '%s' "${head_b64:0:8}" | base64 -d 2>/dev/null | head -c 4 | od -An -tx1 | tr -d ' \n')
        case "$b64magic" in
          feedfeed) echo "base64 编码的 JKS keystore"; return 0 ;;
        esac
        ;;
    esac
  fi
  return 1
}

# 扫描一组文件: 文件名守卫 + PEM 内容守卫 + 二进制魔数守卫。
# 用法: scan_secret_files <逐行列出文件路径的命令> <git show 引用前缀>
scan_secret_files() {
  local list_cmd="$1" showref="$2"
  # list_cmd 含空格, 显式 eval 以兼容任意调用 shell(发布脚本 shebang 为 bash)
  local f reason

  if eval "$list_cmd" | grep -iE "$SECRET_KEY_NAME_RE" >/dev/null; then
    echo "✘ 待发布内容含疑似私钥/凭据文件名, 拒绝:" >&2
    eval "$list_cmd" | grep -iE "$SECRET_KEY_NAME_RE" >&2
    return 1
  fi

  local changed_hits
  changed_hits=$(eval "$list_cmd" | while IFS= read -r f; do
    git grep -IlE "$SECRET_CONTENT_RE" "$showref" -- "$f" 2>/dev/null || true
  done)
  if [ -n "$changed_hits" ]; then
    echo "✘ 待发布内容含私钥(PEM/base64 PEM), 拒绝:" >&2
    echo "$changed_hits" >&2
    return 1
  fi

  local reasons
  reasons=$(eval "$list_cmd" | while IFS= read -r f; do
    [ -n "$f" ] || continue
    if reason=$(secret_magic_hit "$f" "$showref"); then
      echo "✘ 文件 $f $reason, 拒绝"
    fi
  done)
  if [ -n "$reasons" ]; then
    echo "✘ 魔数/base64 守卫命中, 拒绝:" >&2
    echo "$reasons" >&2
    return 1
  fi
  return 0
}
