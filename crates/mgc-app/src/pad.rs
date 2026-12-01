//! GAMEPAD INPUT (player design 2026-11-30): `gilrs` polled once per
//! frame. The pad's digital state — buttons, triggers past a
//! threshold, stick half-axes past a threshold — is diffed against the
//! last frame into press/release edges ([`PadEdge`]), which the app
//! runs through the pad map (`keymap::Padmap`) exactly as it runs key
//! presses through the key map. The sticks' analog values ride along
//! for the flight roles (left = throttle/strafe, right = aim).
//!
//! Diffing STATE rather than forwarding gilrs's events keeps every pad
//! shape on one path: triggers that report as buttons or as axes, a
//! D-pad that reports as buttons or as a hat axis.
//!
//! One pad drives the game: the last one that was touched. A pad that
//! disconnects releases everything it held.

use crate::keymap::{Pad, PadFamily};
use gilrs::{Axis, Button, GamepadId, Gilrs};
use std::collections::HashSet;

/// A trigger or stick half-axis counts as pressed past this…
const PRESS: f32 = 0.5;
/// …and as released below this (hysteresis: no chatter at the edge).
const RELEASE: f32 = 0.35;

/// One digital edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PadEdge {
    pub pad: Pad,
    pub down: bool,
}

/// The pad layer's live state.
pub struct PadInput {
    gilrs: Option<Gilrs>,
    /// The pad that drives the game.
    active: Option<GamepadId>,
    /// The digital inputs down as of the last poll.
    down: HashSet<Pad>,
    /// The raw sticks, x right / y UP, -1..=1 (no deadzone applied).
    pub left: (f32, f32),
    pub right: (f32, f32),
    /// The raw trigger pulls, 0..=1 (the input overlay).
    pub triggers: (f32, f32),
    /// The driving pad's name (the input overlay).
    pub name: Option<String>,
}

impl PadInput {
    /// Start the pad backend. A machine with no backend (no udev, a
    /// sandbox) plays on without pads.
    pub fn new() -> Self {
        let gilrs = match Gilrs::new() {
            Ok(g) => Some(g),
            Err(gilrs::Error::NotImplemented(g)) => {
                eprintln!("note: gamepads: not supported on this platform");
                Some(g)
            }
            Err(e) => {
                eprintln!("note: gamepads unavailable: {e}");
                None
            }
        };
        let mut me = PadInput {
            gilrs,
            active: None,
            down: HashSet::new(),
            left: (0.0, 0.0),
            right: (0.0, 0.0),
            triggers: (0.0, 0.0),
            name: None,
        };
        if let Some(g) = &me.gilrs {
            // A pad already plugged in at boot drives the game at once.
            if let Some((id, pad)) = g.gamepads().next() {
                println!(
                    "gamepad: {} connected (mapping: {:?})",
                    pad.name(),
                    pad.mapping_source()
                );
                crate::keymap::set_pad_family(PadFamily::of_vendor(pad.vendor_id()));
                me.active = Some(id);
            }
        }
        me
    }

    /// The pad inputs down as of the last poll (the input overlay).
    pub fn held(&self) -> Vec<Pad> {
        let mut v: Vec<Pad> = self.down.iter().copied().collect();
        v.sort();
        v
    }

