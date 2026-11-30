//! KEY MAPPING (player design 2026-11-29): every in-level keyboard and
//! mouse action the game reads, one table, remappable from the options
//! menu's key section (CONTROLS tab) — which doubles as the reference for which key does
//! what.
//!
//! Each [`Action`] carries up to [`SLOTS`] bindings (most use one; the
//! flight keys default to both WASD and the arrows). A [`Binding`] is
//! a key or a mouse button plus a Shift/Ctrl/Alt set. The defaults are
//! the bindings the game hard-wired before the table existed, with the
//! old `bindings` profile (classic arrows vs WASD) folded in: both
//! sets fly.
//!
//! MODIFIERS (preserving the old dispatch): a press resolves to the
//! action whose binding matches EXACTLY (key and modifier set) first —
//! Shift+K is suicide, Shift+L demolish. Failing that, an action of a
//! [`Mods::Tolerant`] kind answers its bare key under any modifiers:
//! you keep flying with Shift held, and Ctrl+digit stays the right
//! hand's quick equip. Toggles and chords are [`Mods::Exact`], so a
//! bare-letter toggle can never shadow a Shift chord (the 2026-09-17
//! shift-gate, now a property of the table).
//!
//! NOT in the table — fixed, by design: Esc (menus, release, abandon),
//! Alt+Enter (fullscreen), text fields, dialogs, the launcher, and the
//! UI's own mouse clicks (menus, the selector pane, the hotbar).

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;
use winit::event::MouseButton;
use winit::keyboard::KeyCode;

/// Bindings per action.
pub const SLOTS: usize = 2;

/// A key or a mouse button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Input {
    Key(KeyCode),
    Mouse(Mouse),
}

/// The mouse buttons a binding can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mouse {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

impl Mouse {
    pub fn of(b: MouseButton) -> Option<Self> {
        Some(match b {
            MouseButton::Left => Mouse::Left,
            MouseButton::Right => Mouse::Right,
            MouseButton::Middle => Mouse::Middle,
            MouseButton::Back => Mouse::Back,
            MouseButton::Forward => Mouse::Forward,
            MouseButton::Other(_) => return None,
        })
    }

    const ALL: [(Mouse, &'static str, &'static str); 5] = [
        (Mouse::Left, "Left", "Mouse L"),
        (Mouse::Right, "Right", "Mouse R"),
        (Mouse::Middle, "Middle", "Mouse M"),
        (Mouse::Back, "Back", "Mouse 4"),
        (Mouse::Forward, "Forward", "Mouse 5"),
    ];
}

/// The modifier set a binding requires / a press carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

impl Mods {
    pub const NONE: Mods = Mods {
        shift: false,
        ctrl: false,
        alt: false,
    };
    pub const SHIFT: Mods = Mods {
        shift: true,
        ctrl: false,
        alt: false,
    };

    /// A modifier key's OWN press carries its modifier; a binding to
    /// the bare modifier (Ctrl for the selector) must not need it.
    fn without(self, input: Input) -> Mods {
        let mut m = self;
        match input {
            Input::Key(KeyCode::ShiftLeft | KeyCode::ShiftRight) => m.shift = false,
            Input::Key(KeyCode::ControlLeft | KeyCode::ControlRight) => m.ctrl = false,
            Input::Key(KeyCode::AltLeft | KeyCode::AltRight) => m.alt = false,
            _ => {}
        }
        m
    }
}

/// One binding: an input and the modifiers it requires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Binding {
    pub input: Input,
    pub mods: Mods,
}

impl Binding {
    pub const fn key(k: KeyCode) -> Self {
        Binding {
            input: Input::Key(k),
            mods: Mods::NONE,
        }
    }
    pub const fn shift(k: KeyCode) -> Self {
        Binding {
            input: Input::Key(k),
            mods: Mods::SHIFT,
        }
    }
    pub const fn mouse(m: Mouse) -> Self {
        Binding {
            input: Input::Mouse(m),
            mods: Mods::NONE,
        }
    }

    /// The config spelling: `[Shift+][Ctrl+][Alt+]<KeyCode name>` or
    /// `…Mouse:<Left|Right|Middle|Back|Forward>` — winit's own key
    /// names (`KeyK`, `ArrowUp`, `Digit1`).
    pub fn to_config(self) -> String {
        let mut s = String::new();
        if self.mods.shift {
            s.push_str("Shift+");
        }
        if self.mods.ctrl {
            s.push_str("Ctrl+");
        }
        if self.mods.alt {
            s.push_str("Alt+");
        }
        match self.input {
            Input::Key(k) => s.push_str(key_name(k).unwrap_or("?")),
            Input::Mouse(m) => {
                s.push_str("Mouse:");
                s.push_str(Mouse::ALL.iter().find(|e| e.0 == m).map_or("?", |e| e.1));
            }
        }
        s
    }

