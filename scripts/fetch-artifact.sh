#!/usr/bin/env bash
# Download the freshly built duel-bot binary from the latest GitHub Actions run.
#
#   GITHUB_TOKEN=... ./scripts/fetch-artifact.sh
#
# Environment:
#   REPO    owner/name        (default: TimeAndTimeStudio/Bot)
#   BRANCH  branch            (default: main)
#   OUT     output path       (default: ./bin/duel-bot)
set -euo pipefail

cd "$(dirname "$0")/.."

REPO="${REPO:-TimeAndTimeStudio/Bot}"
BRANCH="${BRANCH:-main}"
OUT="${OUT:-./bin/duel-bot}"
TOKEN="${GITHUB_TOKEN:-${GH_TOKEN:-}}"
if [ -z "$TOKEN" ] && [ -f /var/lib/tmos/tmsystem/work/.ghtok ]; then
  TOKEN="$(cat /var/lib/tmos/tmsystem/work/.ghtok)"
fi
if [ -z "$TOKEN" ]; then
  echo "[fetch] no GitHub token (set GITHUB_TOKEN)" >&2
  exit 1
fi

api() {
  curl -fsSL -H "Authorization: Bearer $TOKEN" -H "Accept: application/vnd.github+json" "$@"
}

run_id="${RUN_ID:-}"
if [ -z "$run_id" ]; then
  echo "[fetch] finding the latest run of $REPO@$BRANCH"
  for _ in $(seq 1 60); do
    page=$(api "https://api.github.com/repos/$REPO/actions/runs?branch=$BRANCH&per_page=1")
    run_id=$(echo "$page" | python3 -c 'import sys,json;d=json.load(sys.stdin);r=d.get("workflow_runs") or [];print(r[0]["id"] if r else "")')
    [ -n "$run_id" ] && break
    sleep 5
  done
fi
[ -n "$run_id" ] || { echo "[fetch] no workflow run found" >&2; exit 1; }
echo "[fetch] run $run_id"

for _ in $(seq 1 120); do
  run=$(api "https://api.github.com/repos/$REPO/actions/runs/$run_id")
  status=$(echo "$run" | python3 -c 'import sys,json;print(json.load(sys.stdin)["status"])')
  conclusion=$(echo "$run" | python3 -c 'import sys,json;print(json.load(sys.stdin).get("conclusion") or "")')
  if [ "$status" = "completed" ]; then
    echo "[fetch] run finished: $conclusion"
    [ "$conclusion" = "success" ] || { echo "[fetch] build did not succeed" >&2; exit 1; }
    break
  fi
  echo "[fetch] status=$status ..."
  sleep 10
done

art_url=$(api "https://api.github.com/repos/$REPO/actions/runs/$run_id/artifacts" \
  | python3 -c 'import sys,json;d=json.load(sys.stdin);a=d.get("artifacts") or [];print(a[0]["archive_download_url"] if a else "")')
[ -n "$art_url" ] || { echo "[fetch] no artifact on run $run_id" >&2; exit 1; }

tmp="$(mktemp -d)"
echo "[fetch] downloading artifact"
curl -fsSL -H "Authorization: Bearer $TOKEN" -o "$tmp/artifact.zip" "$art_url"
python3 -c 'import zipfile,sys; zipfile.ZipFile(sys.argv[1]).extractall(sys.argv[2])' "$tmp/artifact.zip" "$tmp/out"

mkdir -p "$(dirname "$OUT")"
bin="$(find "$tmp/out" -type f -name 'duel-bot' | head -n1)"
[ -n "$bin" ] || { echo "[fetch] duel-bot not found in artifact" >&2; exit 1; }
cp "$bin" "$OUT"
chmod +x "$OUT"
rm -rf "$tmp"
echo "[fetch] wrote $OUT"
"$OUT" --help >/dev/null 2>&1 || true
