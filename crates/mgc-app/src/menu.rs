//! The in-game options menu, riding on pause (P): a darkened panel
//! over the live view, one tab per option domain, every registry
//! option as a row — toggles, choice cycles, sliders (0.1 steps) and
//! stop-bars, with a hover explanation box at the bottom. Entirely a
//! VIEW over the `settings::registry()` table: rows, widgets, hover
//! texts and write paths all come from the Specs; the menu adds only
//! geometry and ink.
//!
//! Ink rule: option labels are always
//! white; the default/non-default distinction lives on the WIDGET —
//! a value at its default draws quiet grey, a changed value draws
//! bright green. Group headings are dim, drop the redundant domain
//! prefix (the tab already says RENDER), and their rows indent under
//! them. Startup-mutability options are greyed darker and locked
//! (they apply at level load). The messaging FONT1 is the typeface at
//! notification size, so tall tabs scroll: mouse wheel, or click the
//! side bar.

use crate::config::Config;
use crate::keymap::{self, ACTIONS, Action, SLOTS};

/// The key section's Pad column: the slot index after the key slots
/// (a capture of `(action, PAD_SLOT)` waits for a pad button).
pub const PAD_SLOT: usize = SLOTS;
/// Key slots + the Pad column.
const COLUMNS: usize = SLOTS + 1;
use crate::settings::{self, Ctl, Domain, Mutability, Spec, Val};
use crate::ui::UiAssets;
use mgc_render::UiQuad;

/// The CONTROLS group the key-map section follows.
const KEYS_AFTER: &str = "controls · preferences";

/// Panel geometry fractions of the viewport.
const PANEL_X: f32 = 0.14;
const PANEL_Y: f32 = 0.15;
const PANEL_W: f32 = 0.72;
const PANEL_H: f32 = 0.64;

// Ink palette.
/// Option labels + the active tab: always white.
const INK_LABEL: [f32; 4] = [0.95, 0.95, 0.95, 1.0];
const INK_WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
/// Inactive tabs.
const INK_TAB_IDLE: [f32; 4] = [0.55, 0.55, 0.55, 1.0];
/// Widget/value at its default: quiet grey.
const INK_VAL_DEFAULT: [f32; 4] = [0.55, 0.55, 0.55, 1.0];
/// Widget/value moved off its default: bright green.
const INK_VAL_CHANGED: [f32; 4] = [0.30, 1.0, 0.45, 1.0];
const INK_LOCKED: [f32; 4] = [0.38, 0.38, 0.40, 1.0];
/// Group headings: dimmer than everything interactive.
const INK_HEADING: [f32; 4] = [0.38, 0.40, 0.44, 1.0];
/// An ADVANCED group's heading: the same dim grey with a red hue.
const INK_HEADING_ADVANCED: [f32; 4] = [0.62, 0.36, 0.36, 1.0];
const INK_DESC: [f32; 4] = [0.82, 0.82, 0.78, 1.0];
const INK_DESC_SEL: [f32; 4] = [0.62, 0.66, 0.72, 1.0];
const PANEL_BG: [f32; 4] = [0.02, 0.02, 0.04, 0.82];
const PANEL_EDGE: [f32; 4] = [0.75, 0.75, 0.75, 0.35];
const ROW_HOVER_BG: [f32; 4] = [1.0, 1.0, 1.0, 0.06];
const TAB_ACTIVE_BG: [f32; 4] = [1.0, 1.0, 1.0, 0.10];
const SCROLL_TRACK: [f32; 4] = [0.5, 0.5, 0.5, 0.25];
const SCROLL_THUMB: [f32; 4] = [0.75, 0.75, 0.75, 0.6];

/// Where the gamepad's focus sits (player design 2026-12-01): the tab
/// bar, one of the active tab's LOGICAL rows (an index into its full
/// row list, headings included — headings are never focused), or the
/// advanced switch. `None` = pointer mode, nothing focused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Tabs,
    Row(usize),
    Advanced,
}

/// One gamepad navigation step (`App::pad_menu_nav`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
    Up,
    Down,
    Left,
    Right,
    Press,
    Back,
}

/// What a navigation step asks the app to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavOut {
    None,
    /// Option `i` changed: apply and persist it.
    Changed(usize),
    /// Start a Pad-column capture for this action.
    Capture(Action),
    /// The reset-keys row was pressed.
    Reset,
    /// The advanced switch was pressed.
    Advanced,
    /// Back out of the tab bar: close this layer.
    Close,
}

pub struct MenuState {
    /// Active domain tab (index into [`settings::DOMAINS`]).
    pub tab: usize,
    /// The gamepad focus ([`Focus`]); `None` in pointer mode.
    pub focus: Option<Focus>,
    /// Registry index of the slider/stop-bar being dragged.
    pub drag: Option<usize>,
    /// Scroll offset of the active tab, in whole rows (clamped by the
    /// layout pass).
    scroll: usize,
    /// Fractional wheel accumulator (trackpads send sub-row deltas).
    scroll_acc: f32,
    /// Each option's value text at `Config::default()` — the
    /// "is this at its default" baseline for the grey/green widget ink.
    default_texts: Vec<String>,
    /// Rows a netplay session holds fixed (the host's rules): drawn
    /// locked, never applied.
    pinned: Vec<bool>,
    /// Key section: the slot waiting for a key (`action`, slot index).
    pub capture: Option<(Action, usize)>,
    /// Key section: a modifier key pressed during a capture, bound alone
    /// if it is released before any other key (Ctrl for the selector)
    /// — pressed with another key it is that binding's modifier.
    pub capture_mod: Option<winit::keyboard::KeyCode>,
    /// The advanced switch's state (`menu.advanced`), mirrored from
    /// the config when the menu opens and on every flip: off hides the
    /// advanced groups ([`settings::advanced_group`]).
    pub advanced: bool,
    /// Key section: the last rebind's note ("W was Accelerate"), shown in
    /// the help box until the next capture.
    pub notice: Option<String>,
}

impl MenuState {
    pub fn new(specs: &[Spec]) -> Self {
        let d = Config::default();
        MenuState {
            tab: 0,
            focus: None,
            drag: None,
            scroll: 0,
            scroll_acc: 0.0,
            default_texts: specs.iter().map(|s| (s.read)(&d).current_text()).collect(),
            pinned: vec![false; specs.len()],
            capture: None,
            capture_mod: None,
            notice: None,
            advanced: false,
        }
    }

    /// Lock the rows the netplay session pins ([`crate::rules`]); a
    /// preset row locks when any member it would set is pinned.
    pub fn pin_session_rules(&mut self, specs: &[Spec]) {
        self.pinned = specs
            .iter()
            .map(|s| match settings::preset_group(s.cfg_path) {
                Some(g) => g.members.iter().any(|m| crate::rules::locked_in_game(m)),
                None => crate::rules::locked_in_game(s.cfg_path),
            })
            .collect();
    }

    /// Switch tabs (resets the scroll).
    pub fn set_tab(&mut self, tab: usize) {
        self.tab = tab;
        self.scroll = 0;
        self.scroll_acc = 0.0;
        self.capture = None;
        self.capture_mod = None;
        self.notice = None;
    }

    #[cfg(test)]
    fn clone_for_test(&self) -> MenuState {
        MenuState {
            tab: self.tab,
            focus: self.focus,
            drag: None,
            scroll: self.scroll,
            scroll_acc: 0.0,
            default_texts: self.default_texts.clone(),
            pinned: self.pinned.clone(),
            capture: None,
            capture_mod: None,
            notice: None,
            advanced: self.advanced,
        }
    }

    /// Is the key section waiting for a key?
    pub fn capturing(&self) -> bool {
        self.capture.is_some()
    }

    /// Jump the scroll to a row offset (a scroll-track click; the
    /// layout pass clamps).
    pub fn scroll_to(&mut self, row: usize) {
        self.scroll = row;
        self.scroll_acc = 0.0;
    }
}

