#!/usr/bin/env bash
# Drive two duel-bots through a full /duel round on a live Time SMP server.
#
#   ./scripts/duel-test.sh
#
# Environment:
#   BIN           path to the duel-bot binary        (default: ./bin/duel-bot)
#   MC_DIR        the server directory               (default: /var/lib/tmos/tmsystem/mcserver)
#   TMUX_SESSION  the server console tmux session    (default: mc)
#   HOST / PORT   server address                     (default: 127.0.0.1:5550)
#   LOGDIR        where the JSONL logs go            (default: ./logs/<timestamp>)
#
# It whitelists DuelBot1/2, runs the round, kills the loser from the console,
# waits for the winner's 60s loot window to auto-finish, then analyses the logs
# and removes the bots from the whitelist.
set -uo pipefail

cd "$(dirname "$0")/.."

BIN="${BIN:-./bin/duel-bot}"
MC_DIR="${MC_DIR:-/var/lib/tmos/tmsystem/mcserver}"
TMUX_SESSION="${TMUX_SESSION:-mc}"
HOST="${HOST:-127.0.0.1}"
PORT="${PORT:-5550}"
PASSWORD="${PASSWORD:-DuelTest123!}"
BOT_A="${BOT_A:-duelbot1}"
BOT_B="${BOT_B:-duelbot2}"
LOGDIR="${LOGDIR:-./logs/$(date +%Y%m%d-%H%M%S)}"
ACCOUNTS="$MC_DIR/config/timesmp/accounts.json"

mkdir -p "$LOGDIR"
echo "[duel-test] logs -> $LOGDIR"

if [ ! -x "$BIN" ]; then
  echo "[duel-test] bot binary not found/executable: $BIN" >&2
  echo "[duel-test] build it on GitHub and run scripts/fetch-artifact.sh first" >&2
  exit 1
fi

console() { tmux send-keys -t "$TMUX_SESSION" "/$1" C-m; }

count_tagged_drops() { # <entity-tag> -> number of item entities carrying the tag
  # Marker-delimited: count only the DUEL_ITEM_PRESENT lines produced after the
  # last marker, so stale console scrollback never inflates the result.
  local tag="$1"
  tmux send-keys -t "$TMUX_SESSION" "/say ---DUEL-MARK---" C-m
  sleep 0.6
  tmux send-keys -t "$TMUX_SESSION" \
    "/execute in timesmp:find as @e[type=item,tag=$tag] run say DUEL_ITEM_PRESENT" C-m
  sleep 1
  tmux capture-pane -t "$TMUX_SESSION" -p -S -200 \
    | awk '/---DUEL-MARK---/{n=0;next} /DUEL_ITEM_PRESENT/{n++} END{print n+0}'
}

wait_grep() { # <file> <fixed-string> <timeout-seconds>
  local f="$1" needle="$2" t="${3:-60}" i=0
  local max=$((t * 2))
  while [ "$i" -lt "$max" ]; do
    if [ -f "$f" ] && grep -qF -- "$needle" "$f"; then return 0; fi
    sleep 0.5
    i=$((i + 1))
  done
  return 1
}

echo "[duel-test] whitelisting $BOT_A / $BOT_B"
console "whitelist add $BOT_A"
console "whitelist add $BOT_B"

wait_whitelisted() { # <name> <timeout-seconds>
  local who="$1" t="${2:-20}" i=0
  while [ "$i" -lt $((t * 2)) ]; do
    if [ -f "$MC_DIR/whitelist.json" ] && grep -qi "\"$who\"" "$MC_DIR/whitelist.json"; then
      return 0
    fi
    sleep 0.5
    i=$((i + 1))
  done
  return 1
}
wait_whitelisted "$BOT_A" 20 || echo "[duel-test] WARN: $BOT_A not confirmed in whitelist"
wait_whitelisted "$BOT_B" 20 || echo "[duel-test] WARN: $BOT_B not confirmed in whitelist"

[ -f "$ACCOUNTS" ] && cp "$ACCOUNTS" "$LOGDIR/accounts.before.json"

cleanup() {
  echo "[duel-test] removing bots from the whitelist"
  console "whitelist remove $BOT_A"
  console "whitelist remove $BOT_B"
}
trap cleanup EXIT

echo "[duel-test] starting $BOT_A (opens the challenge)"
"$BIN" --host "$HOST" --port "$PORT" --name "$BOT_A" --password "$PASSWORD" \
  --duration 175 \
  --do "5:duel open" \
  --do "28:main" \
  --do "30:pl" \
  > "$LOGDIR/$BOT_A.jsonl" 2> "$LOGDIR/$BOT_A.err" &
PID_A=$!

sleep 3

echo "[duel-test] starting $BOT_B (accepts, then dies)"
"$BIN" --host "$HOST" --port "$PORT" --name "$BOT_B" --password "$PASSWORD" \
  --duration 175 \
  --do "12:duel accept $BOT_A" \
  > "$LOGDIR/$BOT_B.jsonl" 2> "$LOGDIR/$BOT_B.err" &
PID_B=$!

echo "[duel-test] waiting for both bots to join"
wait_grep "$LOGDIR/$BOT_A.jsonl" '"event":"login_play"' 40 || echo "[duel-test] WARN: $BOT_A did not join"
wait_grep "$LOGDIR/$BOT_B.jsonl" '"event":"login_play"' 40 || echo "[duel-test] WARN: $BOT_B did not join"

echo "[duel-test] waiting for the fight to start (protection over)"
if wait_grep "$LOGDIR/$BOT_A.jsonl" 'เริ่มต่อสู้ได้เลย' 90; then
  echo "[duel-test] fight started"
else
  echo "[duel-test] WARN: fight-start announcement not seen"
fi

echo "[duel-test] giving the loser an item so drops can be observed"
console "give $BOT_B minecraft:diamond 5"
sleep 1

echo "[duel-test] killing $BOT_B from the console"
console "kill $BOT_B"
sleep 4

ITEMS_AFTER_DEATH=$(count_tagged_drops timesmp_duel_drop)
echo "[duel-test] tagged drops after death: $ITEMS_AFTER_DEATH"

echo "[duel-test] waiting for the winner's loot window to auto-finish"
if wait_grep "$LOGDIR/$BOT_A.jsonl" 'กลับสู่ตำแหน่งก่อนการดวลแล้ว' 120; then
  echo "[duel-test] winner warped back"
else
  echo "[duel-test] WARN: auto-warp message not seen"
fi
sleep 3

ITEMS_AFTER_FINISH=$(count_tagged_drops timesmp_duel_drop)
echo "[duel-test] tagged drops after finish: $ITEMS_AFTER_FINISH"

echo "[duel-test] waiting for the bots to finish"
wait "$PID_A" 2>/dev/null
wait "$PID_B" 2>/dev/null

echo
python3 scripts/analyze.py "$LOGDIR" "$BOT_A" "$BOT_B"
ANALYZE_RC=$?

if [ "$ITEMS_AFTER_DEATH" -gt 0 ] && [ "$ITEMS_AFTER_FINISH" -eq 0 ]; then
  echo "[PASS] C13 duel drops appeared on death and were swept at finish"
else
  echo "[FAIL] C13 duel drops (after_death=$ITEMS_AFTER_DEATH after_finish=$ITEMS_AFTER_FINISH)"
  ANALYZE_RC=1
fi

exit "$ANALYZE_RC"