    pub fn from_config(text: &str) -> Option<Self> {
        let mut mods = Mods::NONE;
        let mut rest = text.trim();
        loop {
            if let Some(r) = rest.strip_prefix("Shift+") {
                mods.shift = true;
                rest = r;
            } else if let Some(r) = rest.strip_prefix("Ctrl+") {
                mods.ctrl = true;
                rest = r;
            } else if let Some(r) = rest.strip_prefix("Alt+") {
                mods.alt = true;
                rest = r;
            } else {
                break;
            }
        }
        let input = if let Some(m) = rest.strip_prefix("Mouse:") {
            Input::Mouse(Mouse::ALL.iter().find(|e| e.1 == m)?.0)
        } else {
            Input::Key(key_from_name(rest)?)
        };
        Some(Binding { input, mods })
    }

    /// The label the key section shows (`Shift+K`, `Up`, `Mouse L`).
    pub fn label(&self) -> String {
        let mut s = String::new();
        if self.mods.shift {
            s.push_str("Shift+");
        }
        if self.mods.ctrl {
            s.push_str("Ctrl+");
        }
        if self.mods.alt {
            s.push_str("Alt+");
        }
        match self.input {
            Input::Key(k) => s.push_str(key_label(k)),
            Input::Mouse(m) => {
                s.push_str(Mouse::ALL.iter().find(|e| e.0 == m).map_or("?", |e| e.2))
            }
        }
        s
    }
}

/// How an action meets modifiers it was not bound with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModRule {
    /// Its bare binding answers under ANY modifiers (holds, casts,
    /// quick slots, respawn…).
    Tolerant,
    /// Only the exact modifier set (toggles, chords).
    Exact,
}

/// How an action is driven.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Live while any bound input is held.
    Hold,
    /// Fires once per press.
    Press,
}

macro_rules! actions {
    ($( $v:ident = $id:literal, $label:literal, $group:literal, $kind:ident, $rule:ident, [$($b:expr),*], $help:literal; )*) => {
        /// Every remappable action, in key-section order.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum Action { $($v),* }

        /// The table's rows, in key-section order.
        pub const ACTIONS: &[Action] = &[$(Action::$v),*];

        impl Action {
            /// The config key (`controls.keymap.<id>`).
            pub fn id(self) -> &'static str {
                match self { $(Action::$v => $id),* }
            }
            pub fn label(self) -> &'static str {
                match self { $(Action::$v => $label),* }
            }
            /// The key section's group heading the row sits under.
            pub fn group(self) -> &'static str {
                match self { $(Action::$v => $group),* }
            }
            pub fn kind(self) -> Kind {
                match self { $(Action::$v => Kind::$kind),* }
            }
            pub fn rule(self) -> ModRule {
                match self { $(Action::$v => ModRule::$rule),* }
            }
            /// What the action does — the key section's hover text.
            pub fn help(self) -> &'static str {
                match self { $(Action::$v => $help),* }
            }
            /// The bindings the game shipped with.
            pub fn defaults(self) -> [Option<Binding>; SLOTS] {
                match self {
                    $(Action::$v => {
                        let v: &[Binding] = &[$($b),*];
                        [v.first().copied(), v.get(1).copied()]
                    }),*
                }
            }
            pub fn from_id(id: &str) -> Option<Action> {
                ACTIONS.iter().copied().find(|a| a.id() == id)
            }
        }
    };
}

use KeyCode as K;

