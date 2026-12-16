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
    packets::play::{self, Empty},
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
    pub fn new(mode: Mode, rate: u32, attack_id: i32, pos: [f64; 3]) -> Stress {
        Stress {
            mode,
            rate: rate.max(1),
            attack_id,
            seq: 0,
            acc: 0.0,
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
    }

    pub fn sent(&self) -> u64 {
        self.sent
    }

    /// Sends whatever the elapsed time has earned. Returns the number of
    /// packets written so the caller can bound its own logging.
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
        }

        let elapsed = self.last.elapsed().as_secs_f64();
        self.last = Instant::now();
        // Cap one tick's burst: a stalled loop must not dump a million packets
        // and turn a rate test into a crash test.
        self.acc = (self.acc + elapsed * self.rate as f64).min(self.rate as f64 * 2.0);
        let mut due = self.acc.floor() as u32;
        self.acc -= due as f64;
        clamp_burst(&mut due);
        if due == 0 {
            return Ok(0);
        }

        let mode = self.current;
        for _ in 0..due {
            self.seq = self.seq.wrapping_add(1);
            let packet = match mode {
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
            };
            conn.send(&packet.encode())?;
            self.sent += 1;
        }
        Ok(due as u64)
    }

    fn move_packet(&mut self) -> play::Serverbound {
        // A tick's worth of vertical motion so the body is not frozen while
        // the packet rate is 10x normal: physics must still look plausible.
        let phase = (self.seq % 40) as f64 / 40.0;
        let y = self.pos[1] + (phase * std::f64::consts::TAU).sin() * 0.05;
        play::Serverbound::MovePlayerPosRot(play::MovePlayerPosRot {
            x: self.pos[0],
            y,
            z: self.pos[2],
            yaw: self.seq as f32 * 0.7,
            pitch: 0.0,
            flags: 1,
        })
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
        play::Serverbound::MoveVehicleRequest(play::MoveVehicleRequest {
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
            flags: 1,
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

/// Cap one loop iteration: a stalled read must not turn a rate test into a
/// crash test by dumping the whole backlog at once.
fn clamp_burst(due: &mut u32) {
    if *due > 5000 {
        *due = 5000;
    }
}

/// Send one keep-alive-shaped packet, used by the driver to prove the
/// connection is still alive after a rate test.
pub fn ping(conn: &mut Connection) -> Result<(), Box<dyn std::error::Error>> {
    conn.send(&play::Serverbound::ClientTickEnd(Empty).encode())?;
    Ok(())
}