/// What a click landed on.
pub enum Hit {
    None,
    Tab(usize),
    /// Registry index of the row whose widget was clicked.
    Widget(usize),
    /// A click on the scroll track: jump to this row offset.
    ScrollTo(usize),
    /// Key section: one of an action's binding slots.
    KeySlot(Action, usize),
    /// Key section: the reset-to-defaults row.
    KeyReset,
    /// The advanced switch under the panel's bottom-right corner.
    Advanced,
}

/// One VISIBLE laid-out row on the active tab.
struct Row {
    /// Index into the tab's logical row list ([`Focus::Row`]).
    li: usize,
    /// Registry index; None = a group heading.
    spec: Option<usize>,
    y: f32,
    /// Heading text (group rows only).
    heading: Option<String>,
    /// The heading is an ADVANCED group's (red-hued ink).
    advanced: bool,
    /// Key section: the action this row binds.
    action: Option<Action>,
    /// Key section: the reset-to-defaults row.
    reset: bool,
}

/// One logical row before scrolling.
#[derive(Clone)]
enum Logical {
    /// Heading text, and whether it is an advanced group's.
    Heading(String, bool),
    Spec(usize),
    Action(Action),
    Reset,
}

struct Layout {
    s: f32,
    /// FONT1 scale — notification size (w/320), the nostalgia face.
    fs: f32,
    lh: f32,
    row_h: f32,
    panel: [f32; 4],
    tab_h: f32,
    /// Each tab's rect: its title's width plus an equal share of the
    /// bar's spare width (titles of uneven length share it fairly).
    tabs: Vec<[f32; 4]>,
    /// The visible slice of this tab's rows, y assigned.
    rows: Vec<Row>,
    /// Widget column: x, width (the interactive strip of a row).
    widget_x: f32,
    widget_w: f32,
    /// Hover-explanation box top edge (it runs to the panel bottom).
    desc_y: f32,
    /// Scrolling: clamped offset, total rows, visible capacity.
    scroll: usize,
    total: usize,
    capacity: usize,
    /// The scroll track rect, when the tab overflows.
    scrollbar: Option<[f32; 4]>,
}

impl Layout {
    fn max_scroll(&self) -> usize {
        self.total.saturating_sub(self.capacity)
    }
}

/// The active tab's full logical row list (headings + options + the
/// key section), before scrolling.
fn logical_rows(specs: &[Spec], st: &MenuState) -> Vec<Logical> {
    let domain = settings::DOMAINS[st.tab];
    // Group heading text: the tab already names the domain, so strip
    // it ("render · preference" → "PREFERENCE"); a group that IS just
    // the domain (audio, dev) gets no heading at all.
    let heading_text = |group: &str| -> Option<String> {
        let tail = group.split('·').next_back().unwrap_or(group).trim();
        let head = tail.to_uppercase();
        (head != domain.title()).then_some(head)
    };

    // This tab's full logical row list (headings + options). The
    // CONTROLS tab carries the key map as its own section, right below
    // the preferences (player ruling 2026-11-30 — no extra top-level
    // tab): the action table's rows, grouped, and a reset row.
    let mut logical: Vec<Logical> = Vec::new();
    let keys_block = |logical: &mut Vec<Logical>| {
        let mut group = "";
        for &a in ACTIONS.iter().filter(|a| !a.fixed()) {
            if a.group() != group {
                logical.push(Logical::Heading(
                    format!("KEYS: {}", a.group().to_uppercase()),
                    false,
                ));
                group = a.group();
            }
            logical.push(Logical::Action(a));
        }
        logical.push(Logical::Reset);
    };
    let mut last_group = "";
    let mut keys_done = domain != Domain::Controls;
    for (i, spec) in specs.iter().enumerate() {
        if spec.domain != domain {
            continue;
        }
        // Advanced groups are not listed at all with the switch off.
        if !st.advanced && settings::advanced_group(spec.group) {
            continue;
        }
        if !keys_done && last_group == KEYS_AFTER && spec.group != KEYS_AFTER {
            keys_block(&mut logical);
            keys_done = true;
        }
        if spec.group != last_group {
            if let Some(head) = heading_text(spec.group) {
                logical.push(Logical::Heading(head, settings::advanced_group(spec.group)));
            }
            last_group = spec.group;
        }
        logical.push(Logical::Spec(i));
    }
    if !keys_done {
        keys_block(&mut logical);
    }

    logical
}

fn layout(assets: &UiAssets, specs: &[Spec], st: &MenuState, w: f32, h: f32) -> Layout {
    let s = crate::ui::HudFrame::new(w, h).s.max(1.0);
    // Notification-size FONT1 (glyphs are 320-native).
    let fs = 2.0 * s;
    let lh = assets.font_line_height().max(8.0) * fs;
    let row_h = lh * 1.25;
    let panel = [PANEL_X * w, PANEL_Y * h, PANEL_W * w, PANEL_H * h];
    let tab_h = lh * 1.4;
    // Five lines of help: the description (up to ~3) and the current
    // choice's line (player ruling 2026-11-22 — three lines left room
    // for one short sentence, so the texts overflowed).
    let desc_h = lh * 5.4;
    let desc_y = panel[1] + panel[3] - desc_h;
    let pad = 8.0 * s;

    let logical = logical_rows(specs, st);

    let top = panel[1] + tab_h + pad;
    let avail = (desc_y - pad - top).max(row_h);
    let capacity = ((avail / row_h) as usize).max(1);
    let total = logical.len();
    let scroll = st.scroll.min(total.saturating_sub(capacity));

    let mut rows = Vec::new();
    let mut y = top;
    for (li, row) in logical.into_iter().enumerate().skip(scroll).take(capacity) {
        let mut advanced = false;
        let (spec, heading, action, reset) = match row {
            Logical::Heading(h, adv) => {
                advanced = adv;
                (None, Some(h), None, false)
            }
            Logical::Spec(i) => (Some(i), None, None, false),
            Logical::Action(a) => (None, None, Some(a), false),
            Logical::Reset => (None, None, None, true),
        };
        rows.push(Row {
            li,
            spec,
            y,
            heading,
            advanced,
            action,
            reset,
        });
        y += row_h;
    }

    let scrollbar =
        (total > capacity).then(|| [panel[0] + panel[2] - 6.0 * s, top, 4.0 * s, avail - pad]);

    let widths: Vec<f32> = settings::DOMAINS
        .iter()
        .map(|d| assets.text_width(d.title()) * fs)
        .collect();
    let spare = ((panel[2] - widths.iter().sum::<f32>()) / widths.len() as f32).max(0.0);
    let mut x = panel[0];
    let tabs = widths
        .iter()
        .map(|&tw| {
            let r = [x, panel[1], tw + spare, tab_h];
            x += tw + spare;
            r
        })
        .collect();

    Layout {
        s,
        fs,
        lh,
        row_h,
        panel,
        tab_h,
        tabs,
        rows,
        widget_x: panel[0] + panel[2] * 0.42,
        widget_w: panel[2] * 0.32,
        desc_y,
        scroll,
        total,
        capacity,
        scrollbar,
    }
}

fn inside(r: [f32; 4], c: (f32, f32)) -> bool {
    c.0 >= r[0] && c.0 < r[0] + r[2] && c.1 >= r[1] && c.1 < r[1] + r[3]
}

fn tab_rect(l: &Layout, i: usize) -> [f32; 4] {
    l.tabs[i]
}

/// Is row `i`'s widget interactive in the menu?
fn row_live(st: &MenuState, specs: &[Spec], i: usize) -> bool {
    let spec = &specs[i];
    !matches!(spec.ctl, Ctl::ReadOnly)
        && spec.mutability() == Mutability::Live
        && !st.pinned.get(i).copied().unwrap_or(false)
}

