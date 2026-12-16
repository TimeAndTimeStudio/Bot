# Bot

Headless Minecraft **26.3 (protocol 777)** bot used to exercise Time SMP's
`/duel` ("ท้าประลอง") system end to end, plus the driver that runs two bots
against a live server and asserts on the result.

The protocol stack is not reimplemented here: it reuses TML-Android's
`horizon-protocol` crate (framing, compression, encryption, typed packets and
NBT). The CI build checks that repository out as a sibling.

## What the bot does

`duel-bot` connects offline-mode, then walks the connection states:

1. **login** — handshake, `ServerboundHello` with the offline UUID, compression.
2. **configuration** — answers `SelectKnownPacks`, accepts the code of conduct,
   reports the mod-pushed resource pack as `SUCCESSFULLY_LOADED`, and answers the
   mod's auth dialog (`auth/register`, `auth/login`, then `auth/skin_skip`).
3. **play** — answers keep-alives/pings, accepts teleports, responds to chunk
   batches, and runs a small schedule of chat commands.

Every event is written as one JSON object per line so a driver can assert on it:

```
{"bot":"DuelBot1","ms":1234,"event":"position","teleport":5,"x":1.5,"y":70.0,"z":1.5,"yaw":42.0,"pitch":0.0}
```

Events: `compression`, `login_finished`, `dialog`, `resource_pack`,
`configuration_done`, `login_play`, `position`, `chat`, `health`, `respawn`,
`command`, `disconnect`, `error`, `eof`, `timeout_exit`.

## Usage

```
duel-bot --host 127.0.0.1 --port 5550 \
         --name DuelBot1 --password 'secret123' \
         --duration 175 \
         --do "5:duel open" \
         --do "28:main"
```

| flag | meaning |
| --- | --- |
| `--host` / `--port` | server address (default `127.0.0.1:5550`) |
| `--name` | player name (must be whitelisted) |
| `--password` | account password; the bot registers on first join and logs in after |
| `--duration` | seconds to stay connected before exiting |
| `--do <secs>:<command>` | send a chat command `secs` after joining the world (repeatable) |
| `--mode <name>` | packet-shape stress mode (see below; default `none`) |
| `--rate <n>` | packets per second for the stress mode (default `50`) |
| `--attack-id <id>` | entity id the `reach` mode attacks (the victim's `login_play` id) |

### Stress modes

Each mode sends exactly the packet family one anti-cheat check reads, so a run
shows whether the check fires on hostile traffic *and* whether the server holds
up under the rate.

| mode | packets | check it exercises |
| --- | --- | --- |
| `timer` | `MovePlayerPosRot` at a fixed rate | `Timer` (packet rate ceiling) |
| `flood` | `Interact` | `FloodPolicy` (kicks above 120/s × 3 windows) |
| `vehicle` | `MoveVehicle` with a 30-block step | `VehiclePolicy` |
| `aim` | `MovePlayerRot` with one shared rotation quantum | `AimGcd` |
| `swap` | `ContainerClick` on armor slots 5–8 | `AutoArmor` hint |
| `reach` | `Attack` on `--attack-id` | `Reach` / far-interaction |
| `place` | `UseItemOn` below the feet | `FastPlace` / `Scaffold` / `Tower` |
| `all` | every mode above, one second each | all of the above |

Every mode is rate-limited by `--rate` and capped at 5000 packets per loop
iteration, so a stalled read cannot turn a rate test into a crash test.

```
# 300 movement packets/s for 60s: Timer must fire, the server must survive
duel-bot --name StressTimer --password 'secret123' --duration 60 \
         --mode timer --rate 300

# 400 interact packets/s: FloodPolicy must kick after 3 seconds
duel-bot --name StressFlood --password 'secret123' --duration 60 \
         --mode flood --rate 400
```

## Build (GitHub Actions only)

Pushing to `main` runs `.github/workflows/build.yml`, which checks out this repo
and TML-Android side by side, builds `--release` and uploads the binary as an
artifact. No local build is used.

Fetch the artifact:

```
GITHUB_TOKEN=... ./scripts/fetch-artifact.sh     # -> ./bin/duel-bot
```

## Full round test

```
GITHUB_TOKEN=... ./scripts/fetch-artifact.sh
./scripts/duel-test.sh
```

The driver whitelists `DuelBot1`/`DuelBot2`, has `DuelBot1` open a challenge and
`DuelBot2` accept it, checks the arena teleport (same block, 180° apart), the
30s preparation window, that `/main` is refused mid-duel, kills the loser from
the console, waits out the winner's 60s loot window and then analyses the logs
(`scripts/analyze.py`). It removes the bots from the whitelist on exit.

Environment overrides: `BIN`, `MC_DIR`, `TMUX_SESSION`, `HOST`, `PORT`, `LOGDIR`.
