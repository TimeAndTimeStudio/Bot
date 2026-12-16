//! Headless Minecraft 26.3 (protocol 777) bot for exercising Time SMP's
//! `/duel` system. It logs in offline-mode, clears the mod's auth dialog
//! (register / login / skin skip), accepts the mod-pushed resource pack, then
//! scripts chat commands on a timer while emitting one JSON object per line so
//! a shell driver can assert on what happened.
//!
//! It reuses TML-Android's `horizon-protocol` for framing, compression and the
//! typed packets, so this binary only contains the little state machine and the
//! dialog/resource-pack handling the test needs.
//!
//! Usage:
//!   duel-bot --host 127.0.0.1 --port 5550 --name DuelBot1 --password secret1 \
//!            --duration 150 --do "3:duel open" --do "40:main"

use std::{
    collections::HashMap,
    io::Write,
    time::{Duration, Instant},
};

use horizon_protocol::{
    connection::Connection,
    crypto::{offline_uuid, uuid_string},
    packets::{configuration as cfg, handshake, login, play, Empty},
    text, PROTOCOL_VERSION,
};
use horizon_world::nbt::Tag;

mod stress;

struct Args {
    host: String,
    port: u16,
    name: String,
    password: String,
    duration: u64,
    /// (seconds after spawn, chat command without the leading slash)
    actions: Vec<(u64, String)>,
    /// Packet-shape stress mode (see stress.rs).
    mode: stress::Mode,
    /// Packets per second the stress mode asks for.
    rate: u32,
    /// Entity targeted by the reach/attack modes.
    attack_id: i32,
    /// Seconds to stay silent after the first position packet, so a world
    /// teleport's warmup can finish before movement starts.
    move_after: u64,
}