/// Scroll the active tab by a (possibly fractional) number of rows —
/// the mouse-wheel path. Clamped against the tab's real overflow.
pub fn scroll_by(assets: &UiAssets, specs: &[Spec], st: &mut MenuState, w: f32, h: f32, rows: f32) {
    let l = layout(assets, specs, st, w, h);
    st.scroll_acc += rows;
    let whole = st.scroll_acc.trunc() as i64;
    if whole != 0 {
        st.scroll_acc -= whole as f32;
        st.scroll = (l.scroll as i64 + whole).clamp(0, l.max_scroll() as i64) as usize;
    } else {
        st.scroll = l.scroll;
    }
}

pub fn hit_test(
    assets: &UiAssets,
    specs: &[Spec],
    st: &MenuState,
    w: f32,
    h: f32,
    cursor: (f32, f32),
) -> Hit {
    let l = layout(assets, specs, st, w, h);
    if inside(advanced_rect(assets, &l), cursor) {
        return Hit::Advanced;
    }
    for (i, _) in settings::DOMAINS.iter().enumerate() {
        if inside(tab_rect(&l, i), cursor) {
            return Hit::Tab(i);
        }
    }
    if let Some(track) = l.scrollbar {
        // A generous grab strip around the thin track.
        let grab = [
            track[0] - 4.0 * l.s,
            track[1],
            track[2] + 8.0 * l.s,
            track[3],
        ];
        if inside(grab, cursor) {
            let frac = ((cursor.1 - track[1]) / track[3]).clamp(0.0, 1.0);
            return Hit::ScrollTo((frac * l.max_scroll() as f32).round() as usize);
        }
    }
    for row in &l.rows {
        if let Some(a) = row.action {
            for slot in 0..COLUMNS {
                if inside(key_slot_rect(&l, row.y, slot), cursor) {
                    return Hit::KeySlot(a, slot);
                }
            }
            continue;
        }
        if row.reset && inside(key_slot_rect(&l, row.y, 0), cursor) {
            return Hit::KeyReset;
        }
    }
    for row in &l.rows {
        let Some(i) = row.spec else { continue };
        let widget = [l.widget_x, row.y, l.widget_w, l.row_h];
        if inside(widget, cursor) && row_live(st, specs, i) {
            return Hit::Widget(i);
        }
    }
    Hit::None
}

/// The advanced switch: a small tab hanging under the panel's
/// bottom-right corner (clear of the list and the help box).
fn advanced_rect(assets: &UiAssets, l: &Layout) -> [f32; 4] {
    let w = (assets.text_width("advanced") * l.fs) + 34.0 * l.s;
    let h = l.lh * 1.5;
    [
        l.panel[0] + l.panel[2] - w,
        l.panel[1] + l.panel[3] + 2.0 * l.s,
        w,
        h,
    ]
}

/// Step option `i`'s value one notch (`dir` = -1 / +1) — the gamepad's
/// left/right on a focused row. Toggles flip either way; choices walk
/// (wrapping, past an unlandable variant like a preset's "custom");
/// sliders move one step, stop-bars one stop. Returns whether the value
/// changed.
fn step_value(cfg: &mut Config, spec: &Spec, dir: i32) -> bool {
    match &spec.ctl {
        Ctl::ReadOnly => false,
        Ctl::Toggle { set, .. } => match (spec.read)(cfg) {
            Val::Toggle { on, .. } => {
                set(cfg, !on);
                true
            }
            _ => false,
        },
        Ctl::Choice { set, .. } => {
            let (cur, n) = match (spec.read)(cfg) {
                Val::Choice { cur, variants, .. } => (cur, variants.len()),
                _ => return false,
            };
            let mut next = cur;
            for _ in 1..n {
                next = if dir < 0 {
                    (next + n - 1) % n
                } else {
                    (next + 1) % n
                };
                set(cfg, next);
                if matches!((spec.read)(cfg), Val::Choice { cur: got, .. } if got == next) {
                    break;
                }
            }
            !matches!((spec.read)(cfg), Val::Choice { cur: got, .. } if got == cur)
        }
        Ctl::Slider {
            get,
            set,
            min,
            max,
            step,
        } => {
            let was = get(cfg);
            let v = ((was / step).round() * step + dir as f32 * step).clamp(*min, *max);
            if (v - was).abs() < step * 0.5 {
                return false;
            }
            set(cfg, v);
            true
        }
        Ctl::Stops { get, set, stops } => {
            let cur = get(cfg);
            let k = stops.iter().position(|st| st.0 == cur).unwrap_or(0) as i32;
            let k = (k + dir).clamp(0, stops.len() as i32 - 1) as usize;
            if stops[k].0 == cur {
                return false;
            }
            set(cfg, stops[k].0);
            true
        }
    }
}

/// Whether a logical row can take the gamepad focus.
fn focusable(row: &Logical, st: &MenuState, specs: &[Spec]) -> bool {
    match row {
        Logical::Heading(..) => false,
        Logical::Spec(i) => row_live(st, specs, *i),
        Logical::Action(_) | Logical::Reset => true,
    }
}

/// One gamepad navigation step (player design 2026-12-01). The focus
/// walks the levels: the TAB BAR (left/right switch tabs; down or
/// press enters the rows; back closes the layer) → the ROWS (up/down
/// between live rows, scrolling to keep the focus visible; left/right
/// step a value; press flips a toggle, steps a choice, starts a pad
/// capture on a key row; back returns to the tab bar) → past the last
/// row, the ADVANCED switch. The first step from pointer mode only
/// shows the focus on the tab bar.
#[allow(clippy::too_many_arguments)]
pub fn navigate(
    assets: &UiAssets,
    cfg: &mut Config,
    specs: &[Spec],
    st: &mut MenuState,
    w: f32,
    h: f32,
    nav: Nav,
) -> NavOut {
    let logical = logical_rows(specs, st);
    let live: Vec<usize> = (0..logical.len())
        .filter(|&i| focusable(&logical[i], st, specs))
        .collect();
    let ntabs = settings::DOMAINS.len();
    let Some(focus) = st.focus else {
        if nav == Nav::Back {
            return NavOut::Close;
        }
        st.focus = Some(Focus::Tabs);
        return NavOut::None;
    };
    let mut out = NavOut::None;
    let next = match (focus, nav) {
        (Focus::Tabs, Nav::Left | Nav::Up) => {
            st.set_tab((st.tab + ntabs - 1) % ntabs);
            Focus::Tabs
        }
        (Focus::Tabs, Nav::Right) => {
            st.set_tab((st.tab + 1) % ntabs);
            Focus::Tabs
        }
        (Focus::Tabs, Nav::Down | Nav::Press) => match live.first() {
            Some(&r) => Focus::Row(r),
            None => Focus::Advanced,
        },
        (Focus::Tabs, Nav::Back) => {
            st.focus = None;
            return NavOut::Close;
        }
        (Focus::Row(r), Nav::Up) => match live.iter().rev().find(|&&x| x < r) {
            Some(&p) => Focus::Row(p),
            None => Focus::Tabs,
        },
        (Focus::Row(r), Nav::Down) => match live.iter().find(|&&x| x > r) {
            Some(&n) => Focus::Row(n),
            None => Focus::Advanced,
        },
        (Focus::Row(r), Nav::Left | Nav::Right | Nav::Press) => {
            let dir = if nav == Nav::Left { -1 } else { 1 };
            match logical.get(r) {
                Some(Logical::Spec(i)) if row_live(st, specs, *i) => {
                    let spec = &specs[*i];
                    // Press on a slider does nothing (left/right do).
                    let press_steps = !matches!(spec.ctl, Ctl::Slider { .. } | Ctl::Stops { .. });
                    if (nav != Nav::Press || press_steps) && step_value(cfg, spec, dir) {
                        out = NavOut::Changed(*i);
                    }
                }
                Some(Logical::Action(a)) if nav == Nav::Press => out = NavOut::Capture(*a),
                Some(Logical::Reset) if nav == Nav::Press => out = NavOut::Reset,
                _ => {}
            }
            focus
        }
        (Focus::Row(_), Nav::Back) | (Focus::Advanced, Nav::Back) => Focus::Tabs,
        (Focus::Advanced, Nav::Up) => match live.last() {
            Some(&r) => Focus::Row(r),
            None => Focus::Tabs,
        },
        (Focus::Advanced, Nav::Press | Nav::Left | Nav::Right) => {
            out = NavOut::Advanced;
            focus
        }
        (Focus::Advanced, Nav::Down) => focus,
    };
    st.focus = Some(next);
    // Keep a focused row on screen (its heading too, when it is the
    // first row of a group).
    if let Focus::Row(r) = next {
        let l = layout(assets, specs, st, w, h);
        let cap = l.capacity.max(1);
        if r < l.scroll + 1 {
            st.scroll = r.saturating_sub(1);
        } else if r >= l.scroll + cap {
            st.scroll = r + 1 - cap;
        }
        st.scroll_acc = 0.0;
    } else if next == Focus::Tabs {
        st.scroll = 0;
    }
    out
}