actions! {
    // --- Flight -------------------------------------------------------
    ThrottleForward = "throttle_forward", "Accelerate", "Flight", Hold, Tolerant,
        [Binding::key(K::KeyW), Binding::key(K::ArrowUp)],
        "Fly forward. With the classic controls each press steps the speed up and it holds; with the enhanced controls the carpet flies while you hold it.";
    ThrottleBack = "throttle_back", "Decelerate", "Flight", Hold, Tolerant,
        [Binding::key(K::KeyS), Binding::key(K::ArrowDown)],
        "Slow down and fly backward. It also cancels a forward Accelerate spell.";
    StrafeLeft = "strafe_left", "Strafe left", "Flight", Hold, Tolerant,
        [Binding::key(K::KeyA), Binding::key(K::ArrowLeft)],
        "Slide to the left without turning. In Magic Carpet 2, pressing both strafe keys together does a barrel roll.";
    StrafeRight = "strafe_right", "Strafe right", "Flight", Hold, Tolerant,
        [Binding::key(K::KeyD), Binding::key(K::ArrowRight)],
        "Slide to the right without turning. In Magic Carpet 2, pressing both strafe keys together does a barrel roll.";
    AltitudeUp = "altitude_up", "Rise", "Flight", Hold, Tolerant,
        [Binding::key(K::KeyE)],
        "Raise the altitude the carpet floats at (enhanced altitude control only).";
    AltitudeDown = "altitude_down", "Sink", "Flight", Hold, Tolerant,
        [Binding::key(K::KeyQ)],
        "Lower the altitude the carpet floats at (enhanced altitude control only).";
    TurnLeft = "turn_left", "Turn left", "Flight", Hold, Tolerant, [],
        "Turn the view left from the keyboard, alongside the mouse. Unbound by default.";
    TurnRight = "turn_right", "Turn right", "Flight", Hold, Tolerant, [],
        "Turn the view right from the keyboard, alongside the mouse. Unbound by default.";
    PitchUp = "pitch_up", "Look up", "Flight", Hold, Tolerant, [],
        "Pitch the view up from the keyboard, alongside the mouse. Unbound by default.";
    PitchDown = "pitch_down", "Look down", "Flight", Hold, Tolerant, [],
        "Pitch the view down from the keyboard, alongside the mouse. Unbound by default.";
    FullStop = "full_stop", "Full stop", "Flight", Press, Tolerant,
        [Binding::key(K::Backspace)],
        "Stop the carpet dead and recenter the steering. In Magic Carpet 2 it also ends a Speed spell.";
    Respawn = "respawn", "Respawn / continue", "Flight", Press, Tolerant,
        [Binding::key(K::Space)],
        "After dying, rise again at your castle. At the end of a Magic Carpet 1 level, it leaves for the next one.";
    // --- Spells --------------------------------------------------------
    CastLeft = "cast_left", "Cast left hand", "Spells", Hold, Tolerant,
        [Binding::mouse(Mouse::Left)],
        "Cast the left hand's spell; hold to keep casting. With Shift held it steps the left hand to the next spell on its ring, with Alt to the previous one.";
    CastRight = "cast_right", "Cast right hand", "Spells", Hold, Tolerant,
        [Binding::mouse(Mouse::Right)],
        "Cast the right hand's spell; hold to keep casting. With Shift held it steps the right hand to the next spell on its ring, with Alt to the previous one.";
    SpellSelector = "spell_selector", "Spell selector", "Spells", Hold, Tolerant,
        [Binding::key(K::ControlLeft), Binding::key(K::ControlRight)],
        "Hold to open the spell selector; click a spell with a mouse button to put it in that hand.";
    Quick1 = "quick_1", "Quick key 1", "Spells", Press, Tolerant, [Binding::key(K::Digit1)],
        "Equip the spell on quick key 1 (Ctrl held: the right hand). With the spellbook open, it assigns the spell under the pointer to this key.";
    Quick2 = "quick_2", "Quick key 2", "Spells", Press, Tolerant, [Binding::key(K::Digit2)],
        "Equip the spell on quick key 2 (Ctrl held: the right hand). With the spellbook open, it assigns the spell under the pointer to this key.";
    Quick3 = "quick_3", "Quick key 3", "Spells", Press, Tolerant, [Binding::key(K::Digit3)],
        "Equip the spell on quick key 3 (Ctrl held: the right hand). With the spellbook open, it assigns the spell under the pointer to this key.";
    Quick4 = "quick_4", "Quick key 4", "Spells", Press, Tolerant, [Binding::key(K::Digit4)],
        "Equip the spell on quick key 4 (Ctrl held: the right hand). With the spellbook open, it assigns the spell under the pointer to this key.";
    Quick5 = "quick_5", "Quick key 5", "Spells", Press, Tolerant, [Binding::key(K::Digit5)],
        "Equip the spell on quick key 5 (Ctrl held: the right hand). With the spellbook open, it assigns the spell under the pointer to this key.";
    Quick6 = "quick_6", "Quick key 6", "Spells", Press, Tolerant, [Binding::key(K::Digit6)],
        "Equip the spell on quick key 6 (Ctrl held: the right hand). With the spellbook open, it assigns the spell under the pointer to this key.";
    Quick7 = "quick_7", "Quick key 7", "Spells", Press, Tolerant, [Binding::key(K::Digit7)],
        "Equip the spell on quick key 7 (Ctrl held: the right hand). With the spellbook open, it assigns the spell under the pointer to this key.";
    Quick8 = "quick_8", "Quick key 8", "Spells", Press, Tolerant, [Binding::key(K::Digit8)],
        "Equip the spell on quick key 8 (Ctrl held: the right hand). With the spellbook open, it assigns the spell under the pointer to this key.";
    Quick9 = "quick_9", "Quick key 9", "Spells", Press, Tolerant, [Binding::key(K::Digit9)],
        "Equip the spell on quick key 9 (Ctrl held: the right hand). With the spellbook open, it assigns the spell under the pointer to this key.";
    Quick10 = "quick_10", "Quick key 10", "Spells", Press, Tolerant, [Binding::key(K::Digit0)],
        "Equip the spell on quick key 10 (Ctrl held: the right hand). With the spellbook open, it assigns the spell under the pointer to this key.";
    // --- View ----------------------------------------------------------
    Map = "map", "Map", "View", Press, Tolerant,
        [Binding::key(K::Enter), Binding::key(K::NumpadEnter)],
        "Open or close the full-screen map (in Magic Carpet 1, the spellbook map).";
    ZoomIn = "zoom_in", "Zoom in", "View", Press, Tolerant,
        [Binding::key(K::Equal), Binding::key(K::NumpadAdd)],
        "Zoom in on whichever map is showing: the radar in flight, or the full-screen map.";
    ZoomOut = "zoom_out", "Zoom out", "View", Press, Tolerant,
        [Binding::key(K::Minus), Binding::key(K::NumpadSubtract)],
        "Zoom out on whichever map is showing: the radar in flight, or the full-screen map.";
    Objective = "objective", "Show objective", "View", Hold, Tolerant, [Binding::key(K::KeyO)],
        "Hold to show the level's objective (Magic Carpet 2).";
    Roster = "roster", "Show wizards", "View", Hold, Tolerant,
        [Binding::key(K::AltLeft), Binding::key(K::AltRight)],
        "Hold on the full-screen map to show the wizards' roster (Magic Carpet 2).";
    Pause = "pause", "Pause / menu", "View", Press, Tolerant, [Binding::key(K::KeyP)],
        "Pause the game and open the menu.";
    // --- Castle & wizard -----------------------------------------------
    Demolish = "demolish", "Demolish castle", "Castle and wizard", Press, Exact,
        [Binding::shift(K::KeyL)],
        "Tear your own castle down by one level per press — to clear the way, or to rebuild it elsewhere.";
    Suicide = "suicide", "Feign death", "Castle and wizard", Press, Exact,
        [Binding::shift(K::KeyK)],
        "Fall from your carpet on the spot — the original games' \"feign death\", meant to shake off pursuers. With a castle you rise again there. The disable_suicide_key option switches it off.";
    // --- Toggles ---------------------------------------------------------
    Sound = "sound", "Sound on/off", "Quick toggles", Press, Exact, [Binding::key(K::F1)],
        "Switch the sound effects on or off.";
    Music = "music", "Music on/off", "Quick toggles", Press, Exact, [Binding::key(K::F2)],
        "Switch the music on or off.";
    GameSpeed = "game_speed", "Game speed", "Quick toggles", Press, Exact, [Binding::key(K::F3)],
        "Step through the game speeds.";
    Reflections = "reflections", "Reflections on/off", "Quick toggles", Press, Exact,
        [Binding::key(K::F5)],
        "Switch the water reflections on or off.";
    Sky = "sky", "Sky on/off", "Quick toggles", Press, Exact, [Binding::key(K::F6)],
        "Switch the sky on or off.";
    // --- Cheats ----------------------------------------------------------
    DevSpells = "dev_spells", "All spells", "Cheats", Press, Exact, [Binding::key(K::KeyG)],
        "Cheat: every spell at every level, with no mana cost.";
    Invincible = "invincible", "Invincibility", "Cheats", Press, Exact, [Binding::key(K::KeyH)],
        "Cheat: damage is shown but never taken.";
    Ghost = "ghost", "Ghost mode", "Cheats", Press, Exact, [Binding::key(K::KeyJ)],
        "Cheat: nothing can see you, and walls are just terrain.";
    Inert = "inert", "Inert mode", "Cheats", Press, Exact, [Binding::key(K::KeyB)],
        "Cheat: no trigger fires under you.";
    Weightless = "weightless", "Weightless mode", "Cheats", Press, Exact, [Binding::key(K::KeyN)],
        "Cheat: climb freely up to the global altitude ceiling.";
    WinLevel = "win_level", "Win level", "Cheats", Press, Exact, [Binding::shift(K::KeyC)],
        "Cheat: complete the level at once (the original games' tester key).";
}