fn parse_args() -> Result<Args, String> {
    let mut host = "127.0.0.1".to_string();
    let mut port = 5550u16;
    let mut name = None;
    let mut password = None;
    let mut duration = 240u64;
    let mut actions = Vec::new();
    let mut mode = stress::Mode::None;
    let mut rate = 50u32;
    let mut attack_id = 0i32;
    let mut move_after = 0u64;
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--host" => host = it.next().ok_or("--host needs a value")?,
            "--port" => {
                port = it
                    .next()
                    .ok_or("--port needs a value")?
                    .parse()
                    .map_err(|e| format!("bad --port: {e}"))?
            }
            "--name" => name = Some(it.next().ok_or("--name needs a value")?),
            "--password" => password = Some(it.next().ok_or("--password needs a value")?),
            "--duration" => {
                duration = it
                    .next()
                    .ok_or("--duration needs a value")?
                    .parse()
                    .map_err(|e| format!("bad --duration: {e}"))?
            }
            "--do" => {
                let v = it.next().ok_or("--do needs <secs>:<command>")?;
                let (secs, cmd) = v
                    .split_once(':')
                    .ok_or("--do needs the form <secs>:<command>")?;
                actions.push((
                    secs.parse().map_err(|e| format!("bad --do seconds: {e}"))?,
                    cmd.to_string(),
                ));
            }
            "--mode" => {
                let v = it.next().ok_or("--mode needs a value")?;
                mode = stress::Mode::parse(&v)
                    .ok_or_else(|| format!("unknown --mode {v} (none|timer|flood|vehicle|aim|swap|reach|place|all)"))?;
            }
            "--rate" => {
                rate = it
                    .next()
                    .ok_or("--rate needs a value")?
                    .parse()
                    .map_err(|e| format!("bad --rate: {e}"))?
            }
            "--attack-id" => {
                attack_id = it
                    .next()
                    .ok_or("--attack-id needs a value")?
                    .parse()
                    .map_err(|e| format!("bad --attack-id: {e}"))?
            }
            "--move-after" => {
                move_after = it
                    .next()
                    .ok_or("--move-after needs a value")?
                    .parse()
                    .map_err(|e| format!("bad --move-after: {e}"))?
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(Args {
        host,
        port,
        name: name.ok_or("--name is required")?,
        password: password.ok_or("--password is required")?,
        duration,
        actions,
        mode,
        rate,
        attack_id,
        move_after,
    })
}

fn jesc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

struct Log {
    name: String,
    start: Instant,
}

impl Log {
    fn emit(&self, event: &str, extra: &str) {
        println!(
            "{{\"bot\":\"{}\",\"ms\":{},\"event\":\"{}\"{}}}",
            jesc(&self.name),
            self.start.elapsed().as_millis(),
            jesc(event),
            extra
        );
        let _ = std::io::stdout().flush();
    }
}

/// Every string anywhere under `tag`, used to find the dialog's action ids.
fn collect_strings(tag: &Tag, out: &mut Vec<String>) {
    match tag {
        Tag::String(s) => out.push(s.to_string_lossy()),
        Tag::List(items) => items.iter().for_each(|t| collect_strings(t, out)),
        Tag::Compound(map) => map.values().for_each(|t| collect_strings(t, out)),
        _ => {}
    }
}

/// Answer one `ShowDialog`: register, log in, or skip the skin step.
fn handle_dialog(
    conn: &mut Connection,
    log: &Log,
    tag: &Tag,
    password: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut strings = Vec::new();
    collect_strings(tag, &mut strings);
    let pick = |suffix: &str| strings.iter().find(|s| s.ends_with(suffix)).cloned();

    let click = |id: String, payload: Option<Tag>| {
        cfg::Serverbound::CustomClickAction(cfg::CustomClickAction { id, payload }).encode()
    };

    if let Some(id) = pick("auth/skin_skip") {
        log.emit("dialog", &format!(",\"action\":\"{}\"", jesc(&id)));
        conn.send(&click(id, None))?;
        return Ok(());
    }
    if let Some(id) = pick("auth/register") {
        log.emit("dialog", &format!(",\"action\":\"{}\"", jesc(&id)));
        let payload = Tag::compound([
            ("password", Tag::String(password.into())),
            ("confirm", Tag::String(password.into())),
        ]);
        conn.send(&click(id, Some(payload)))?;
        return Ok(());
    }
    if let Some(id) = pick("auth/login") {
        log.emit("dialog", &format!(",\"action\":\"{}\"", jesc(&id)));
        let payload = Tag::compound([("password", Tag::String(password.into()))]);
        conn.send(&click(id, Some(payload)))?;
        return Ok(());
    }
    let shown: Vec<String> = strings
        .iter()
        .take(10)
        .map(|s| format!("\"{}\"", jesc(s)))
        .collect();
    log.emit(
        "dialog_unknown",
        &format!(",\"strings\":[{}]", shown.join(",")),
    );
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("duel-bot: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args = parse_args()?;
    let log = Log {
        name: args.name.clone(),
        start: Instant::now(),
    };

    let mut conn = Connection::connect(&args.host, args.port, Duration::from_secs(10))?;
    conn.reader
        .set_read_timeout(Some(Duration::from_millis(250)))?;

    // ---- handshake + login hello (offline mode) -----------------------------
    conn.send(
        &handshake::Serverbound::Intention(handshake::Intention {
            protocol: PROTOCOL_VERSION,
            host: args.host.clone(),
            port: args.port,
            intent: handshake::LOGIN,
        })
        .encode(),
    )?;
    conn.send(
        &login::Serverbound::Hello(login::ServerHello {
            name: args.name.clone(),
            uuid: offline_uuid(&args.name),
        })
        .encode(),
    )?;

    // ---- login --------------------------------------------------------------
    loop {
        let (id, payload) = match conn.recv() {
            Ok(p) => p,
            Err(e) if e.is_timed_out() => continue,
            Err(e) => return Err(e.into()),
        };
        match login::Clientbound::decode(id, &payload) {
            Ok(login::Clientbound::Compression(c)) => {
                log.emit("compression", &format!(",\"threshold\":{}", c.threshold));
                conn.set_compression(c.threshold);
            }
            Ok(login::Clientbound::LoginFinished(p)) => {
                log.emit(
                    "login_finished",
                    &format!(
                        ",\"uuid\":\"{}\",\"name\":\"{}\"",
                        uuid_string(p.profile.uuid),
                        jesc(&p.profile.name)
                    ),
                );
                conn.send(&login::Serverbound::LoginAcknowledged(Empty).encode())?;
                break;
            }
            Ok(login::Clientbound::CustomQuery(q)) => {
                conn.send(
                    &login::Serverbound::CustomQueryAnswer(login::CustomQueryAnswer {
                        transaction: q.transaction,
                        payload: None,
                    })
                    .encode(),
                )?;
            }
            Ok(login::Clientbound::CookieRequest(c)) => {
                conn.send(
                    &login::Serverbound::CookieResponse(login::CookieResponse {
                        key: c.key,
                        payload: None,
                    })
                    .encode(),
                )?;
            }
            Ok(login::Clientbound::Disconnect(d)) => {
                log.emit(
                    "disconnect",
                    &format!(",\"phase\":\"login\",\"reason\":\"{}\"", jesc(&d.reason_json)),
                );
                return Ok(());
            }
            Ok(login::Clientbound::Hello(_)) => {
                log.emit(
                    "error",
                    ",\"msg\":\"server requested encryption (online-mode)\"",
                );
                return Ok(());
            }
            Ok(_) => {}
            Err(e) => log.emit(
                "decode_error",
                &format!(",\"phase\":\"login\",\"id\":{},\"msg\":\"{}\"", id, jesc(&e.0)),
            ),
        }
    }

    // ---- configuration ------------------------------------------------------
    conn.send(&cfg::Serverbound::ClientInformation(cfg::ClientInformation::new(8)).encode())?;
    loop {
        let (id, payload) = match conn.recv() {
            Ok(p) => p,
            Err(e) if e.is_timed_out() => continue,
            Err(e) => return Err(e.into()),
        };
        match cfg::Clientbound::decode(id, &payload) {
            Ok(cfg::Clientbound::ResourcePackPush(p)) => {
                log.emit(
                    "resource_pack",
                    &format!(",\"url\":\"{}\",\"required\":{}", jesc(&p.url), p.required),
                );
                // The mod holds configuration until it sees SUCCESSFULLY_LOADED.
                conn.send(
                    &cfg::Serverbound::ResourcePack(cfg::ResourcePackResponse {
                        id: p.id,
                        action: 0,
                    })
                    .encode(),
                )?;
            }
            Ok(cfg::Clientbound::SelectKnownPacks(_)) => {
                conn.send(
                    &cfg::Serverbound::SelectKnownPacks(cfg::SelectKnownPacks { packs: Vec::new() })
                        .encode(),
                )?;
            }
            Ok(cfg::Clientbound::KeepAlive(k)) => {
                conn.send(&cfg::Serverbound::KeepAlive(k).encode())?;
            }
            Ok(cfg::Clientbound::Ping(p)) => {
                conn.send(&cfg::Serverbound::Pong(p).encode())?;
            }
            Ok(cfg::Clientbound::CodeOfConduct(_)) => {
                conn.send(&cfg::Serverbound::AcceptCodeOfConduct(Empty).encode())?;
            }
            Ok(cfg::Clientbound::ShowDialog(d)) => {
                handle_dialog(&mut conn, &log, &d.dialog, &args.password)?;
            }
            Ok(cfg::Clientbound::FinishConfiguration(_)) => {
                conn.send(&cfg::Serverbound::FinishConfiguration(Empty).encode())?;
                log.emit("configuration_done", "");
                break;
            }
            Ok(cfg::Clientbound::Disconnect(d)) => {
                log.emit(
                    "disconnect",
                    &format!(
                        ",\"phase\":\"config\",\"reason\":\"{}\"",
                        jesc(&text::plain(&d.reason, &HashMap::new()))
                    ),
                );
                return Ok(());
            }
            Ok(_) => {}
            Err(e) => log.emit(
                "decode_error",
                &format!(",\"phase\":\"config\",\"id\":{},\"msg\":\"{}\"", id, jesc(&e.0)),
            ),
        }
    }

    // ---- play ---------------------------------------------------------------
    let lang: HashMap<String, String> = HashMap::new();
    let play_start = Instant::now();
    let mut actions: Vec<(Instant, String)> = args
        .actions
        .iter()
        .map(|(s, c)| (play_start + Duration::from_secs(*s), c.clone()))
        .collect();
    let mut in_play = false;
    // Created on the first position packet: that is the first moment the body
    // has real coordinates, and the stress packets must claim the same spot.
    let mut stress: Option<stress::Stress> = None;

    loop {
        match conn.recv() {
            Ok((id, payload)) => match play::Clientbound::decode(id, &payload) {
                Ok(play::Clientbound::Login(p)) => {
                    in_play = true;
                    log.emit(
                        "login_play",
                        &format!(
                            ",\"entity\":{},\"dimension\":\"{}\",\"game_type\":{}",
                            p.player_id,
                            jesc(&p.spawn.dimension),
                            p.spawn.game_type
                        ),
                    );
                    conn.send(&play::Serverbound::PlayerLoaded(Empty).encode())?;
                }
                Ok(play::Clientbound::KeepAlive(k)) => {
                    conn.send(&play::Serverbound::KeepAlive(k).encode())?;
                }
                Ok(play::Clientbound::Ping(p)) => {
                    conn.send(&play::Serverbound::Pong(p).encode())?;
                }
                Ok(play::Clientbound::PlayerPosition(p)) => {
                    if stress.is_none() && args.mode != stress::Mode::None {
                        let mut s = stress::Stress::new(
                            args.mode,
                            args.rate,
                            args.attack_id,
                            [p.position[0], p.position[1], p.position[2]],
                            args.move_after,
                        );
                        log.emit("stress", &format!(",\"start\":\"{}\"", jesc(&s.describe())));
                        s.warm_up();
                        stress = Some(s);
                    }
                    log.emit(
                        "position",
                        &format!(
                            ",\"teleport\":{},\"x\":{:.3},\"y\":{:.3},\"z\":{:.3},\"yaw\":{:.3},\"pitch\":{:.3}",
                            p.teleport, p.position[0], p.position[1], p.position[2], p.yaw, p.pitch
                        ),
                    );
                    conn.send(
                        &play::Serverbound::AcceptTeleportation(play::AcceptTeleportation {
                            id: p.teleport,
                            x: p.position[0],
                            y: p.position[1],
                            z: p.position[2],
                            yaw: p.yaw,
                            pitch: p.pitch,
                        })
                        .encode(),
                    )?;
                    conn.send(&play::Serverbound::ClientTickEnd(Empty).encode())?;
                }
                Ok(play::Clientbound::SystemChat(s)) => {
                    log.emit(
                        "chat",
                        &format!(
                            ",\"overlay\":{},\"text\":\"{}\"",
                            s.overlay,
                            jesc(&text::plain(&s.content, &lang))
                        ),
                    );
                }
                Ok(play::Clientbound::DisguisedChat(d)) => {
                    log.emit(
                        "chat",
                        &format!(
                            ",\"overlay\":false,\"text\":\"{}\"",
                            jesc(&text::plain(&d.message, &lang))
                        ),
                    );
                }
                Ok(play::Clientbound::SetHealth(h)) => {
                    log.emit(
                        "health",
                        &format!(",\"health\":{},\"food\":{}", h.health, h.food),
                    );
                }
                Ok(play::Clientbound::Respawn(_)) => {
                    log.emit("respawn", "");
                    conn.send(&play::Serverbound::PlayerLoaded(Empty).encode())?;
                }
                Ok(play::Clientbound::ChunkBatchFinished(_)) => {
                    conn.send(
                        &play::Serverbound::ChunkBatchReceived(play::ChunkBatchReceived {
                            chunks_per_tick: 64.0,
                        })
                        .encode(),
                    )?;
                }
                Ok(play::Clientbound::Disconnect(d)) => {
                    log.emit(
                        "disconnect",
                        &format!(
                            ",\"phase\":\"play\",\"text\":\"{}\"",
                            jesc(&text::plain(&d.reason, &lang))
                        ),
                    );
                    return Ok(());
                }
                Ok(_) => {}
                Err(e) => log.emit(
                    "decode_error",
                    &format!(",\"phase\":\"play\",\"id\":{},\"msg\":\"{}\"", id, jesc(&e.0)),
                ),
            },
            Err(e) if e.is_timed_out() => {}
            Err(e) if e.is_end_of_stream() => {
                log.emit("eof", "");
                break;
            }
            Err(e) => {
                log.emit("error", &format!(",\"msg\":\"{}\"", jesc(&e.0)));
                break;
            }
        }

        if in_play {
            let now = Instant::now();
            let mut due = Vec::new();
            actions.retain(|(t, c)| {
                if now >= *t {
                    due.push(c.clone());
                    false
                } else {
                    true
                }
            });
            for cmd in due {
                log.emit("command", &format!(",\"cmd\":\"{}\"", jesc(&cmd)));
                conn.send(
                    &play::Serverbound::ChatCommand(play::ChatCommand { command: cmd }).encode(),
                )?;
            }
        }

        if let Some(s) = stress.as_mut() {
            match s.tick(&mut conn) {
                Ok(_) => {}
                Err(e) => {
                    log.emit("stress_error", &format!(",\"msg\":\"{}\"", jesc(&e.to_string())));
                    break;
                }
            }
        }

        if log.start.elapsed() >= Duration::from_secs(args.duration) {
            if let Some(s) = stress.as_ref() {
                log.emit("stress_end", &format!(",\"sent\":{}", s.sent()));
            }
            log.emit("timeout_exit", "");
            break;
        }
    }

    Ok(())
}