/// The gamepad focus's ink: the hotbar pick's amber.
const INK_FOCUS: [f32; 4] = [1.0, 0.85, 0.4, 1.0];

/// A 2-px frame around `r` (the gamepad focus).
fn focus_frame(quads: &mut Vec<UiQuad>, r: [f32; 4], s: f32) {
    let t = 2.0 * s;
    for e in [
        [r[0], r[1], r[2], t],
        [r[0], r[1] + r[3] - t, r[2], t],
        [r[0], r[1], t, r[3]],
        [r[0] + r[2] - t, r[1], t, r[3]],
    ] {
        quads.push(crate::ui::solid(e, INK_FOCUS));
    }
}

/// The Pad column's capture prompt.
fn pad_capture_prompt(a: Action) -> String {
    format!(
        "{}: press the new gamepad button (hold {} first for a chord). Esc cancels.",
        a.label(),
        keymap::PAD_LAYER.label()
    )
}

/// Key section: binding slot `slot`'s box within a row. Key rows have no
/// key-hint column, so the two key slots and the Pad column share the
/// widget strip widened to the panel's right edge.
fn key_slot_rect(l: &Layout, y: f32, slot: usize) -> [f32; 4] {
    let gap = 6.0 * l.s;
    let right = l.panel[0] + l.panel[2] - 14.0 * l.s;
    let w = ((right - l.widget_x) - gap * (COLUMNS - 1) as f32) / COLUMNS as f32;
    [
        l.widget_x + slot as f32 * (w + gap),
        y + 1.5 * l.s,
        w,
        l.row_h - 3.0 * l.s,
    ]
}

/// The slider/stop-bar track rect within a row's widget strip.
fn track_rect(l: &Layout, y: f32) -> [f32; 4] {
    [
        l.widget_x,
        y + l.row_h * 0.5 - 1.5 * l.s,
        80.0 * l.s,
        3.0 * l.s,
    ]
}

/// Apply a pointer position to spec `i`'s widget (click or drag).
/// Returns true when the config value changed. Sliders/stop-bars set
/// `st.drag` so motion keeps applying until release.
#[allow(clippy::too_many_arguments)]
pub fn pointer_apply(
    assets: &UiAssets,
    cfg: &mut Config,
    specs: &[Spec],
    st: &mut MenuState,
    w: f32,
    h: f32,
    cursor: (f32, f32),
    i: usize,
    click: bool,
) -> bool {
    let l = layout(assets, specs, st, w, h);
    let Some(row) = l.rows.iter().find(|r| r.spec == Some(i)) else {
        return false;
    };
    let spec = &specs[i];
    match &spec.ctl {
        Ctl::ReadOnly => false,
        Ctl::Toggle { set, .. } => {
            if !click {
                return false;
            }
            let on = match (spec.read)(cfg) {
                Val::Toggle { on, .. } => on,
                _ => return false,
            };
            set(cfg, !on);
            true
        }
        Ctl::Choice { set, .. } => {
            if !click {
                return false;
            }
            let (cur, n) = match (spec.read)(cfg) {
                Val::Choice { cur, variants, .. } => (cur, variants.len()),
                _ => return false,
            };
            // Left half of the widget strip = previous, right = next
            // (wrapping) — matching the drawn ‹ › chevrons. A variant
            // that does not land when set is shown, not chosen (a
            // preset row's "custom"), so the step moves past it.
            let back = cursor.0 < l.widget_x + l.widget_w * 0.5;
            let mut next = cur;
            for _ in 1..n {
                next = if back {
                    (next + n - 1) % n
                } else {
                    (next + 1) % n
                };
                set(cfg, next);
                if matches!((spec.read)(cfg), Val::Choice { cur: got, .. } if got == next) {
                    break;
                }
            }
            !matches!((spec.read)(cfg), Val::Choice { cur: got, .. } if got == cur)
        }
        Ctl::Slider {
            get,
            set,
            min,
            max,
            step,
        } => {
            let t = track_rect(&l, row.y);
            let frac = ((cursor.0 - t[0]) / t[2]).clamp(0.0, 1.0);
            let raw = min + frac * (max - min);
            let v = (raw / step).round() * step;
            if click {
                st.drag = Some(i);
            }
            if (get(cfg) - v).abs() < step * 0.5 {
                return false;
            }
            set(cfg, v);
            true
        }
        Ctl::Stops { get, set, stops } => {
            let t = track_rect(&l, row.y);
            let frac = ((cursor.0 - t[0]) / t[2]).clamp(0.0, 1.0);
            let k = (frac * (stops.len() - 1) as f32).round() as usize;
            let v = stops[k].0;
            if click {
                st.drag = Some(i);
            }
            if get(cfg) == v {
                return false;
            }
            set(cfg, v);
            true
        }
    }
}

