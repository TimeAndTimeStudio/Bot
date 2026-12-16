//! Packet-shape stress modes for the anti-cheat test suite.
//!
//! Each mode sends exactly the packet family one check reads, at a chosen rate,
//! so a run proves both halves of the contract: the check fires when the
//! traffic is hostile, and the server survives the rate. Nothing here acts like
//! a "cheat client" beyond the packet shape — the point is to exercise the
//! server's own limits, not to hide from them.
//!
//! Modes:
//!   none    — old behaviour: only the `--do` chat commands
//!   timer   — movement packets faster than a tick (handleMovePlayer → Timer)
//!   flood   — non-movement packets (Interact/UseItemOn → FloodPolicy kick)
//!   vehicle — MoveVehicle at a fixed teleport step (VehiclePolicy)
//!   aim     — look packets whose yaw deltas share one quantum (AimGcd)
//!   swap    — container clicks on the armor slots (AutoArmor hint)
//!   reach   — attack packets aimed at `--attack-id` (Reach / far interaction)
//!   place   — UseItemOn below the feet (FastPlace / Scaffold / Tower)
//!   all     — rotate through every mode above, one second each

use std::time::Instant;

use horizon_protocol::{
    connection::Connection,
    packets::{play, Empty},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    None,
    Timer,
    Flood,
    Vehicle,
    Aim,
    Swap,
    Reach,
    Place,
    All,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        Some(match s {
            "none" => Mode::None,
            "timer" => Mode::Timer,
            "flood" => Mode::Flood,
            "vehicle" => Mode::Vehicle,
            "aim" => Mode::Aim,
            "swap" => Mode::Swap,
            "reach" => Mode::Reach,
            "place" => Mode::Place,
            "all" => Mode::All,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Mode::None => "none",
            Mode::Timer => "timer",
            Mode::Flood => "flood",
            Mode::Vehicle => "vehicle",
            Mode::Aim => "aim",
            Mode::Swap => "swap",
            Mode::Reach => "reach",
            Mode::Place => "place",
            Mode::All => "all",
        }
    }
}

const ALL_ORDER: [Mode; 7] = [
    Mode::Timer,
    Mode::Flood,
    Mode::Aim,
    Mode::Swap,
    Mode::Reach,
    Mode::Place,
    Mode::Vehicle,
];

pub struct Stress {
    mode: Mode,
    /// Packets per second the mode asks the connection to carry.
    rate: u32,
    /// Entity the reach/attack modes hit (`login_play` entity id of the victim).
    attack_id: i32,
    /// Server tick counter we invent, so packets look like a real client's.
    seq: i32,
    /// Fractional packet accumulator; keeps the rate exact at any loop speed.
    acc: f64,
    /// Fractional tick accumulator for the tick-gated modes.
    tick_acc: f64,
    /// Packets already written in the current client tick (timer mode).
    in_tick: u32,
    /// Walking offset around the teleport point: the body must actually move
    /// or the frozen/hover freecam rules fire on a headless client that has no
    /// physics of its own.
    offset: [f64; 2],
    /// Seconds after creation before any packet is sent. A world teleport
    /// refuses movement for its whole warmup, so a run that starts with
    /// `/find` or `/lobby` has to wait it out before stressing anything.
    move_after: u64,
    created: Instant,
    last: Instant,
    /// Current sub-mode and the time it was entered (Mode::All rotation).
    current: Mode,
    phase_start: Instant,
    /// Where the body claims to be. Only the Y wobbles, so physics stays sane.
    pos: [f64; 3],
    /// Quantum used by the Aim mode: every yaw delta is a multiple of this.
    aim_quantum: f32,
    sent: u64,
}

impl Stress {
    pub fn new(
        mode: Mode,
        rate: u32,
        attack_id: i32,
        pos: [f64; 3],
        move_after: u64,
    ) -> Stress {
        Stress {
            mode,
            rate: rate.max(1),
            attack_id,
            seq: 0,
            acc: 0.0,
            tick_acc: 0.0,
            in_tick: 0,
            offset: [0.0, 0.0],
            move_after,
            created: Instant::now(),
            last: Instant::now(),
            current: if mode == Mode::All { ALL_ORDER[0] } else { mode },
            phase_start: Instant::now(),
            pos,
            aim_quantum: 0.01,
            sent: 0,
        }
    }

    pub fn active(&self) -> bool {
        self.mode != Mode::None
    }

    /// Resets the rate timer so the first measurement starts from "now".
    pub fn warm_up(&mut self) {
        self.last = Instant::now();
        self.acc = 0.0;
        self.tick_acc = 0.0;
    }