impl Action {
    /// A FIXED action keeps its shipped key: not listed on the KEYS
    /// page, never saved, and its key cannot be given to another
    /// action (player ruling 2026-11-30). The runtime toggles mirror
    /// options that already show their key, and the cheats will sit
    /// behind an "advanced" switch — neither needs remapping.
    pub fn fixed(self) -> bool {
        matches!(
            self,
            Action::Sound
                | Action::Music
                | Action::GameSpeed
                | Action::Reflections
                | Action::Sky
                | Action::DevSpells
                | Action::Invincible
                | Action::Ghost
                | Action::Inert
                | Action::Weightless
                | Action::WinLevel
        )
    }

    /// The action whose key the options menu shows beside an option's
    /// row (the runtime toggles).
    pub fn for_option(cfg_path: &str) -> Option<Action> {
        Some(match cfg_path {
            "audio.sound" => Action::Sound,
            "audio.music" => Action::Music,
            "gameplay.options.game_speed" => Action::GameSpeed,
            "render.preference.reflections" => Action::Reflections,
            "render.preference.sky" => Action::Sky,
            "gameplay.cheat.dev_spells" => Action::DevSpells,
            "gameplay.cheat.invincible" => Action::Invincible,
            "gameplay.cheat.ghost" => Action::Ghost,
            "gameplay.cheat.inert" => Action::Inert,
            "gameplay.cheat.weightless" => Action::Weightless,
            _ => return None,
        })
    }