/// Word-wrap `text` to `max_w` source-pixel units of the FONT1.
fn wrap(assets: &UiAssets, text: &str, max_w: f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        let cand = if cur.is_empty() {
            word.to_string()
        } else {
            format!("{cur} {word}")
        };
        if !cur.is_empty() && assets.text_width(&cand) > max_w {
            lines.push(std::mem::take(&mut cur));
            cur = word.to_string();
        } else {
            cur = cand;
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

/// An axis-aligned chevron built from sliver rects (FONT1 may lack
/// `<`/`>` glyphs; rects are always there). `dir` -1 = left, 1 = right.
fn chevron(quads: &mut Vec<UiQuad>, x: f32, cy: f32, s: f32, dir: f32, ink: [f32; 4]) {
    let cols = 4;
    for c in 0..cols {
        let k = if dir < 0.0 { c } else { cols - 1 - c };
        let hh = (k as f32 + 1.0) * 1.5 * s;
        quads.push(crate::ui::solid(
            [x + c as f32 * 1.5 * s, cy - hh, 1.5 * s, hh * 2.0],
            ink,
        ));
    }
}

/// The per-selection hover text for the current value, if any.
fn selection_desc(spec: &Spec, cfg: &Config) -> Option<&'static str> {
    match (&spec.ctl, (spec.read)(cfg)) {
        (Ctl::Toggle { descs, .. }, Val::Toggle { on, .. }) => Some(descs[on as usize]),
        (Ctl::Choice { descs, .. }, Val::Choice { cur, .. }) => descs.get(cur).copied(),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw(
    assets: &UiAssets,
    cfg: &Config,
    specs: &[Spec],
    st: &MenuState,
    w: f32,
    h: f32,
    cursor: (f32, f32),
) -> Vec<UiQuad> {
    let l = layout(assets, specs, st, w, h);
    let s = l.s;
    let fs = l.fs;
    let pad = 8.0 * s;
    // Option rows indent under their group heading.
    let indent = 14.0 * s;
    let mut quads = Vec::new();

    // Panel + border (1px edges).
    quads.push(crate::ui::solid(l.panel, PANEL_BG));
    let [px, py, pw, ph] = l.panel;
    for e in [
        [px, py, pw, s],
        [px, py + ph - s, pw, s],
        [px, py, s, ph],
        [px + pw - s, py, s, ph],
    ] {
        quads.push(crate::ui::solid(e, PANEL_EDGE));
    }

    // The advanced switch, hanging under the bottom-right corner.
    {
        let r = advanced_rect(assets, &l);
        quads.push(crate::ui::solid(r, PANEL_BG));
        for e in [
            [r[0], r[1] + r[3] - s, r[2], s],
            [r[0], r[1], s, r[3]],
            [r[0] + r[2] - s, r[1], s, r[3]],
        ] {
            quads.push(crate::ui::solid(e, PANEL_EDGE));
        }
        if inside(r, cursor) {
            quads.push(crate::ui::solid(r, ROW_HOVER_BG));
        }
        if st.focus == Some(Focus::Advanced) {
            focus_frame(&mut quads, r, s);
        }
        let on = st.advanced;
        let ink = if on {
            INK_HEADING_ADVANCED
        } else {
            INK_VAL_DEFAULT
        };
        let cy = r[1] + r[3] * 0.5;
        let (tw, th) = (14.0 * s, 6.0 * s);
        let tx = r[0] + 6.0 * s;
        quads.push(crate::ui::solid(
            [tx, cy - th / 2.0, tw, th],
            if on {
                [ink[0], ink[1], ink[2], 0.55]
            } else {
                [0.5, 0.5, 0.5, 0.25]
            },
        ));
        let kw = 6.0 * s;
        quads.push(crate::ui::solid(
            [
                if on { tx + tw - kw } else { tx },
                cy - th / 2.0 - s,
                kw,
                th + 2.0 * s,
            ],
            ink,
        ));
        quads.extend(assets.text_quads(
            "advanced",
            tx + tw + 6.0 * s,
            r[1] + (r[3] - l.lh) / 2.0,
            ink,
            fs,
        ));
    }

    // Tabs.
    for (i, d) in settings::DOMAINS.iter().enumerate() {
        let r = tab_rect(&l, i);
        let active = i == st.tab;
        if active {
            quads.push(crate::ui::solid(r, TAB_ACTIVE_BG));
            quads.push(crate::ui::solid(
                [r[0], r[1] + r[3] - 2.0 * s, r[2], 2.0 * s],
                INK_WHITE,
            ));
        } else if inside(r, cursor) {
            quads.push(crate::ui::solid(r, ROW_HOVER_BG));
        }
        if active && st.focus == Some(Focus::Tabs) {
            focus_frame(&mut quads, r, s);
        }
        let title = d.title();
        let tw = assets.text_width(title) * fs;
        let ink = if active { INK_WHITE } else { INK_TAB_IDLE };
        quads.extend(assets.text_quads(
            title,
            r[0] + (r[2] - tw) / 2.0,
            r[1] + (r[3] - l.lh) / 2.0,
            ink,
            fs,
        ));
    }
    // Tab bar underline.
    quads.push(crate::ui::solid([px, py + l.tab_h, pw, s], PANEL_EDGE));

    // The scroll bar (wheel scrolls; clicking the track jumps).
    if let Some(track) = l.scrollbar {
        quads.push(crate::ui::solid(track, SCROLL_TRACK));
        let frac = l.capacity as f32 / l.total as f32;
        let th = (track[3] * frac).max(12.0 * s);
        let max = l.max_scroll();
        let off = if max == 0 {
            0.0
        } else {
            (track[3] - th) * l.scroll as f32 / max as f32
        };
        quads.push(crate::ui::solid(
            [track[0], track[1] + off, track[2], th],
            SCROLL_THUMB,
        ));
    }

    // Rows.
    let mut hovered: Option<usize> = None;
    let mut hovered_action: Option<Action> = None;
    let mut hovered_reset = false;
    for row in &l.rows {
        let ty = row.y + (l.row_h - l.lh) / 2.0;
        if let Some(head) = &row.heading {
            let ink = if row.advanced {
                INK_HEADING_ADVANCED
            } else {
                INK_HEADING
            };
            quads.extend(assets.text_quads(head, px + pad, ty, ink, fs));
            continue;
        }
        let row_rect = [px, row.y, pw, l.row_h];
        let focused = st.focus == Some(Focus::Row(row.li));
        if focused {
            focus_frame(&mut quads, row_rect, s);
        }
        let row_hot = (inside(row_rect, cursor) && cursor.1 < l.desc_y) || focused;
        if let Some(a) = row.action {
            if row_hot {
                hovered_action = Some(a);
                quads.push(crate::ui::solid(row_rect, ROW_HOVER_BG));
            }
            quads.extend(assets.text_quads(a.label(), px + pad + indent, ty, INK_LABEL, fs));
            let binds = cfg.controls.keymap.get(a);
            let defaults = a.defaults();
            let pad = cfg.controls.padmap.get(a);
            for slot in 0..COLUMNS {
                let r = key_slot_rect(&l, row.y, slot);
                let waiting = st.capture == Some((a, slot));
                let hot = inside(r, cursor);
                let changed = if slot == PAD_SLOT {
                    pad != a.pad_default()
                } else {
                    binds[slot] != defaults[slot]
                };
                let ink = if waiting {
                    INK_WHITE
                } else if changed {
                    INK_VAL_CHANGED
                } else {
                    INK_VAL_DEFAULT
                };
                let bg = if waiting {
                    [1.0, 1.0, 1.0, 0.22]
                } else if hot {
                    [1.0, 1.0, 1.0, 0.12]
                } else {
                    [1.0, 1.0, 1.0, 0.05]
                };
                quads.push(crate::ui::solid(r, bg));
                let text = if waiting {
                    "press...".to_string()
                } else if slot == PAD_SLOT {
                    pad.map_or_else(|| "-".to_string(), |b| b.label())
                } else {
                    binds[slot].map_or_else(|| "-".to_string(), |b| b.label())
                };
                // Three columns are narrow: a long label shortens
                // (`Right Ctrl` → `RCtrl`, `Share+Triangle` → `Sh+Tri`).
                let text = if assets.text_width(&text) * fs > r[2] - 4.0 * s {
                    crate::ui::short_key(&text)
                } else {
                    text
                };
                let tw = assets.text_width(&text) * fs;
                quads.extend(assets.text_quads(
                    &text,
                    r[0] + ((r[2] - tw) / 2.0).max(2.0 * s),
                    ty,
                    ink,
                    fs,
                ));
            }
            continue;
        }
        if row.reset {
            let r = key_slot_rect(&l, row.y, 0);
            let hot = inside(r, cursor);
            if row_hot {
                hovered_reset = true;
            }
            quads.push(crate::ui::solid(
                r,
                if hot {
                    [1.0, 1.0, 1.0, 0.12]
                } else {
                    [1.0, 1.0, 1.0, 0.05]
                },
            ));
            let default = cfg.controls.keymap == keymap::Keymap::default()
                && cfg.controls.padmap == keymap::Padmap::default();
            let text = "reset all";
            let tw = assets.text_width(text) * fs;
            quads.extend(assets.text_quads(
                text,
                r[0] + (r[2] - tw) / 2.0,
                ty,
                if default {
                    INK_VAL_DEFAULT
                } else {
                    INK_VAL_CHANGED
                },
                fs,
            ));
            quads.extend(assets.text_quads("Default keys", px + pad + indent, ty, INK_LABEL, fs));
            continue;
        }
        let i = row.spec.unwrap();
        let spec = &specs[i];
        let live = row_live(st, specs, i);
        let val = (spec.read)(cfg);
        let cur_text = val.current_text();
        let changed = cur_text != st.default_texts[i];
        if row_hot {
            hovered = Some(i);
            quads.push(crate::ui::solid(row_rect, ROW_HOVER_BG));
        }
        // Labels are always white; the default/changed distinction
        // lives on the widget ink alone (grey vs bright green).
        let label_ink = if live { INK_LABEL } else { INK_LOCKED };
        let val_ink = if !live {
            INK_LOCKED
        } else if changed {
            INK_VAL_CHANGED
        } else {
            INK_VAL_DEFAULT
        };
        quads.extend(assets.text_quads(spec.label, px + pad + indent, ty, label_ink, fs));

        // The widget strip.
        let wx = l.widget_x;
        let cy = row.y + l.row_h * 0.5;
        match &spec.ctl {
            Ctl::ReadOnly => {
                quads.extend(assets.text_quads(&cur_text, wx, ty, val_ink, fs));
                let note = "(set via cli/config)";
                let nx = wx + (assets.text_width(&cur_text) + 6.0) * fs;
                quads.extend(assets.text_quads(note, nx, ty, INK_LOCKED, fs));
            }
            Ctl::Toggle { .. } => {
                let on = matches!(val, Val::Toggle { on: true, .. });
                // Track + knob.
                let tw = 20.0 * s;
                let th = 8.0 * s;
                let track = [wx, cy - th / 2.0, tw, th];
                let track_ink = if on {
                    [val_ink[0], val_ink[1], val_ink[2], 0.55]
                } else {
                    [0.5, 0.5, 0.5, 0.25]
                };
                quads.push(crate::ui::solid(track, track_ink));
                let kw = 8.0 * s;
                let kx = if on { wx + tw - kw } else { wx };
                quads.push(crate::ui::solid(
                    [kx, cy - th / 2.0 - s, kw, th + 2.0 * s],
                    val_ink,
                ));
                quads.extend(assets.text_quads(
                    if on { "on" } else { "off" },
                    wx + tw + 6.0 * s,
                    ty,
                    val_ink,
                    fs,
                ));
            }
            Ctl::Choice { .. } => {
                chevron(&mut quads, wx, cy, s, -1.0, val_ink);
                quads.extend(assets.text_quads(&cur_text, wx + 10.0 * s, ty, val_ink, fs));
                chevron(&mut quads, wx + l.widget_w - 8.0 * s, cy, s, 1.0, val_ink);
            }
            Ctl::Slider { get, min, max, .. } => {
                let t = track_rect(&l, row.y);
                quads.push(crate::ui::solid(t, [0.5, 0.5, 0.5, 0.3]));
                let frac = ((get(cfg) - min) / (max - min)).clamp(0.0, 1.0);
                quads.push(crate::ui::solid(
                    [t[0], t[1], t[2] * frac, t[3]],
                    [val_ink[0], val_ink[1], val_ink[2], 0.7],
                ));
                quads.push(crate::ui::solid(
                    [
                        t[0] + t[2] * frac - 2.0 * s,
                        cy - 5.0 * s,
                        4.0 * s,
                        10.0 * s,
                    ],
                    val_ink,
                ));
                quads.extend(assets.text_quads(&cur_text, t[0] + t[2] + 8.0 * s, ty, val_ink, fs));
            }
            Ctl::Stops { get, stops, .. } => {
                let t = track_rect(&l, row.y);
                quads.push(crate::ui::solid(t, [0.5, 0.5, 0.5, 0.3]));
                // Nearest stop by value = the knob position.
                let cur = get(cfg);
                let k = stops
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, (v, _))| v.abs_diff(cur))
                    .map(|(k, _)| k)
                    .unwrap_or(0);
                for (j, _) in stops.iter().enumerate() {
                    let x = t[0] + t[2] * j as f32 / (stops.len() - 1) as f32;
                    quads.push(crate::ui::solid(
                        [x - s * 0.5, cy - 4.0 * s, s, 8.0 * s],
                        if j == k {
                            val_ink
                        } else {
                            [0.6, 0.6, 0.6, 0.5]
                        },
                    ));
                }
                let kx = t[0] + t[2] * k as f32 / (stops.len() - 1) as f32;
                quads.push(crate::ui::solid(
                    [kx - 2.0 * s, cy - 5.0 * s, 4.0 * s, 10.0 * s],
                    val_ink,
                ));
                // Value + the stop's tag when it matches exactly.
                let tag = stops
                    .iter()
                    .find(|(v, _)| *v == cur)
                    .map(|(_, t)| format!("{cur_text} ({t})"))
                    .unwrap_or(cur_text.clone());
                quads.extend(assets.text_quads(&tag, t[0] + t[2] + 8.0 * s, ty, val_ink, fs));
            }
        }

        // Key hint, right-aligned (clear of the scroll bar): a runtime
        // toggle shows its LIVE binding from the key map; the fixed
        // keys (Alt+Enter) their registry hint.
        let hint = match Action::for_option(spec.cfg_path) {
            Some(a) => cfg
                .controls
                .keymap
                .get(a)
                .iter()
                .flatten()
                .next()
                .map(|b| b.label()),
            None => spec.key.map(str::to_string),
        };
        if let Some(key) = hint {
            let kw = assets.text_width(&key) * fs;
            quads.extend(assets.text_quads(&key, px + pw - pad - 6.0 * s - kw, ty, INK_LOCKED, fs));
        }
    }

    // Hover explanation box.
    quads.push(crate::ui::solid([px, l.desc_y, pw, s], PANEL_EDGE));
    let max_w = (pw - 2.0 * pad) / fs;
    let mut dy = l.desc_y + 4.0 * s;
    let put = |quads: &mut Vec<UiQuad>, text: &str, ink: [f32; 4], dy: &mut f32| {
        for line in wrap(assets, text, max_w) {
            if *dy + l.lh > py + ph - 2.0 * s {
                return;
            }
            quads.extend(assets.text_quads(&line, px + pad, *dy, ink, fs));
            *dy += l.lh;
        }
    };
    if inside(advanced_rect(assets, &l), cursor) || st.focus == Some(Focus::Advanced) {
        put(
            &mut quads,
            if st.advanced {
                "Advanced: on. The debug views, the retail-bug patches, the cheats and the \
                 sim parameters are listed, and the cheat keys work. Click to hide them."
            } else {
                "Advanced: off. Click to also list the debug views, the retail-bug patches, \
                 the cheats and the sim parameters, and to enable the cheat keys."
            },
            INK_DESC,
            &mut dy,
        );
        return quads;
    }
    // The key-map rows' help (CONTROLS tab): a capture's prompt, the
    // hovered action, the reset row — each under the last rebind's
    // note.
    let keys_help = st.capture.is_some() || hovered_action.is_some() || hovered_reset;
    if keys_help || (hovered.is_none() && st.notice.is_some()) {
        if let Some(note) = &st.notice {
            put(&mut quads, note, INK_VAL_CHANGED, &mut dy);
        }
        if let Some((a, slot)) = st.capture {
            put(
                &mut quads,
                &if slot == PAD_SLOT {
                    pad_capture_prompt(a)
                } else {
                    format!(
                        "{}: press the new key or mouse button (with Shift, Ctrl or Alt for a \
                         chord). Esc cancels.",
                        a.label()
                    )
                },
                INK_DESC,
                &mut dy,
            );
        } else if let Some(a) = hovered_action {
            put(
                &mut quads,
                &format!("{}: {}", a.label(), a.help()),
                INK_DESC,
                &mut dy,
            );
            put(
                &mut quads,
                "Click a slot to change it, right-click to clear it.",
                INK_DESC_SEL,
                &mut dy,
            );
        } else if hovered_reset {
            put(
                &mut quads,
                "Default keys: put every key and pad button back the way the game ships. The \
                 option toggles, the cheats, Esc and Alt+Enter keep their keys.",
                INK_DESC,
                &mut dy,
            );
        }
        return quads;
    }
    match hovered {
        Some(i) => {
            let spec = &specs[i];
            let lock = if st.pinned.get(i).copied().unwrap_or(false) {
                " (fixed for this session)"
            } else if spec.mutability() == Mutability::Startup {
                " (applies at level load)"
            } else {
                ""
            };
            put(
                &mut quads,
                &format!("{}{}: {}", spec.label, lock, spec.desc),
                INK_DESC,
                &mut dy,
            );
            if let Some(sel) = selection_desc(spec, cfg) {
                let cur = (spec.read)(cfg).current_text();
                put(&mut quads, &format!("{cur}: {sel}"), INK_DESC_SEL, &mut dy);
            }
        }
        None => {
            put(
                &mut quads,
                "P or Esc resumes. Changes apply immediately and are saved to \
                 mgcarpet.json; the F-keys and letter toggles still work here.",
                INK_DESC_SEL,
                &mut dy,
            );
        }
    }
    quads
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Under netplay the session's pinned rows lock — a preset too
    /// when it would set a pinned member — and the player's own rows
    /// stay live.
    /// EVERY OPTION'S HELP FITS ITS BOX (player ruling 2026-11-22: the
    /// texts overflowed and read like engineering notes). The box under
    /// the list holds three FONT1 lines at the narrowest common layout
    /// (4:3): the "label: description" paragraph plus the "choice:
    /// what it does" line for toggles and choices, each wrapped exactly
    /// as [`draw`] wraps them. Skips without a baked UI bundle.
    #[test]
    fn every_option_description_fits_its_box() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../baked/assets");
        let Ok(b) = mgc_formats::bundle::Bundle::load(&root.join("mc2-night")) else {
            eprintln!("skip: no baked mc2-night bundle");
            return;
        };
        let Some((idx, px)) = b.ui_sprites.as_ref() else {
            return;
        };
        let assets = UiAssets::build(
            idx.clone(),
            px,
            &b.palette,
            b.blend_lut.as_deref(),
            false,
            b.font.as_ref().map(|(i, p)| (i, p.as_slice())),
            b.web_sprites.as_ref().map(|(i, p)| (i, p.as_slice())),
        );
        let specs = settings::registry();
        let st = MenuState::new(&specs);
        let (w, h) = (1280.0, 960.0);
        let l = layout(&assets, &specs, &st, w, h);
        let max_w = (l.panel[2] - 2.0 * 8.0 * l.s) / l.fs;
        // The box's line budget, as `draw` spends it.
        let budget = ((l.panel[1] + l.panel[3] - 2.0 * l.s - (l.desc_y + 4.0 * l.s)) / l.lh).floor()
            as usize;
        let cfg = Config::default();
        let mut over = Vec::new();
        for spec in &specs {
            let suffix = if spec.mutability() == Mutability::Startup {
                " (applies at level load)"
            } else {
                ""
            };
            let head = wrap(
                &assets,
                &format!("{}{}: {}", spec.label, suffix, spec.desc),
                max_w,
            )
            .len();
            // The longest per-choice line this option can show.
            let choice = match (&spec.ctl, (spec.read)(&cfg)) {
                (Ctl::Toggle { descs, .. }, _) => ["off", "on"]
                    .iter()
                    .zip(descs.iter())
                    .map(|(c, d)| wrap(&assets, &format!("{c}: {d}"), max_w).len())
                    .max()
                    .unwrap_or(0),
                (Ctl::Choice { descs, .. }, Val::Choice { variants, .. }) => variants
                    .iter()
                    .zip(descs.iter())
                    .map(|(c, d)| wrap(&assets, &format!("{c}: {d}"), max_w).len())
                    .max()
                    .unwrap_or(0),
                _ => 0,
            };
            if head + choice > budget {
                over.push(format!(
                    "{} ({}): {head} + {choice} lines",
                    spec.label, spec.cfg_path
                ));
            }
        }
        assert!(
            over.is_empty(),
            "{} option texts overflow the {budget}-line box ({:.0} px wide):\n{}",
            over.len(),
            max_w,
            over.join("\n")
        );
    }

    /// THE KEYS TAB FITS (the same 4:3 layout and FONT1 as the option
    /// texts): seven tab titles in their tabs, every default key label
    /// in its slot, every action's help (plus the slot hint, or the
    /// capture prompt) in the help box. Skips without a baked UI bundle.
    #[test]
    fn the_key_section_fits_and_follows_the_preferences() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../baked/assets");
        let Ok(b) = mgc_formats::bundle::Bundle::load(&root.join("mc2-night")) else {
            eprintln!("skip: no baked mc2-night bundle");
            return;
        };
        let Some((idx, px)) = b.ui_sprites.as_ref() else {
            return;
        };
        let assets = UiAssets::build(
            idx.clone(),
            px,
            &b.palette,
            b.blend_lut.as_deref(),
            false,
            b.font.as_ref().map(|(i, p)| (i, p.as_slice())),
            b.web_sprites.as_ref().map(|(i, p)| (i, p.as_slice())),
        );
        let specs = settings::registry();
        let mut st = MenuState::new(&specs);
        st.set_tab(
            settings::DOMAINS
                .iter()
                .position(|d| *d == Domain::Controls)
                .unwrap(),
        );
        let (w, h) = (1280.0, 960.0);
        let l = layout(&assets, &specs, &st, w, h);
        let mut over = Vec::new();
        for (i, d) in settings::DOMAINS.iter().enumerate() {
            let tw = assets.text_width(d.title()) * l.fs;
            if tw > tab_rect(&l, i)[2] - 4.0 * l.s {
                over.push(format!("tab {}: {tw:.0} px", d.title()));
            }
        }
        let slot_w = key_slot_rect(&l, 0.0, 0)[2];
        for &a in ACTIONS.iter().filter(|a| !a.fixed()) {
            let fit = |t: String| {
                if assets.text_width(&t) * l.fs > slot_w - 4.0 * l.s {
                    crate::ui::short_key(&t)
                } else {
                    t
                }
            };
            for b in a.defaults().into_iter().flatten() {
                let tw = assets.text_width(&fit(b.label())) * l.fs;
                if tw > slot_w - 4.0 * l.s {
                    over.push(format!("{}: {} is {tw:.0} px", a.id(), b.label()));
                }
            }
            for f in [
                keymap::PadFamily::Xbox,
                keymap::PadFamily::PlayStation,
                keymap::PadFamily::Nintendo,
            ] {
                keymap::set_pad_family(f);
                if let Some(b) = a.pad_default() {
                    let tw = assets.text_width(&fit(b.label())) * l.fs;
                    if tw > slot_w - 4.0 * l.s {
                        over.push(format!("{}: pad {} is {tw:.0} px", a.id(), b.label()));
                    }
                }
            }
            keymap::set_pad_family(keymap::PadFamily::Xbox);
            if assets.text_width(a.label()) * l.fs > l.widget_x - l.panel[0] - 30.0 * l.s {
                over.push(format!("{}: label too wide", a.id()));
            }
        }
        let max_w = (l.panel[2] - 2.0 * 8.0 * l.s) / l.fs;
        let budget = ((l.panel[1] + l.panel[3] - 2.0 * l.s - (l.desc_y + 4.0 * l.s)) / l.lh).floor()
            as usize;
        let hint = wrap(
            &assets,
            "Click a slot to change it, right-click to clear it.",
            max_w,
        )
        .len();
        for &a in ACTIONS.iter().filter(|a| !a.fixed()) {
            let head = wrap(&assets, &format!("{}: {}", a.label(), a.help()), max_w).len();
            if head + hint > budget {
                over.push(format!("{}: help {head} + {hint} lines", a.id()));
            }
            let capture = wrap(
                &assets,
                &format!(
                    "{}: press the new key or mouse button (with Shift, Ctrl or Alt for a \
                     chord). Esc cancels.",
                    a.label()
                ),
                max_w,
            )
            .len();
            let capture = capture.max(wrap(&assets, &pad_capture_prompt(a), max_w).len());
            // The capture prompt can follow a one-line notice.
            if capture + 1 > budget {
                over.push(format!("{}: capture prompt {capture} lines", a.id()));
            }
        }
        // The key section is on the CONTROLS tab, after its preferences,
        // and lists no fixed key.
        let all = st.clone_for_test();
        let mut full = layout(&assets, &specs, &all, w, 40_000.0).rows;
        full.retain(|r| r.action.is_some() || r.spec.is_some());
        let first_key = full
            .iter()
            .position(|r| r.action.is_some())
            .expect("key rows listed");
        let last_pref = full
            .iter()
            .rposition(|r| r.spec.is_some_and(|i| specs[i].group == KEYS_AFTER))
            .unwrap();
        assert_eq!(first_key, last_pref + 1, "keys follow the preferences");
        assert!(
            full.iter().all(|r| r.action.is_none_or(|a| !a.fixed())),
            "fixed keys are not listed"
        );
        assert!(
            over.is_empty(),
            "the key section overflows:\n{}",
            over.join("\n")
        );
    }

    /// THE ADVANCED SWITCH: off (the default) lists no row of an
    /// advanced group on any tab; on lists every one of them, under a
    /// red-hued heading. The switch itself sits under the panel, on
    /// screen, clear of the help box. Skips without a baked UI bundle.
    #[test]
    fn the_advanced_switch_hides_and_shows_the_advanced_groups() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../baked/assets");
        let Ok(b) = mgc_formats::bundle::Bundle::load(&root.join("mc2-night")) else {
            eprintln!("skip: no baked mc2-night bundle");
            return;
        };
        let Some((idx, px)) = b.ui_sprites.as_ref() else {
            return;
        };
        let assets = UiAssets::build(
            idx.clone(),
            px,
            &b.palette,
            b.blend_lut.as_deref(),
            false,
            b.font.as_ref().map(|(i, p)| (i, p.as_slice())),
            b.web_sprites.as_ref().map(|(i, p)| (i, p.as_slice())),
        );
        let specs = settings::registry();
        assert!(!Config::default().menu.advanced, "off by default");
        let advanced_specs = specs
            .iter()
            .filter(|s| settings::advanced_group(s.group))
            .count();
        assert!(advanced_specs > 0);
        for on in [false, true] {
            let mut st = MenuState::new(&specs);
            st.advanced = on;
            let mut listed = 0;
            for tab in 0..settings::DOMAINS.len() {
                st.set_tab(tab);
                let l = layout(&assets, &specs, &st, 1280.0, 40_000.0);
                for r in &l.rows {
                    if r.spec
                        .is_some_and(|i| settings::advanced_group(specs[i].group))
                    {
                        listed += 1;
                    }
                    if let Some(head) = &r.heading {
                        let adv = ["DEBUG", "PATCHES", "CHEAT", "SIM PARAMETERS"]
                            .contains(&head.as_str());
                        assert_eq!(r.advanced, adv, "{head}: heading ink");
                    }
                }
            }
            assert_eq!(listed, if on { advanced_specs } else { 0 }, "advanced={on}");
        }
        let st = MenuState::new(&specs);
        let l = layout(&assets, &specs, &st, 1280.0, 960.0);
        let r = advanced_rect(&assets, &l);
        assert!(r[1] >= l.panel[1] + l.panel[3], "below the panel");
        assert!(
            r[1] + r[3] <= 960.0 && r[0] >= l.panel[0],
            "on screen, under the panel"
        );
        assert!(matches!(
            hit_test(
                &assets,
                &specs,
                &st,
                1280.0,
                960.0,
                (r[0] + 4.0, r[1] + 4.0)
            ),
            Hit::Advanced
        ));
    }

    #[test]
    fn session_pins_lock_their_rows() {
        let specs = settings::registry();
        let mut st = MenuState::new(&specs);
        let at = |path: &str| specs.iter().position(|s| s.cfg_path == path).unwrap();
        let fog = at("render.preference.fog_distance");
        let volume = at("audio.music_volume");
        assert!(row_live(&st, &specs, fog), "free outside netplay");
        st.pin_session_rules(&specs);
        assert!(!row_live(&st, &specs, fog), "a fairness pin locks");
        assert!(row_live(&st, &specs, volume), "a preference stays live");
        let presets: Vec<_> = specs
            .iter()
            .enumerate()
            .filter_map(|(i, s)| settings::preset_group(s.cfg_path).map(|g| (i, g)))
            .collect();
        assert!(!presets.is_empty());
        for (i, g) in presets {
            let pinned = g.members.iter().any(|m| crate::rules::locked_in_game(m));
            assert_eq!(!row_live(&st, &specs, i), pinned, "{}", g.cfg_path);
        }
    }

    /// The gamepad walk (player design 2026-12-01): the first step only
    /// shows the focus; tabs ↔ rows ↔ the advanced switch; back climbs
    /// one level per press and finally closes the layer; a focused row
    /// stays on screen however far down the walk goes.
    #[test]
    fn the_gamepad_walks_tabs_rows_and_back() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../baked/assets");
        let Ok(b) = mgc_formats::bundle::Bundle::load(&root.join("mc2-night")) else {
            eprintln!("skip: no baked mc2-night bundle");
            return;
        };
        let Some((idx, px)) = b.ui_sprites.as_ref() else {
            return;
        };
        let assets = UiAssets::build(
            idx.clone(),
            px,
            &b.palette,
            b.blend_lut.as_deref(),
            false,
            b.font.as_ref().map(|(i, p)| (i, p.as_slice())),
            b.web_sprites.as_ref().map(|(i, p)| (i, p.as_slice())),
        );
        let specs = settings::registry();
        let mut cfg = Config::default();
        let mut st = MenuState::new(&specs);
        let (w, h) = (1280.0, 960.0);
        let nav = |st: &mut MenuState, cfg: &mut Config, n: Nav| {
            navigate(&assets, cfg, &specs, st, w, h, n)
        };
        assert_eq!(nav(&mut st, &mut cfg, Nav::Down), NavOut::None);
        assert_eq!(
            st.focus,
            Some(Focus::Tabs),
            "the first step shows the focus"
        );
        nav(&mut st, &mut cfg, Nav::Right);
        assert_eq!(st.tab, 1);
        nav(&mut st, &mut cfg, Nav::Left);
        nav(&mut st, &mut cfg, Nav::Left);
        assert_eq!(st.tab, settings::DOMAINS.len() - 1, "tabs wrap");
        // Into the rows, and all the way down to the advanced switch.
        nav(&mut st, &mut cfg, Nav::Press);
        assert!(matches!(st.focus, Some(Focus::Row(_))));
        let mut steps = 0;
        while st.focus != Some(Focus::Advanced) {
            nav(&mut st, &mut cfg, Nav::Down);
            if let Some(Focus::Row(r)) = st.focus {
                let l = layout(&assets, &specs, &st, w, h);
                assert!(
                    l.rows.iter().any(|row| row.li == r),
                    "row {r} scrolled into view"
                );
            }
            steps += 1;
            assert!(steps < 500);
        }
        assert_eq!(nav(&mut st, &mut cfg, Nav::Back), NavOut::None);
        assert_eq!(st.focus, Some(Focus::Tabs));
        assert_eq!(nav(&mut st, &mut cfg, Nav::Back), NavOut::Close);
        assert_eq!(st.focus, None);
        // A focused toggle row flips on press and reports the change.
        st.focus = Some(Focus::Tabs);
        let logical = logical_rows(&specs, &st);
        let toggle = (0..logical.len()).find(|&r| {
            matches!(&logical[r], Logical::Spec(i)
                if matches!(specs[*i].ctl, Ctl::Toggle { .. }) && row_live(&st, &specs, *i))
        });
        if let Some(r) = toggle {
            st.focus = Some(Focus::Row(r));
            let Logical::Spec(i) = logical[r] else {
                unreachable!()
            };
            let before = (specs[i].read)(&cfg).current_text();
            assert_eq!(nav(&mut st, &mut cfg, Nav::Press), NavOut::Changed(i));
            assert_ne!((specs[i].read)(&cfg).current_text(), before);
        }
    }
}
