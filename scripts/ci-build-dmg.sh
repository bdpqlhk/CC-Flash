#!/usr/bin/env bash
# Release CI only: share one Developer ID identity between Tauri and the DMG signer.
set -euo pipefail
[[ "${GITHUB_ACTIONS:-}" == true && "${RUNNER_OS:-}" == macOS ]]
target=${1:?}
app=${2:?}
dmg=${3:?}
identity=

if [[ -n "${APPLE_CERTIFICATE:-}" ]]; then
  work=$(mktemp -d "${RUNNER_TEMP:?}/ccflash-sign.XXXXXXXX")
  keychain="$work/signing.keychain-db"
  cleanup() {
    security delete-keychain "$keychain" >/dev/null 2>&1 || true
    rm -rf "$work"
  }
  trap cleanup EXIT
  trap 'exit 1' HUP INT TERM
  password=$(openssl rand -hex 32)
  printf '%s' "$APPLE_CERTIFICATE" | base64 -D > "$work/cert.p12"
  security create-keychain -p "$password" "$keychain"
  security set-keychain-settings -lut 21600 "$keychain"
  security unlock-keychain -p "$password" "$keychain"
  security import "$work/cert.p12" -k "$keychain" -P "${APPLE_CERTIFICATE_PASSWORD:-}" -T /usr/bin/codesign
  rm "$work/cert.p12"
  security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain" >/dev/null
  unset password

  # Restrict selection to the imported keychain, even if the runner has other identities.
  selected=$(security find-identity -v -p codesigning "$keychain" |
    awk -F '"' -v wanted="${APPLE_SIGNING_IDENTITY:-}" '
      $2 ~ /^Developer ID Application: / {
        split($1, parts, " "); hash=parts[2]
        if (wanted == "" || wanted == $2 || wanted == hash) { print hash "\t" $2; n++ }
      }
      END { if (n != 1) exit 1 }
    ') || { echo "::error::Expected one matching Developer ID Application identity"; exit 1; }
  # Add it to the search list for Tauri; delete-keychain removes it again on exit.
  existing=()
  list=$(security list-keychains -d user)
  while IFS= read -r path; do existing+=("$path"); done < <(printf '%s\n' "$list" | sed -n 's/^ *"\(.*\)" *$/\1/p')
  security list-keychains -d user -s "$keychain" ${existing[@]+"${existing[@]}"}
  IFS=$'\t' read -r identity APPLE_SIGNING_IDENTITY <<< "$selected"
  export APPLE_SIGNING_IDENTITY
else
  unset APPLE_SIGNING_IDENTITY
  echo "::notice::No Apple certificate; building without Developer ID signing"
fi
# No second PKCS#12 import by Tauri, and no credentials passed to build scripts.
unset APPLE_CERTIFICATE APPLE_CERTIFICATE_PASSWORD
# 精简发行形态(2026-12-22 深检): 鸿蒙/AirPlay 重组件不再嵌入(约省 5.75MiB),
# 首用经 component_store 按需下载(Gitee 仓库已实测在位) —— 与 README/check-size
# (DMG<=4.5MB)口径一致; phone-mirror 保留 scrcpy-server 嵌入(安卓 USB 即插即用)。
npm run tauri -- build --ci --target "$target" --features phone-mirror --bundles app
[[ -d "$app" ]]
if [[ -n "$identity" ]]; then
  codesign --verify --deep --strict -R="certificate leaf = H\"$identity\"" "$app"
fi
mkdir -p "$(dirname "$dmg")"
bash scripts/rebuild-dmg.sh "$app" "$dmg"
if [[ -n "$identity" ]]; then
  codesign --force --timestamp --keychain "$keychain" --sign "$identity" "$dmg"
fi
