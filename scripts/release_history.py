"""Read-only prepare gate. Run from the repository root after a full checkout."""

import json
import re
import subprocess
import sys
from pathlib import Path


CONFIG = "src-tauri/tauri.conf.json"
NUMERIC_TAG = re.compile(r"v[0-9]+(?:\.[0-9]+){2,3}")
SEGMENT = r"(?:0|[1-9][0-9]?)"
CURRENT_TAG = re.compile(rf"v{SEGMENT}(?:\.{SEGMENT}){{2,3}}")


def parts(version):
    numbers = tuple(map(int, version.split(".")))
    return numbers + (0,) * (4 - len(numbers))


def git(*args):
    return subprocess.check_output(["git", "--no-pager", *args], text=True)


def tagged_config(tag):
    ref = f"refs/tags/{tag}"
    # Distinguish an absent legacy file from an unreadable tag/blob or bad JSON.
    if not git("ls-tree", "--name-only", ref, "--", CONFIG).strip():
        return {}
    return json.loads(git("cat-file", "blob", f"{ref}:{CONFIG}"))


def platform_versions(config, tag, historical=False):
    major, minor, patch, build = parts(tag[1:])
    bundle = config.get("bundle", {})
    # Estimate only absent legacy fields; never replace recorded build numbers.
    legacy_code = major * 10000000 + minor * 100000 + patch * 100 + build
    legacy_mac = f"{major}.{minor}.{patch * 100 + build}"
    android = bundle.get("android", {}).get("versionCode", legacy_code if historical else None)
    mac = bundle.get("macOS", {}).get("bundleVersion", legacy_mac if historical else None)
    if type(android) is not int or android < 0:
        raise ValueError(f"{tag}: invalid Android versionCode")
    # Releases before the three-component mapping also used four components.
    if not isinstance(mac, str) or not re.fullmatch(r"[0-9]+(?:\.[0-9]+){0,3}", mac):
        raise ValueError(f"{tag}: invalid macOS bundleVersion")
    return android, mac


def check_history(tag, config, tags, load_config):
    if not CURRENT_TAG.fullmatch(tag):
        raise ValueError("expected vM.N.P or vM.N.P.B with canonical segments 0-99")
    current = parts(tag[1:])
    android, mac = platform_versions(config, tag)
    for prior in tags:
        if prior == tag or not NUMERIC_TAG.fullmatch(prior):
            continue
        if current <= parts(prior[1:]):
            raise ValueError(f"release tag {tag} must be newer than {prior}")
        old_android, old_mac = platform_versions(load_config(prior), prior, historical=True)
        if android <= old_android:
            raise ValueError(f"{tag}: Android versionCode {android} must exceed {prior}'s {old_android}")
        if parts(mac) <= parts(old_mac):
            raise ValueError(f"{tag}: macOS bundleVersion {mac} must exceed {prior}'s {old_mac}")


if __name__ == "__main__":
    try:
        check_history(sys.argv[1], json.loads(Path(CONFIG).read_text()),
                      git("tag", "--list", "v*").splitlines(), tagged_config)
    except ValueError as error:
        sys.exit(f"Release preflight: {error}")