    /// The quick-key slot (0..=9) a quick action names.
    pub fn quick_slot(self) -> Option<usize> {
        Some(match self {
            Action::Quick1 => 0,
            Action::Quick2 => 1,
            Action::Quick3 => 2,
            Action::Quick4 => 3,
            Action::Quick5 => 4,
            Action::Quick6 => 5,
            Action::Quick7 => 6,
            Action::Quick8 => 7,
            Action::Quick9 => 8,
            Action::Quick10 => 9,
            _ => return None,
        })
    }
}

/// The whole table: each action's bindings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    binds: BTreeMap<Action, [Option<Binding>; SLOTS]>,
}

impl Default for Keymap {
    fn default() -> Self {
        Keymap {
            binds: ACTIONS.iter().map(|&a| (a, a.defaults())).collect(),
        }
    }
}

impl Keymap {
    pub fn get(&self, a: Action) -> [Option<Binding>; SLOTS] {
        if a.fixed() {
            return a.defaults();
        }
        self.binds.get(&a).copied().unwrap_or([None; SLOTS])
    }

    /// The FIXED action that owns `b`, if any — such a key cannot be
    /// rebound.
    pub fn fixed_owner(b: Binding) -> Option<Action> {
        ACTIONS
            .iter()
            .copied()
            .find(|a| a.fixed() && a.defaults().contains(&Some(b)))
    }

    /// The action a press of `input` under `mods` triggers: an EXACT
    /// binding first, else a tolerant action's bare binding.
    pub fn resolve(&self, input: Input, mods: Mods) -> Option<Action> {
        let mods = mods.without(input);
        let mut tolerant = None;
        for (&a, slots) in &self.binds {
            for b in slots.iter().flatten() {
                if b.input != input {
                    continue;
                }
                if b.mods == mods {
                    return Some(a);
                }
                if tolerant.is_none() && b.mods == Mods::NONE && a.rule() == ModRule::Tolerant {
                    tolerant = Some(a);
                }
            }
        }
        tolerant
    }

    /// Is a HOLD action live, given every input currently held? A hold
    /// answers its inputs whatever the modifiers (they are all tolerant).
    pub fn held(&self, a: Action, pressed: &std::collections::HashSet<Input>) -> bool {
        self.get(a)
            .iter()
            .flatten()
            .any(|b| pressed.contains(&b.input))
    }

    /// The ten quick keys' labels (their first binding each; `None` =
    /// unbound) — what the hotbar and the book badges show in place of
    /// a hard-wired digit.
    pub fn quick_labels(&self) -> [Option<String>; 10] {
        const QUICK: [Action; 10] = [
            Action::Quick1,
            Action::Quick2,
            Action::Quick3,
            Action::Quick4,
            Action::Quick5,
            Action::Quick6,
            Action::Quick7,
            Action::Quick8,
            Action::Quick9,
            Action::Quick10,
        ];
        QUICK.map(|a| self.get(a).iter().flatten().next().map(Binding::label))
    }

    /// Is `input` one of `a`'s bindings (any modifiers)? The release
    /// side of a hold, and the bare-modifier latches.
    pub fn binds(&self, a: Action, input: Input) -> bool {
        self.get(a).iter().flatten().any(|b| b.input == input)
    }

    /// Put `b` in `a`'s slot `slot`. A binding is unique across the
    /// table, so wherever else it sat is cleared; returns that action.
    pub fn assign(&mut self, a: Action, slot: usize, b: Binding) -> Option<Action> {
        if a.fixed() || Self::fixed_owner(b).is_some() {
            return None;
        }
        let mut moved = None;
        for (&other, slots) in self.binds.iter_mut() {
            for s in slots.iter_mut() {
                if *s == Some(b) && !(other == a) {
                    *s = None;
                    moved = Some(other);
                }
            }
        }
        let slots = self.binds.entry(a).or_insert([None; SLOTS]);
        // The same binding already in the action's other slot moves.
        for s in slots.iter_mut() {
            if *s == Some(b) {
                *s = None;
            }
        }
        slots[slot.min(SLOTS - 1)] = Some(b);
        self.pack();
        moved
    }