    pub fn sent(&self) -> u64 {
        self.sent
    }

    /// Whether the mode's packets are gated behind `ClientTickEnd`. Vanilla
    /// buffers them and rejects a burst that arrives inside one tick, so a rate
    /// test has to send them at a tick cadence or it never reaches the check.
    fn tick_gated(mode: Mode) -> bool {
        matches!(
            mode,
            Mode::Timer | Mode::Aim | Mode::Reach | Mode::Place | Mode::Vehicle
        )
    }

    /// Sends whatever the elapsed time has earned.
    ///
    /// Gated modes run on a real 20 TPS cadence: each tick carries
    /// `rate / 20` packets and closes with one `ClientTickEnd`, so "rate 200"
    /// means ten movement packets per tick — a 10x timer, which is the shape
    /// the Timer check is built to see. Ungated modes (interact,
    /// container clicks) go out at the raw rate because nothing buffers them.
    ///
    /// Two separate accumulators, because the two units are not
    /// interchangeable: a packet budget would let a 60/s run fire three ticks
    /// in one 50 ms slice, which vanilla rejects as an invalid movement burst
    /// before any anti-cheat check gets to look at it.
    pub fn tick(&mut self, conn: &mut Connection) -> Result<u64, Box<dyn std::error::Error>> {
        if self.mode == Mode::None {
            return Ok(0);
        }
        if self.mode == Mode::All && self.phase_start.elapsed().as_secs() >= 1 {
            let i = ALL_ORDER
                .iter()
                .position(|m| *m == self.current)
                .unwrap_or(0);
            self.current = ALL_ORDER[(i + 1) % ALL_ORDER.len()];
            self.phase_start = Instant::now();
            self.acc = 0.0;
            self.tick_acc = 0.0;
        }

        let elapsed = self.last.elapsed().as_secs_f64();
        self.last = Instant::now();
        // A world teleport owns the body for its warmup and cancels on any
        // movement, so stay silent until the warmup is actually over.
        if self.created.elapsed().as_secs() < self.move_after {
            return Ok(0);
        }
        let mode = self.current;
        let mut sent = 0u64;

        if Self::tick_gated(mode) {
            // Cap at 4 ticks of backlog: a stalled read must not replay a
            // whole second of ticks at once.
            self.tick_acc = (self.tick_acc + elapsed * TICKS_PER_SECOND as f64).min(4.0);
            let mut ticks = self.tick_acc.floor() as u32;
            self.tick_acc -= ticks as f64;
            clamp_burst(&mut ticks);
            let per_tick = (self.rate / TICKS_PER_SECOND).max(1);
            for _ in 0..ticks {
                self.in_tick = 0;
                for _ in 0..per_tick {
                    self.in_tick += 1;
                    self.seq = self.seq.wrapping_add(1);
                    let packet = self.packet_for(mode);
                    conn.send(&packet.encode())?;
                    self.sent += 1;
                    sent += 1;
                }
                conn.send(&play::Serverbound::ClientTickEnd(Empty).encode())?;
            }
            return Ok(sent);
        }

        self.acc = (self.acc + elapsed * self.rate as f64).min(self.rate as f64 * 2.0);
        let mut due = self.acc.floor() as u32;
        self.acc -= due as f64;
        clamp_burst(&mut due);
        for _ in 0..due {
            self.seq = self.seq.wrapping_add(1);
            let packet = self.packet_for(mode);
            conn.send(&packet.encode())?;
            self.sent += 1;
            sent += 1;
        }
        Ok(sent)
    }

    fn packet_for(&mut self, mode: Mode) -> play::Serverbound {
        match mode {
            Mode::Timer => self.move_packet(),
            Mode::Flood => self.flood_packet(),
            Mode::Vehicle => self.vehicle_packet(),
            Mode::Aim => self.aim_packet(),
            Mode::Swap => self.swap_packet(),
            Mode::Reach => play::Serverbound::Attack(play::Attack {
                id: self.attack_id,
            }),
            Mode::Place => self.place_packet(),
            Mode::None | Mode::All => unreachable!(),
        }
    }

