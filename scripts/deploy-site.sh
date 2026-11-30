#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BUILD="$ROOT/.site-build/ccflashv5"
PAGES_REPO="$ROOT/.site-pages/ccflashv5.github.io"
REMOTE="https://github.com/ccflashv5/ccflashv5.github.io.git"
COMMIT_MESSAGE="${1:-chore: update ccflashv5 website}"

bash "$ROOT/scripts/build-site.sh"

if [ ! -d "$PAGES_REPO/.git" ]; then
  mkdir -p "$ROOT/.site-pages"
  git clone "$REMOTE" "$PAGES_REPO"
fi

rsync -a --delete --exclude ".git/" "$BUILD/" "$PAGES_REPO/"
git -C "$PAGES_REPO" add -A

if git -C "$PAGES_REPO" diff --cached --quiet; then
  printf 'No website changes to deploy.\n'
  exit 0
fi

git -C "$PAGES_REPO" commit -m "$COMMIT_MESSAGE"
git -C "$PAGES_REPO" push

printf 'Deployed: https://ccflashv5.github.io/\n'