    pub fn clear(&mut self, a: Action, slot: usize) {
        if let Some(slots) = self.binds.get_mut(&a) {
            slots[slot.min(SLOTS - 1)] = None;
        }
        self.pack();
    }

    /// Keep every action's bindings packed to the front: the config
    /// spells them as a list, so a lone second binding would come back
    /// in the first slot anyway — the table never holds a gap.
    fn pack(&mut self) {
        for slots in self.binds.values_mut() {
            let mut packed = [None; SLOTS];
            for (i, b) in slots.iter().flatten().enumerate() {
                packed[i] = Some(*b);
            }
            *slots = packed;
        }
    }
}

/// Serialized as `{ "<action id>": ["<binding>", …], … }`. Unknown
/// actions and unreadable bindings are skipped with a note; actions the
/// file does not name keep their defaults.
impl Serialize for Keymap {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let m: BTreeMap<&str, Vec<String>> = ACTIONS
            .iter()
            .filter(|a| !a.fixed())
            .map(|&a| {
                (
                    a.id(),
                    self.get(a)
                        .iter()
                        .flatten()
                        .map(|b| b.to_config())
                        .collect(),
                )
            })
            .collect();
        m.serialize(s)
    }
}

impl<'de> Deserialize<'de> for Keymap {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let m: BTreeMap<String, Vec<String>> = BTreeMap::deserialize(d)?;
        let mut km = Keymap::default();
        for (id, texts) in m {
            let Some(a) = Action::from_id(&id) else {
                eprintln!("note: config: controls.keymap: unknown action {id:?} ignored");
                continue;
            };
            if a.fixed() {
                // A fixed key is not the config's to set.
                continue;
            }
            let mut slots = [None; SLOTS];
            for (i, t) in texts.iter().take(SLOTS).enumerate() {
                match Binding::from_config(t) {
                    Some(b) if Keymap::fixed_owner(b).is_some() => {
                        eprintln!("note: config: controls.keymap.{id}: {t:?} is a fixed key")
                    }
                    Some(b) => slots[i] = Some(b),
                    None => eprintln!("note: config: controls.keymap.{id}: unreadable key {t:?}"),
                }
            }
            km.binds.insert(a, slots);
        }
        km.pack();
        Ok(km)
    }
}

/// The keys a binding can name: (code, config name, label).
macro_rules! keys {
    ($( $k:ident $label:literal ),* $(,)?) => {
        const KEYS: &[(KeyCode, &str, &str)] = &[$((KeyCode::$k, stringify!($k), $label)),*];
    };
}

keys! {
    KeyA "A", KeyB "B", KeyC "C", KeyD "D", KeyE "E", KeyF "F", KeyG "G", KeyH "H",
    KeyI "I", KeyJ "J", KeyK "K", KeyL "L", KeyM "M", KeyN "N", KeyO "O", KeyP "P",
    KeyQ "Q", KeyR "R", KeyS "S", KeyT "T", KeyU "U", KeyV "V", KeyW "W", KeyX "X",
    KeyY "Y", KeyZ "Z",
    Digit0 "0", Digit1 "1", Digit2 "2", Digit3 "3", Digit4 "4", Digit5 "5", Digit6 "6",
    Digit7 "7", Digit8 "8", Digit9 "9",
    F1 "F1", F2 "F2", F3 "F3", F4 "F4", F5 "F5", F6 "F6", F7 "F7", F8 "F8", F9 "F9",
    F10 "F10", F11 "F11", F12 "F12",
    ArrowUp "Up", ArrowDown "Down", ArrowLeft "Left", ArrowRight "Right",
    Space "Space", Enter "Enter", Backspace "Backspace", Tab "Tab",
    Insert "Insert", Delete "Delete", Home "Home", End "End", PageUp "Page Up",
    PageDown "Page Down", CapsLock "Caps Lock",
    Minus "-", Equal "=", BracketLeft "[", BracketRight "]", Backslash "\\",
    Semicolon ";", Quote "'", Comma ",", Period ".", Slash "/", Backquote "`",
    IntlBackslash "<",
    Numpad0 "Num 0", Numpad1 "Num 1", Numpad2 "Num 2", Numpad3 "Num 3", Numpad4 "Num 4",
    Numpad5 "Num 5", Numpad6 "Num 6", Numpad7 "Num 7", Numpad8 "Num 8", Numpad9 "Num 9",
    NumpadAdd "Num +", NumpadSubtract "Num -", NumpadMultiply "Num *",
    NumpadDivide "Num /", NumpadDecimal "Num .", NumpadEnter "Num Enter",
    ShiftLeft "Left Shift", ShiftRight "Right Shift", ControlLeft "Left Ctrl",
    ControlRight "Right Ctrl", AltLeft "Left Alt", AltRight "Right Alt",
}

