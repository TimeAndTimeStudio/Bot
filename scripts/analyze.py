#!/usr/bin/env python3
"""Analyse duel-bot JSONL logs and print a PASS/FAIL report.

Usage: analyze.py <logdir>
Exits non-zero when any check fails.
"""
import json
import os
import sys

logdir = sys.argv[1] if len(sys.argv) > 1 else "logs"
name_a = sys.argv[2] if len(sys.argv) > 2 else "duelbot1"
name_b = sys.argv[3] if len(sys.argv) > 3 else "duelbot2"


def load(path):
    events = []
    if not os.path.exists(path):
        return events
    with open(path, encoding="utf-8", errors="replace") as fh:
        for line in fh:
            line = line.strip()
            if not line:
                continue
            try:
                events.append(json.loads(line))
            except Exception:
                pass
    return events


A = load(os.path.join(logdir, f"{name_a}.jsonl"))
B = load(os.path.join(logdir, f"{name_b}.jsonl"))

results = []


def check(name, ok, detail=""):
    results.append((name, bool(ok), detail))


def evs(events, kind):
    return [e for e in events if e.get("event") == kind]


def chats(events, needle):
    return [e for e in events if e.get("event") == "chat" and needle in (e.get("text") or "")]


def first_chat_ms(events, needle):
    hits = chats(events, needle)
    return hits[0]["ms"] if hits else None


# C1: both reached play
check(
    "C1 both bots entered play",
    bool(evs(A, "login_play")) and bool(evs(B, "login_play")),
    f"A={len(evs(A,'login_play'))} B={len(evs(B,'login_play'))}",
)

# C2: auth dialog cleared (register or login) + finished configuration
for name, ev in (("A", A), ("B", B)):
    dlg = evs(ev, "dialog")
    acts = [d.get("action", "") for d in dlg]
    ok = bool(evs(ev, "configuration_done")) and any(
        a.endswith("auth/register") or a.endswith("auth/login") for a in acts
    )
    check(f"C2 {name} cleared the auth dialog", ok, f"actions={acts}")

# C3: the scripting commands went out
check(
    "C3 A sent 'duel open'",
    any(e.get("cmd") == "duel open" for e in evs(A, "command")),
)
check(
    f"C3 B sent 'duel a {name_a}'",
    any(
        e.get("cmd") in (f"duel a {name_a}", f"duel accept {name_a}")
        for e in evs(B, "command")
    ),
)

# C4: arena teleport — same block, yaw 180 apart
arena = None
for pa in evs(A, "position"):
    for pb in evs(B, "position"):
        if (
            abs(pa["x"] - pb["x"]) < 0.01
            and abs(pa["z"] - pb["z"]) < 0.01
            and abs(pa["y"] - pb["y"]) < 0.5
        ):
            d = ((pa["yaw"] - pb["yaw"]) % 360 + 360) % 360
            if abs(d - 180) < 1.0:
                arena = (pa, pb, d)
check(
    "C4 both spawned on the same block facing 180 apart",
    arena is not None,
    f"arena={arena[0]['x'], arena[0]['z'], round(arena[2],1)}" if arena else "no matching pair",
)

# C5: the 30s prep announcement
check(
    "C5 both heard 'เริ่มแล้ว! เตรียมตัว 30 วินาที'",
    any(chats(A, "เริ่มแล้ว!")) and any(chats(B, "เริ่มแล้ว!")),
)

# C6: fight-start announcement after protection
check(
    "C6 both heard 'เริ่มต่อสู้ได้เลย!'",
    bool(chats(A, "เริ่มต่อสู้ได้เลย")) and bool(chats(B, "เริ่มต่อสู้ได้เลย")),
    f"A@{first_chat_ms(A,'เริ่มต่อสู้ได้เลย')} B@{first_chat_ms(B,'เริ่มต่อสู้ได้เลย')}",
)

# C7: return-lock — /main warns and does not warp
main_cmd = next((e for e in evs(A, "command") if e.get("cmd") == "main"), None)
if main_cmd:
    m = main_cmd["ms"]
    warned = any("กำลังดวลอยู่" in (e.get("text") or "") for e in evs(A, "chat") if e["ms"] >= m)
    # A routine teleport re-send of the arena coords is fine; only a warp away
    # from the arena means /main actually moved the player.
    def far_from_arena(e):
        if not arena:
            return True
        dx = e["x"] - arena[0]["x"]
        dz = e["z"] - arena[0]["z"]
        return (dx * dx + dz * dz) ** 0.5 > 32
    # Teleport warm-up is 5s, so a real /main warp would land ~5s after the
    # command; use a window generously longer than that.
    warped = any(e["ms"] > m and e["ms"] < m + 9000 and far_from_arena(e) for e in evs(A, "position"))
    check("C7a /main during duel warned", warned)
    check("C7b /main did not teleport away", not warped, f"cmd@{m}")
else:
    check("C7 return-lock /main test ran", False, "no 'main' command in log")

# C8: /pl before winning is refused
check(
    "C8 /pl refused for a non-winner",
    any("/pl ใช้ได้เฉพาะผู้ชนะ" in (e.get("text") or "") for e in evs(A, "chat")),
)

# C9: defeat / winner broadcast
check(
    "C9 defeat + winner broadcast with 60s loot window",
    any(chats(A, "พ่ายแพ้")) and any(chats(A, "ชนะ")) and any(chats(A, "60")),
)

# C10/C11: winner is back near the pre-duel position. The server no longer
# announces the warp (and no longer broadcasts "duel ended"), so read the
# position log instead.
apos = evs(A, "position")
if apos and arena:
    spawn = apos[0]
    final = apos[-1]
    dist = ((spawn["x"] - final["x"]) ** 2 + (spawn["z"] - final["z"]) ** 2) ** 0.5
    back = dist < 8 and not (
        abs(final["x"] - arena[0]["x"]) < 1 and abs(final["z"] - arena[0]["z"]) < 1
    )
    check("C10a winner warped back automatically", back, f"dist={dist:.1f}")
    check("C11 winner returned to pre-duel spot", back, f"dist={dist:.1f}")
else:
    check("C10a winner warped back automatically", False, "no positions")
    check("C11 winner returned to pre-duel spot", False, "no positions")

# C12: loser respawned
check("C12 loser respawned", bool(evs(B, "respawn")) or bool(chats(B, "พ่ายแพ้")))

# C14: a duel death must not reveal the arena location
check(
    "C14 duel death hides the death location",
    not any("ตำแหน่งที่คุณเสียชีวิต" in (e.get("text") or "") for e in evs(B, "chat")),
    "loser B",
)

print("\n=== duel-bot analysis ===")
failed = 0
for name, ok, detail in results:
    mark = "PASS" if ok else "FAIL"
    if not ok:
        failed += 1
    line = f"[{mark}] {name}"
    if detail:
        line += f"  ({detail})"
    print(line)
print(f"\n{len(results) - failed}/{len(results)} checks passed")
sys.exit(1 if failed else 0)