    fn move_packet(&mut self) -> play::Serverbound {
        // A timer hack does not invent packet types: it sends more *ticks*, so
        // every simulated tick still carries one position and one rotation.
        // Vanilla hard-kicks a second position packet inside one real tick
        // (`receivedPositionThisTick` -> invalid_player_movement), so the first
        // packet of the tick carries the position and the rest are rotation
        // only. Sending two positions per tick would test vanilla's gate, not
        // the Timer check.
        let yaw = self.seq as f32 * 0.7;
        if self.in_tick <= 1 {
            // A headless bot has no physics, so two separate freecam rules would
            // fire on a body that never moves: FrozenWithLivePackets (a body that
            // stays put while packets keep coming) and Hover. Walk around the
            // teleport point instead, so the run measures what it names.
            // Walk a 12-block square: a real client covers ground, and a body
            // that only jitters in place trips the frozen/hover freecam rules.
            let leg = ((self.seq / 60) % 4) as usize;
            let step = (self.seq % 60) as f64 * 0.02;
            let (x, z) = match leg {
                0 => (step, 0.0),
                1 => (1.2, step),
                2 => (1.2 - step, 1.2),
                _ => (0.0, 1.2 - step),
            };
            self.offset[0] = x;
            self.offset[1] = z;
            // Never claim the ground while the body is off it: a packet that
            // says `onGround` with no support underneath is the FreecamFalseGround
            // signature, and this bot has no physics to rest on.
            play::Serverbound::MovePlayerPosRot(play::MovePlayerPosRot {
                x: self.pos[0] + self.offset[0],
                y: self.pos[1],
                z: self.pos[2] + self.offset[1],
                yaw,
                pitch: 0.0,
                flags: 0,
            })
        } else {
            play::Serverbound::MovePlayerRot(play::MovePlayerRot {
                yaw,
                pitch: 0.0,
                flags: 0,
            })
        }
    }

    fn flood_packet(&mut self) -> play::Serverbound {
        // Interact is the cheapest packet the flood counter sees and does not
        // touch the world, so rate is measured without side effects.
        play::Serverbound::Interact(play::Interact {
            id: 0,
            hand: 0,
            location: [0.0, 0.0, 0.0],
            secondary: false,
        })
    }

    fn vehicle_packet(&mut self) -> play::Serverbound {
        // A fixed 30-block step every packet: far past antiCheatVehicleMaxStep.
        let step = (self.seq % 2) as f64 * 30.0;
        play::Serverbound::MoveVehicle(play::MoveVehicleRequest {
            position: [self.pos[0] + step, self.pos[1], self.pos[2]],
            yaw: 0.0,
            pitch: 0.0,
            on_ground: true,
        })
    }

    fn aim_packet(&mut self) -> play::Serverbound {
        // Every delta is an exact multiple of aim_quantum, which is what a
        // rotation-computing client produces and a mouse never does.
        let ticks = (self.seq % 512) as f32;
        let yaw = (ticks * 3.0 * self.aim_quantum) % 360.0;
        play::Serverbound::MovePlayerRot(play::MovePlayerRot {
            yaw,
            pitch: 0.0,
            flags: 0,
        })
    }

    fn swap_packet(&mut self) -> play::Serverbound {
        // Armor slots are 5..=8 in InventoryMenu; clicking them with an empty
        // carried stack is rejected by the server but still reaches the hook.
        let slot = 5 + (self.seq % 4) as i16;
        play::Serverbound::ContainerClick(play::ContainerClick {
            container: 0,
            state: 0,
            slot,
            button: 1,
            input: 0,
            changed: Vec::new(),
            carried: None,
        })
    }

    fn place_packet(&mut self) -> play::Serverbound {
        // Below the feet, face up: the shape a scaffold/tower script produces.
        let x = self.pos[0].floor() as i32;
        let y = self.pos[1].floor() as i32 - 1;
        let z = self.pos[2].floor() as i32;
        play::Serverbound::UseItemOn(play::UseItemOn {
            hand: 0,
            pos: [x, y, z],
            face: 1,
            cursor: [0.5, 0.5, 0.5],
            inside: false,
            world_border: false,
            sequence: self.seq,
        })
    }

    pub fn describe(&self) -> String {
        format!(
            "mode={} rate={}/s attack_id={} pos={:.1},{:.1},{:.1}",
            self.mode.name(),
            self.rate,
            self.attack_id,
            self.pos[0],
            self.pos[1],
            self.pos[2]
        )
    }
}

/// Vanilla's tick rate; a gated mode divides its rate by this.
const TICKS_PER_SECOND: u32 = 20;

/// Cap one loop iteration: a stalled read must not turn a rate test into a
/// crash test by dumping the whole backlog at once.
fn clamp_burst(due: &mut u32) {
    if *due > 5000 {
        *due = 5000;
    }
}
