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
