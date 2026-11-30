"""Clean a draft, then independently re-read its complete asset list before publishing."""

import json
import os
import subprocess
import sys


def check_draft(mode, tag, repo, gh):
    release = json.loads(gh("release", "view", tag, "--repo", repo, "--json", "databaseId,isDraft,tagName"))
    rid = release["databaseId"]
    if release["isDraft"] is not True or release["tagName"] != tag or type(rid) is not int or rid <= 0:
        raise ValueError("Not the expected draft release")
    endpoint = f"repos/{repo}/releases"
    pages = json.loads(gh("api", "--paginate", "--slurp", f"{endpoint}/{rid}/assets?per_page=100"))
    version = tag.removeprefix("v")
    expected = {f"CC-Flash_{version}_{suffix}" for suffix in ("x64.dmg", "aarch64.dmg", "x64-setup.exe")}
    expected.add(f"CC-Flash-{tag}-android-arm64-v8a.apk")
    if not isinstance(pages, list) or not all(isinstance(page, list) for page in pages):
        raise ValueError("Malformed asset listing")
    seen = set()
    extra = []
    for page in pages:
        for asset in page:
            name, aid = asset["name"], asset["id"]
            if not isinstance(name, str) or name in seen or type(aid) is not int or aid <= 0:
                raise ValueError("Invalid or duplicate release asset")
            seen.add(name)
            if name not in expected:
                extra.append(aid)
            elif asset["state"] != "uploaded" or asset["size"] <= 0:
                raise ValueError(f"Incomplete asset: {name}")
    if expected - seen:
        raise ValueError(f"Missing assets: {sorted(expected - seen)}")
    if mode == "clean":
        for aid in extra:
            gh("api", "--method", "DELETE", f"{endpoint}/assets/{aid}")
    elif mode != "verify" or extra:
        raise ValueError("Draft asset list does not exactly match the allowlist")


if __name__ == "__main__":
    check_draft(sys.argv[1], os.environ["GITHUB_REF_NAME"], os.environ["GITHUB_REPOSITORY"],
                lambda *args: subprocess.check_output(["gh", *args], text=True))