    /// Drain the backend's events and return this frame's edges. An
    /// unfocused window reads the pad as idle (everything releases):
    /// a pad driving another window must not fly this one.
    pub fn poll(&mut self, focused: bool) -> Vec<PadEdge> {
        let Some(g) = &mut self.gilrs else {
            return Vec::new();
        };
        let mut lost = false;
        while let Some(ev) = g.next_event() {
            match ev.event {
                gilrs::EventType::Connected => {
                    let pad = g.gamepad(ev.id);
                    println!(
                        "gamepad: {} connected (mapping: {:?})",
                        pad.name(),
                        pad.mapping_source()
                    );
                    if self.active.is_none() {
                        crate::keymap::set_pad_family(PadFamily::of_vendor(pad.vendor_id()));
                        self.active = Some(ev.id);
                    }
                }
                gilrs::EventType::Disconnected => {
                    println!("gamepad: {} disconnected", g.gamepad(ev.id).name());
                    if self.active == Some(ev.id) {
                        self.active = None;
                        lost = true;
                    }
                }
                // Any real input makes its pad the active one.
                gilrs::EventType::ButtonPressed(..) | gilrs::EventType::AxisChanged(..)
                    if self.active != Some(ev.id) =>
                {
                    let moved = match ev.event {
                        gilrs::EventType::AxisChanged(_, v, _) => v.abs() > PRESS,
                        _ => true,
                    };
                    if moved {
                        let pad = g.gamepad(ev.id);
                        crate::keymap::set_pad_family(PadFamily::of_vendor(pad.vendor_id()));
                        self.active = Some(ev.id);
                        lost = true; // the old pad's holds must not stick
                    }
                }
                _ => {}
            }
        }
        let mut now = HashSet::new();
        self.left = (0.0, 0.0);
        self.right = (0.0, 0.0);
        self.triggers = (0.0, 0.0);
        self.name = self
            .active
            .and_then(|id| g.connected_gamepad(id))
            .map(|p| p.name().to_string());
        if let Some(id) = self.active
            && !lost
            && focused
            && let Some(pad) = g.connected_gamepad(id)
        {
            let btn = |b: Button| pad.is_pressed(b);
            let val = |b: Button| pad.button_data(b).map_or(0.0, |d| d.value());
            let axis = |a: Axis| pad.value(a);
            for (b, p) in [
                (Button::South, Pad::South),
                (Button::East, Pad::East),
                (Button::West, Pad::West),
                (Button::North, Pad::North),
                (Button::LeftTrigger, Pad::Lb),
                (Button::RightTrigger, Pad::Rb),
                (Button::LeftThumb, Pad::L3),
                (Button::RightThumb, Pad::R3),
                (Button::Select, Pad::View),
                (Button::Start, Pad::Menu),
                (Button::DPadUp, Pad::Up),
                (Button::DPadDown, Pad::Down),
                (Button::DPadLeft, Pad::Left),
                (Button::DPadRight, Pad::Right),
            ] {
                if btn(b) {
                    now.insert(p);
                }
            }
            // Analog-ish inputs: triggers, the hat-axis D-pad, the
            // stick half-axes — thresholded with hysteresis.
            let was = |p: Pad| self.down.contains(&p);
            let mut thresh = |v: f32, p: Pad| {
                if v > PRESS || (was(p) && v > RELEASE) {
                    now.insert(p);
                }
            };
            // The triggers: a mapped trigger button when the controller
            // database knows the pad; otherwise the raw Z axes, which
            // is where Linux's xpad (and most evdev pads) put them —
            // 0..max at rest..full, scaled by gilrs to -1..1, so
            // rescaled back to 0..1 here. No data until the first
            // event: a resting trigger reads 0, never the midpoint.
            let trigger = |b: Button, z: Axis| {
                if pad.button_code(b).is_some() {
                    val(b)
                } else {
                    pad.axis_data(z).map_or(0.0, |d| (d.value() + 1.0) / 2.0)
                }
            };
            self.triggers = (
                trigger(Button::LeftTrigger2, Axis::LeftZ),
                trigger(Button::RightTrigger2, Axis::RightZ),
            );
            thresh(self.triggers.0, Pad::Lt);
            thresh(self.triggers.1, Pad::Rt);
            let (dx, dy) = (axis(Axis::DPadX), axis(Axis::DPadY));
            thresh(-dx, Pad::Left);
            thresh(dx, Pad::Right);
            thresh(dy, Pad::Up);
            thresh(-dy, Pad::Down);
            self.left = (axis(Axis::LeftStickX), axis(Axis::LeftStickY));
            self.right = (axis(Axis::RightStickX), axis(Axis::RightStickY));
            let (l, r) = (self.left, self.right);
            thresh(l.1, Pad::LsUp);
            thresh(-l.1, Pad::LsDown);
            thresh(-l.0, Pad::LsLeft);
            thresh(l.0, Pad::LsRight);
            thresh(r.1, Pad::RsUp);
            thresh(-r.1, Pad::RsDown);
            thresh(-r.0, Pad::RsLeft);
            thresh(r.0, Pad::RsRight);
        }
        let mut edges: Vec<PadEdge> = self
            .down
            .difference(&now)
            .map(|&pad| PadEdge { pad, down: false })
            .collect();
        edges.extend(
            now.difference(&self.down)
                .map(|&pad| PadEdge { pad, down: true }),
        );
        // Deterministic order within a frame: releases first, then
        // presses, each in layout order (the layer button before the
        // button it chords is not guaranteed — a chord pressed in one
        // frame resolves against the layer state BEFORE the frame;
        // presses of the layer itself sort first to cover that).
        edges.sort_by_key(|e| (e.down, e.pad != crate::keymap::PAD_LAYER, e.pad));
        self.down = now;
        edges
    }
}