/// Can `k` be bound at all? (Esc and the OS keys are not in the table.)
pub fn bindable(k: KeyCode) -> bool {
    KEYS.iter().any(|e| e.0 == k)
}

fn key_name(k: KeyCode) -> Option<&'static str> {
    KEYS.iter().find(|e| e.0 == k).map(|e| e.1)
}

fn key_from_name(n: &str) -> Option<KeyCode> {
    KEYS.iter().find(|e| e.1 == n).map(|e| e.0)
}

fn key_label(k: KeyCode) -> &'static str {
    KEYS.iter().find(|e| e.0 == k).map_or("?", |e| e.2)
}

/// Is `k` a modifier key (bindable alone, but also a chord part)?
pub fn is_modifier(k: KeyCode) -> bool {
    matches!(
        k,
        KeyCode::ShiftLeft
            | KeyCode::ShiftRight
            | KeyCode::ControlLeft
            | KeyCode::ControlRight
            | KeyCode::AltLeft
            | KeyCode::AltRight
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn mods(shift: bool, ctrl: bool, alt: bool) -> Mods {
        Mods { shift, ctrl, alt }
    }

    /// The defaults are the keys the game hard-wired — WASD and the
    /// arrows BOTH fly (the retired `bindings` profile folded in).
    #[test]
    fn the_defaults_are_the_shipped_keys() {
        let km = Keymap::default();
        let r = |k: KeyCode, m: Mods| km.resolve(Input::Key(k), m);
        assert_eq!(r(K::KeyW, Mods::NONE), Some(Action::ThrottleForward));
        assert_eq!(r(K::ArrowUp, Mods::NONE), Some(Action::ThrottleForward));
        assert_eq!(r(K::ArrowLeft, Mods::NONE), Some(Action::StrafeLeft));
        assert_eq!(r(K::Space, Mods::NONE), Some(Action::Respawn));
        assert_eq!(r(K::Enter, Mods::NONE), Some(Action::Map));
        assert_eq!(r(K::F3, Mods::NONE), Some(Action::GameSpeed));
        assert_eq!(r(K::Digit0, Mods::NONE), Some(Action::Quick10));
        assert_eq!(
            km.resolve(Input::Mouse(Mouse::Right), Mods::NONE),
            Some(Action::CastRight)
        );
        // Turn/pitch from the keyboard are unbound by default.
        for a in [
            Action::TurnLeft,
            Action::TurnRight,
            Action::PitchUp,
            Action::PitchDown,
        ] {
            assert_eq!(km.get(a), [None, None], "{a:?}");
        }
    }

    /// The shift-gate as a table property: Shift+K / Shift+L / Shift+C
    /// are their chords; a bare-letter toggle never answers the
    /// shifted press; tolerant actions answer through modifiers.
    #[test]
    fn exact_chords_win_and_toggles_never_shadow_them() {
        let km = Keymap::default();
        let r = |k: KeyCode, m: Mods| km.resolve(Input::Key(k), m);
        assert_eq!(r(K::KeyK, Mods::SHIFT), Some(Action::Suicide));
        assert_eq!(r(K::KeyL, Mods::SHIFT), Some(Action::Demolish));
        assert_eq!(r(K::KeyC, Mods::SHIFT), Some(Action::WinLevel));
        assert_eq!(r(K::KeyK, Mods::NONE), None, "bare K does nothing");
        assert_eq!(r(K::KeyG, Mods::NONE), Some(Action::DevSpells));
        assert_eq!(r(K::KeyG, Mods::SHIFT), None, "Shift+G is not the toggle");
        assert_eq!(
            r(K::KeyW, Mods::SHIFT),
            Some(Action::ThrottleForward),
            "fly with Shift held"
        );
        assert_eq!(
            r(K::Digit3, mods(false, true, false)),
            Some(Action::Quick3),
            "Ctrl+digit is the right hand's quick key"
        );
        // A bare modifier binding answers its own press.
        assert_eq!(
            r(K::ControlLeft, mods(false, true, false)),
            Some(Action::SpellSelector)
        );
        assert_eq!(
            r(K::AltRight, mods(false, false, true)),
            Some(Action::Roster)
        );
    }

    /// A hold is live while ANY of its inputs is down — releasing W
    /// while Up is still held keeps the carpet flying.
    #[test]
    fn a_hold_answers_either_of_its_keys() {
        let km = Keymap::default();
        let mut p = HashSet::new();
        p.insert(Input::Key(K::KeyW));
        p.insert(Input::Key(K::ArrowUp));
        assert!(km.held(Action::ThrottleForward, &p));
        p.remove(&Input::Key(K::KeyW));
        assert!(km.held(Action::ThrottleForward, &p), "Up still holds it");
        p.remove(&Input::Key(K::ArrowUp));
        assert!(!km.held(Action::ThrottleForward, &p));
    }

    /// A binding is unique: taking a key moves it off its old action.
    #[test]
    fn assigning_a_used_key_moves_it() {
        let mut km = Keymap::default();
        let moved = km.assign(Action::Map, 1, Binding::key(K::KeyW));
        assert_eq!(moved, Some(Action::ThrottleForward));
        assert_eq!(
            km.get(Action::ThrottleForward),
            [Some(Binding::key(K::ArrowUp)), None],
            "the survivor packs to the front"
        );
        assert_eq!(
            km.resolve(Input::Key(K::KeyW), Mods::NONE),
            Some(Action::Map)
        );
        // Re-assigning within the same action moves between its slots.
        km.assign(Action::Map, 0, Binding::key(K::KeyW));
        assert_eq!(km.get(Action::Map), [Some(Binding::key(K::KeyW)), None]);
        km.clear(Action::Map, 0);
        assert_eq!(km.get(Action::Map), [None, None]);
    }

    /// Round trip through the config spelling; unknown actions and bad
    /// keys are dropped; actions the file omits keep their defaults.
    #[test]
    fn the_config_spelling_round_trips() {
        for &a in ACTIONS {
            for b in a.defaults().into_iter().flatten() {
                assert_eq!(Binding::from_config(&b.to_config()), Some(b), "{a:?}");
                assert!(!b.label().contains('?'), "{a:?} label");
            }
        }
        let b = Binding {
            input: Input::Mouse(Mouse::Back),
            mods: mods(true, true, true),
        };
        assert_eq!(b.to_config(), "Shift+Ctrl+Alt+Mouse:Back");
        assert_eq!(Binding::from_config("Shift+Ctrl+Alt+Mouse:Back"), Some(b));
        let km: Keymap = serde_json::from_str(
            r#"{ "map": ["KeyM"], "no_such": ["KeyX"], "pause": ["Bogus", "KeyP"] }"#,
        )
        .unwrap();
        assert_eq!(km.get(Action::Map), [Some(Binding::key(K::KeyM)), None]);
        assert_eq!(
            km.get(Action::Pause),
            [Some(Binding::key(K::KeyP)), None],
            "packed"
        );
        assert_eq!(
            km.get(Action::Respawn),
            Action::Respawn.defaults(),
            "omitted = default"
        );
        let back: Keymap = serde_json::from_value(serde_json::to_value(&km).unwrap()).unwrap();
        assert_eq!(back, km);
    }

    /// FIXED keys (the runtime toggles and the cheats) keep their
    /// shipped binding whatever the config says, are never written,
    /// and cannot be handed to another action.
    #[test]
    fn fixed_keys_stay_fixed() {
        let km: Keymap = serde_json::from_str(
            r#"{ "dev_spells": ["KeyM"], "map": ["KeyG", "KeyM"], "sound": [] }"#,
        )
        .unwrap();
        assert_eq!(
            km.get(Action::DevSpells),
            [Some(Binding::key(K::KeyG)), None]
        );
        assert_eq!(km.get(Action::Sound), [Some(Binding::key(K::F1)), None]);
        assert_eq!(
            km.get(Action::Map),
            [Some(Binding::key(K::KeyM)), None],
            "G is a cheat's: refused"
        );
        let mut km = Keymap::default();
        assert_eq!(km.assign(Action::Map, 0, Binding::shift(K::KeyC)), None);
        assert_eq!(km.get(Action::Map), Action::Map.defaults(), "unchanged");
        assert_eq!(
            Keymap::fixed_owner(Binding::shift(K::KeyC)),
            Some(Action::WinLevel)
        );
        let v = serde_json::to_value(&km).unwrap();
        assert!(
            v.get("sound").is_none() && v.get("win_level").is_none(),
            "{v}"
        );
        assert!(v.get("map").is_some());
    }

    /// No two defaults collide (each press has one meaning) and every
    /// id is unique.
    #[test]
    fn the_defaults_are_unambiguous() {
        let mut seen = std::collections::HashMap::new();
        for &a in ACTIONS {
            for b in a.defaults().into_iter().flatten() {
                if let Some(prev) = seen.insert(b, a) {
                    panic!("{b:?} bound to both {prev:?} and {a:?}");
                }
            }
        }
        let ids: HashSet<_> = ACTIONS.iter().map(|a| a.id()).collect();
        assert_eq!(ids.len(), ACTIONS.len());
    }
}
