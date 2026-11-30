"""Verify the exact upload candidate using public metadata only."""

import os
from pathlib import Path
import re
import subprocess
import sys


def verify_reports(tag, pin, certs, badging):
    if not re.fullmatch(r"[a-fA-F0-9]{64}", pin):
        raise ValueError("Set repository variable ANDROID_RELEASE_CERT_SHA256 to 64 hex digits")
    if not re.fullmatch(r"v(?:0|[1-9][0-9]?)(?:\.(?:0|[1-9][0-9]?)){2,3}", tag):
        raise ValueError("Invalid release tag")
    # apksigner 不同版本的输出格式：
    #   Signer #1 certificate SHA-256 digest: ...
    #   V2 Signer: certificate SHA-256 digest: ...
    signer = [s.strip().lower() for s in re.findall(
        r"^\s*(?:V[234](?:\.\d+)?\s+)?Signer(?:\s+#\d+)?\s*:?\s*"
        r"certificate SHA-256 digest:\s*(.*)$", certs, re.M)]
    signer_count = re.search(r"^\s*Number of signers:\s*(\d+)\s*$", certs, re.M)
    if (not signer
            or any(s != pin.lower() for s in signer)
            or not signer_count
            or signer_count.group(1) != "1"
            or "android debug" in certs.lower()):
        raise ValueError(
            "Expected exactly the pinned non-debug release signer; "
            f"pin={pin.lower()} signer={signer} "
            f"count={signer_count.group(1) if signer_count else 'missing'}\n"
            f"--- apksigner ---\n{certs}")
    if not re.search(r"^\s*Verified using v[23] scheme .*: true$", certs, re.M):
        raise ValueError("Expected APK Signature Scheme v2 or v3\n--- apksigner ---\n" + certs)
    version = tag[1:]
    major, minor, patch, build = (list(map(int, version.split("."))) + [0])[:4]
    code = major * 10000000 + minor * 100000 + patch * 100 + build
    expected = f"package: name='com.ccflash.app' versionCode='{code}' versionName='{version}'"
    packages = [line for line in badging.splitlines() if line.startswith("package:")]
    if len(packages) != 1 or not (packages[0] + " ").startswith(expected + " "):
        raise ValueError("Unexpected APK package ID or version")
    for key, value in [("native-code:", " 'arm64-v8a'"), ("sdkVersion:", "'24'"),
                       ("targetSdkVersion:", "'37'")]:
        actual = [line for line in badging.splitlines() if line.startswith(key)]
        if actual != [key + value]:
            raise ValueError(
                f"Unexpected APK {key} (expected {key + value!r}, got {actual!r})\n"
                f"--- badging ---\n{badging}")
    if re.search(r"^application-debuggable\b", badging, re.M):
        raise ValueError("Refusing debuggable APK")


def verify(tag):
    apk = f"CC-Flash-{tag}-android-arm64-v8a.apk"
    root = Path(os.environ["ANDROID_HOME"]) / "build-tools"
    versions = [d for d in root.iterdir() if re.fullmatch(r"\d+\.\d+\.\d+", d.name)]
    tools = max(versions, key=lambda d: tuple(map(int, d.name.split("."))))
    certs = subprocess.check_output([tools / "apksigner", "verify", "--verbose", "--print-certs", apk], text=True)
    badging = subprocess.check_output([tools / "aapt", "dump", "badging", apk], text=True)
    verify_reports(tag, os.environ.get("ANDROID_RELEASE_CERT_SHA256", ""), certs, badging)


if __name__ == "__main__":
    verify(sys.argv[1])