/// Where full deflection counts as full: the OUTER deadzone. Real
/// sticks rarely report a clean 1.0 at the rim (worn springs, round
/// gates read by square ranges), and a stick that tops out at 0.9 used
/// to fly 12% slower than the key — full back no longer outran a
/// vulture (player, 2026-12-01). Full stick must equal the key.
const RIM: f32 = 0.9;

/// A stick through the radial deadzones, rescaled so the response
/// starts at zero at the inner edge and reaches 1 at [`RIM`] (no jump,
/// no lost range, full speed guaranteed).
pub fn deadzone(v: (f32, f32), dz: f32) -> (f32, f32) {
    let dz = dz.clamp(0.0, 0.5);
    let m = v.0.hypot(v.1);
    if m <= dz {
        return (0.0, 0.0);
    }
    let k = ((m - dz) / (RIM - dz)).min(1.0) / m;
    (v.0 * k, v.1 * k)
}

/// The stick's circle mapped onto the KEYS' SQUARE (player design
/// 2026-12-01). Keys (and the mouse's ±127 virtual stick) drive the
/// two axes independently, so a diagonal is full on BOTH — the √2
/// diagonal the game's speed laws were tuned around (a vulture's chase,
/// a kraken's pull against full back throttle). A round stick gives
/// only cos/sin of each. So each axis scales by √2 and clamps: a pure
/// push is full from 1/√2 of travel, the exact 45° diagonal is full on
/// both axes, and everything between is a smooth gradient. Applied
/// after the radial deadzone (whose output is 0..1 by magnitude).
pub fn square(v: (f32, f32)) -> (f32, f32) {
    // Full is EXACTLY full (1/√2·√2 rounds to 0.99999994 in f32, and
    // full throttle must match the key's to the bit).
    let axis = |a: f32| {
        let v = (a * std::f32::consts::SQRT_2).clamp(-1.0, 1.0);
        if v.abs() > 0.9999 { v.signum() } else { v }
    };
    (axis(v.0), axis(v.1))
}

/// The aim response curve, PER AXIS (x·|x|): fine aim near the
/// centre, full rate at the edge — and a hard sideways push keeps its
/// full turn rate however much pitch rides along.
pub fn aim_curve(v: (f32, f32)) -> (f32, f32) {
    (v.0 * v.0.abs(), v.1 * v.1.abs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_deadzone_rescales_without_a_jump() {
        assert_eq!(deadzone((0.1, 0.0), 0.15), (0.0, 0.0));
        let (x, _) = deadzone((0.16, 0.0), 0.15);
        assert!(x > 0.0 && x < 0.02, "starts near zero: {x}");
        let (x, y) = deadzone((0.0, -1.0), 0.15);
        assert!(
            x == 0.0 && (y + 1.0).abs() < 1e-6,
            "full deflection stays full"
        );
        // A stick that tops out short of 1.0 still reaches full.
        let (_, y) = deadzone((0.0, -0.92), 0.15);
        assert!((y + 1.0).abs() < 1e-6, "0.92 at the rim is full: {y}");
        // The square: a pure push is full from 1/√2; the exact
        // diagonal is full on both axes (the keys' √2 diagonal).
        let d = std::f32::consts::FRAC_1_SQRT_2;
        assert_eq!(square((0.0, -d)), (0.0, -1.0));
        let (x, y) = square((d, d));
        assert!((x - 1.0).abs() < 1e-5 && (y - 1.0).abs() < 1e-5);
        let (x, y) = square((0.3, -0.954));
        assert!(y == -1.0 && x > 0.4 && x < 0.45, "a gradient off-axis: {x}");
        // A diagonal past the rim (square gates) clamps to the circle.
        let (x, y) = deadzone((1.0, 1.0), 0.15);
        assert!((x.hypot(y) - 1.0).abs() < 1e-5);
    }
}
