//! The `.mgcr` gameplay-recording format — reader side.
//!
//! `docs/RECORDING.md` is the normative spec (same-commit lockstep
//! clause applies to this module). A recording is a zstd-compressed
//! stream of JSON lines: line 1 = the header record, every following
//! line one tick record in strictly increasing tick order. Retail
//! recordings carry the raw master-struct image per tick (`state`)
//! plus its decoded observable projection (`obs`); this module
//! re-implements the recorder's decode (`tools/mc_dosbox_recorder.py`)
//! so the projection can be re-derived — and byte-checked — from the
//! raw image, and so the conformance runner can type the full retail
//! closure for import.
//!
//! The obs types here serialize to EXACTLY the recorder's JSON (same
//! keys, same integer/float/null choices): `serde_json::to_value` of a
//! decoded [`Obs`] must equal the stored channel value-for-value. The
//! `mgc-conform check-decode` mode pins that equivalence across the
//! recorded corpus.

use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader};

/// MC1/HW master struct `str_AE400_AE3F0` image size (one retail
/// in-level save `fwrite`, docs/traces/mc1-campaign-save-menu.md).
pub const MC1_STRUCT_SIZE: usize = 232_713;
/// MC2 master struct `D41A0_0` image size (in-memory; the SLEV save
/// writes one more byte).
pub const MC2_STRUCT_SIZE: usize = 224_790;

/// Game family: MC1 and Hidden Worlds share one layout; MC2 differs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Mc1,
    Mc2,
}

// ---------------------------------------------------------------- container

/// The line-1 header record. Permissive on the free-form provenance
/// fields — only the routing fields are typed.
#[derive(Debug, Clone, Deserialize)]
pub struct Header {
    pub format: u32,
    /// "mc1" | "mc1hw" | "mc2".
    pub game: String,
    #[serde(default)]
    pub level: Option<u32>,
    /// "retail" | "port".
    pub source: String,
    pub tick_hz: u32,
    pub channels: Channels,
    /// Retail address half "A" (CARPET.EXE) / "B" (HIDDEN.EXE); absent
    /// on MC2.
    #[serde(default)]
    pub build: Option<String>,
    #[serde(default)]
    pub tool: Option<serde_json::Value>,
    #[serde(default)]
    pub created: Option<String>,
    #[serde(default)]
    pub capture: Option<serde_json::Value>,
    /// Port recordings: the pinned sim-config closure.
    #[serde(default)]
    pub sim: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Channels {
    /// "exact" (port) | "raw" (retail externals) | "none".
    pub input: String,
    pub obs: bool,
    pub state: bool,
    pub hash: bool,
    /// The format-2 terrain channel declaration; absent on v1 takes
    /// (and on v2 takes recorded without terrain).
    #[serde(default)]
    pub terrain: Option<TerrainDecl>,
    /// The take carries an `init` record between the header and the
    /// first tick ([`InitRecord`], [`Recording::init`]).
    #[serde(default)]
    pub init: bool,
}

/// The header's terrain-channel declaration: which guest planes the
/// recorder captures, in blob order, and their shared dimensions.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TerrainDecl {
    /// Plane names in the order they appear in every base/delta blob
    /// (e.g. `["height", "type"]`).
    pub planes: Vec<String>,
    /// `[width, height]`; cell index = the plane's guest-linear byte
    /// offset (`y * width + x` as the game stores it).
    pub dims: (u32, u32),
}

impl TerrainDecl {
    /// Cells per plane.
    pub fn cells(&self) -> usize {
        self.dims.0 as usize * self.dims.1 as usize
    }
}

impl Header {
    pub fn family(&self) -> Result<Family, String> {
        match self.game.as_str() {
            "mc1" | "mc1hw" => Ok(Family::Mc1),
            "mc2" => Ok(Family::Mc2),
            other => Err(format!("unknown game family {other:?}")),
        }
    }

    /// The raw `state.struct_b64` image size this family carries.
    pub fn struct_size(&self) -> Result<usize, String> {
        Ok(match self.family()? {
            Family::Mc1 => MC1_STRUCT_SIZE,
            Family::Mc2 => MC2_STRUCT_SIZE,
        })
    }
}

/// One tick record, container-level view: `obs`/`input` stay untyped
/// JSON here (the strict comparator wants values, not structs); the
/// base64 channels are decoded to bytes.
///
/// `Default` is the empty record (every channel absent) — the seed for
/// hand-built driver stubs in tests, never a decoded row.
#[derive(Debug, Clone, Default)]
pub struct TickRecord {
    pub t: u64,
    /// The obs channel, KEPT AS RAW JSON TEXT. Every consumer
    /// deserializes it straight into a typed `ObsMc1`/`ObsMc2` (or, in
    /// `check-decode`, into a `Value` for the strict comparator), and
    /// materialising a ~200 KB `Value` tree per tick — a `BTreeMap` of
    /// heap `String` keys per object, built, deep-cloned into here and
    /// dropped again — was the single largest cost in the runner.
    /// `serde_json::from_str(rec.obs.get())` accepts exactly the same
    /// JSON the `Value` round-trip did.
    pub obs: Option<Box<serde_json::value::RawValue>>,
    /// The raw master-struct image (`state.struct_b64`).
    pub state: Option<Vec<u8>>,
    /// MC1/HW external input registers (`state.ext`), raw bytes.
    pub ext: Option<Ext>,
    pub input: Option<serde_json::Value>,
    /// The format-2 terrain channel (absent = empty delta).
    pub terrain: Option<TerrainBlock>,
    pub wallclock: Option<u64>,
    /// The golden state-hash channel (port recordings): the hex
    /// string parsed to the u64 it carries. Describes tick `t`'s
    /// PRE-input state (the phase convention, docs/RECORDING.md).
    pub hash: Option<u64>,
    /// Port-side live-option events (port recordings): options the
    /// player applied from the running app between the previous row
    /// and this row's hash point — `{"invincible": true}` and kin.
    /// These are PORT constructs applied through the port's own
    /// setters; they are NOT the retail cheat lane (`input.cheat`),
    /// whose opcodes replay retail's semantics. A replayer must apply
    /// them BEFORE grading this row's hash, and must REFUSE a key it
    /// does not implement — the take's course depends on it.
    pub set: Option<serde_json::Map<String, serde_json::Value>>,
    /// The u16 terrain-painting LCG (MC1 `pseudoRand_12C1E0`, MC2
    /// `rand2_17B4E0`), read with the terrain planes inside the capture
    /// window. Retail takes recorded from 2026-09-27 on.
    pub terrain_rand: Option<u16>,
}

/// THE INIT RECORD (docs/RECORDING.md "The init record"): the world as
/// level initialisation left it, BEFORE frame 1 — taken by the recorder
/// inside the tick-patched exe's init park, between the header and the
/// first tick. The tick channels ride in [`InitRecord::tick`] (its `t`
/// is meaningless, 0); `terrain` is the FULL plane image in the header's
/// plane order, deliberately outside the base/delta chain.
#[derive(Debug, Clone, Default)]
pub struct InitRecord {
    /// The stub counter the park held at (0 on a fresh process).
    pub counter: u64,
    pub tick: TickRecord,
    pub terrain: Option<Vec<u8>>,
    /// MC2 `building_F2CD0x` (4802 B), the V03 save's last SMAP part.
    pub building_f2cd0: Option<Vec<u8>>,
}

impl InitRecord {
    /// Is this line an init record? (The recorder writes `type` first.)
    fn is_init_line(line: &str) -> bool {
        line.starts_with("{\"type\":\"init\"")
    }

    fn from_line(line: &str, line_no: u64) -> Result<InitRecord, String> {
        #[derive(Deserialize)]
        struct RawInit<'a> {
            #[serde(default)]
            counter: Option<u64>,
            #[serde(borrow, default)]
            terrain_b64: Option<std::borrow::Cow<'a, str>>,
            #[serde(borrow, default)]
            building_f2cd0_b64: Option<std::borrow::Cow<'a, str>>,
        }
        let err = |e: serde_json::Error| format!("line {line_no}: init record: {e}");
        let ri: RawInit = serde_json::from_str(line).map_err(err)?;
        let row: RawRow = serde_json::from_str(line).map_err(err)?;
        Ok(InitRecord {
            counter: ri.counter.unwrap_or(0),
            tick: TickRecord::from_row(row, 0)?,
            terrain: b64_str("terrain_b64", ri.terrain_b64)?,
            building_f2cd0: b64_str("building_f2cd0_b64", ri.building_f2cd0_b64)?,
        })
    }
}

/// The static-frame input registers (same ±1-tick attribution caveat as
/// the `input` channel — see RECORDING.md). MC1/HW fill the first four;
/// MC2 takes recorded from 2026-07-30 on also carry [`Ext::latch`] and
/// [`Ext::press`].
#[derive(Debug, Clone, Default)]
pub struct Ext {
    /// 128 pressed-scancode cells (0 = up).
    pub keys: Option<Vec<u8>>,
    /// LIVE mouse cursor {i16 x, i16 y} (MC2 `x_WORD_E3760`). This — not
    /// [`Ext::press`] — is the aim/attitude source: retail's poll copies
    /// it to `x_DWORD_1805B0` and `ComputeMousePlayerMovement_17060`
    /// (PI:2100-41) turns it into the input frame's roll/pitch.
    pub cursor: Option<(i16, i16)>,
    /// Held mouse buttons (nonzero i16 = held).
    pub lbtn: Option<i16>,
    pub rbtn: Option<i16>,
    /// MC2 press LATCHES `(x_WORD_180746 left, x_WORD_180744 right)` —
    /// set by the ISR on the press edge, cleared when the poll consumes
    /// them. The decoded twin of the `input.mouse_clicks` booleans;
    /// `verify_mc2::align_cmd_mc2` is the law that reads them.
    pub latch: Option<(i16, i16)>,
    /// MC2 cursor-AT-PRESS `(x_WORD_E375C, x_WORD_E375E)` — the ISR
    /// snapshots the cursor on each press edge (EF:51478-97) and nothing
    /// clears it.
    ///
    /// ⚠ **NOT the cast's aim** (the recorder field map's old gloss).
    /// The poll copies it to `unk_18058C.x_DWORD_1805B8/1805BC`
    /// (EF:49664-65/49703-04/49750-51/50423-24) and its ONLY consumer is
    /// `sub_1A7A0_fly_asistant` (PI:1988-2013), the fly-assistant
    /// idle-recentre watchdog: 0x30 frames with the in-struct mouse
    /// unmoved and no pending action → `HandleButtonClick_191B0(39, 0)`.
    /// The cast gate `sub_5F660` (EF:60874) takes no aim argument at
    /// all — direction comes off the caster entity's own pose.
    pub press: Option<(i16, i16)>,
}

fn b64_field(v: &serde_json::Value, key: &str) -> Result<Option<Vec<u8>>, String> {
    use base64::Engine as _;
    match v.get(key) {
        None => Ok(None),
        Some(s) => {
            let s = s.as_str().ok_or_else(|| format!("{key}: not a string"))?;
            base64::engine::general_purpose::STANDARD
                .decode(s)
                .map(Some)
                .map_err(|e| format!("{key}: bad base64: {e}"))
        }
    }
}

/// The tick line, parsed at the container level ONLY: the bulk
/// channels stay as borrowed text (`obs`) or a borrowed base64 body
/// (`state`, `terrain`) instead of being materialised as
/// `serde_json::Value` trees. The small provenance channels stay
/// `Value` so their permissive readers below keep their exact
/// accept/ignore behaviour.
#[derive(Deserialize)]
struct RawRow<'a> {
    #[serde(default)]
    t: Option<serde_json::Value>,
    #[serde(borrow, default)]
    obs: Option<&'a serde_json::value::RawValue>,
    #[serde(borrow, default)]
    state: Option<RawState<'a>>,
    #[serde(default)]
    input: Option<serde_json::Value>,
    #[serde(borrow, default)]
    terrain: Option<RawTerrain<'a>>,
    #[serde(default)]
    wallclock: Option<serde_json::Value>,
    #[serde(default)]
    hash: Option<serde_json::Value>,
    #[serde(default)]
    set: Option<serde_json::Value>,
    #[serde(default)]
    terrain_rand: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct RawState<'a> {
    #[serde(borrow, default)]
    struct_b64: Option<std::borrow::Cow<'a, str>>,
    #[serde(borrow, default)]
    ext: Option<RawExt<'a>>,
}

#[derive(Deserialize)]
struct RawExt<'a> {
    #[serde(borrow, default)]
    keys_b64: Option<std::borrow::Cow<'a, str>>,
    #[serde(borrow, default)]
    cursor_b64: Option<std::borrow::Cow<'a, str>>,
    #[serde(borrow, default)]
    lbtn_b64: Option<std::borrow::Cow<'a, str>>,
    #[serde(borrow, default)]
    rbtn_b64: Option<std::borrow::Cow<'a, str>>,
    #[serde(borrow, default)]
    latch_b64: Option<std::borrow::Cow<'a, str>>,
    #[serde(borrow, default)]
    press_b64: Option<std::borrow::Cow<'a, str>>,
}

#[derive(Deserialize)]
struct RawTerrain<'a> {
    #[serde(borrow, default)]
    base_b64: Option<std::borrow::Cow<'a, str>>,
    #[serde(borrow, default)]
    delta_b64: Option<std::borrow::Cow<'a, str>>,
}

fn b64_str(key: &str, s: Option<std::borrow::Cow<'_, str>>) -> Result<Option<Vec<u8>>, String> {
    use base64::Engine as _;
    match s {
        None => Ok(None),
        Some(s) => base64::engine::general_purpose::STANDARD
            .decode(s.as_ref())
            .map(Some)
            .map_err(|e| format!("{key}: bad base64: {e}")),
    }
}

impl TickRecord {
    /// The streaming path: one tick line, parsed straight into the
    /// record. Field-for-field the same readers as [`Self::from_value`]
    /// — only the container walk differs.
    fn from_line(line: &str, line_no: u64) -> Result<TickRecord, String> {
        let row: RawRow = serde_json::from_str(line).map_err(|e| format!("line {line_no}: {e}"))?;
        let t = row
            .t
            .as_ref()
            .and_then(|t| t.as_u64())
            .ok_or("tick record without a numeric \"t\"")?;
        Self::from_row(row, t)
    }

    /// The channels of a parsed row (tick or init record) at tick `t`.
    fn from_row(row: RawRow<'_>, t: u64) -> Result<TickRecord, String> {
        let (state, ext) = match row.state {
            None => (None, None),
            Some(st) => {
                let image = b64_str("struct_b64", st.struct_b64)?;
                let ext = match st.ext {
                    None => None,
                    Some(e) => {
                        let pair = |b: Option<Vec<u8>>| {
                            b.filter(|b| b.len() >= 4).map(|b| {
                                (
                                    i16::from_le_bytes([b[0], b[1]]),
                                    i16::from_le_bytes([b[2], b[3]]),
                                )
                            })
                        };
                        let btn = |b: Option<Vec<u8>>| b.map(|b| i16::from_le_bytes([b[0], b[1]]));
                        Some(Ext {
                            keys: b64_str("keys_b64", e.keys_b64)?,
                            cursor: pair(b64_str("cursor_b64", e.cursor_b64)?),
                            lbtn: btn(b64_str("lbtn_b64", e.lbtn_b64)?),
                            rbtn: btn(b64_str("rbtn_b64", e.rbtn_b64)?),
                            latch: pair(b64_str("latch_b64", e.latch_b64)?),
                            press: pair(b64_str("press_b64", e.press_b64)?),
                        })
                    }
                };
                (image, ext)
            }
        };
        let terrain = match row.terrain {
            None => None,
            Some(tv) => Some(TerrainBlock {
                base: b64_str("base_b64", tv.base_b64)?,
                delta: b64_str("delta_b64", tv.delta_b64)?,
            }),
        };
        Ok(TickRecord {
            t,
            obs: row.obs.map(ToOwned::to_owned),
            state,
            ext,
            input: row.input,
            terrain,
            wallclock: row.wallclock.as_ref().and_then(|w| w.as_u64()),
            hash: row
                .hash
                .as_ref()
                .and_then(|h| h.as_str())
                .and_then(|h| u64::from_str_radix(h, 16).ok()),
            set: row.set.as_ref().and_then(|s| s.as_object()).cloned(),
            terrain_rand: row
                .terrain_rand
                .as_ref()
                .and_then(|v| v.as_u64())
                .and_then(|v| u16::try_from(v).ok()),
        })
    }

    pub fn from_value(v: &serde_json::Value) -> Result<TickRecord, String> {
        let t = v
            .get("t")
            .and_then(|t| t.as_u64())
            .ok_or("tick record without a numeric \"t\"")?;
        let (state, ext) = match v.get("state") {
            None => (None, None),
            Some(st) => {
                let image = b64_field(st, "struct_b64")?;
                let ext = match st.get("ext") {
                    None => None,
                    Some(e) => {
                        // Every one of these lanes is a 4-byte pair of
                        // little-endian i16s (`latch_b64` is the two
                        // one-word latch registers concatenated).
                        let pair = |b: Option<Vec<u8>>| {
                            b.filter(|b| b.len() >= 4).map(|b| {
                                (
                                    i16::from_le_bytes([b[0], b[1]]),
                                    i16::from_le_bytes([b[2], b[3]]),
                                )
                            })
                        };
                        let btn = |b: Option<Vec<u8>>| b.map(|b| i16::from_le_bytes([b[0], b[1]]));
                        Some(Ext {
                            keys: b64_field(e, "keys_b64")?,
                            cursor: pair(b64_field(e, "cursor_b64")?),
                            lbtn: btn(b64_field(e, "lbtn_b64")?),
                            rbtn: btn(b64_field(e, "rbtn_b64")?),
                            latch: pair(b64_field(e, "latch_b64")?),
                            press: pair(b64_field(e, "press_b64")?),
                        })
                    }
                };
                (image, ext)
            }
        };
        let terrain = match v.get("terrain") {
            None => None,
            Some(tv) => Some(TerrainBlock {
                base: b64_field(tv, "base_b64")?,
                delta: b64_field(tv, "delta_b64")?,
            }),
        };
        Ok(TickRecord {
            t,
            obs: match v.get("obs") {
                None => None,
                Some(o) => {
                    Some(serde_json::value::to_raw_value(o).map_err(|e| format!("obs: {e}"))?)
                }
            },
            state,
            ext,
            input: v.get("input").cloned(),
            terrain,
            wallclock: v.get("wallclock").and_then(|w| w.as_u64()),
            hash: v
                .get("hash")
                .and_then(|h| h.as_str())
                .and_then(|h| u64::from_str_radix(h, 16).ok()),
            set: v.get("set").and_then(|s| s.as_object()).cloned(),
            terrain_rand: v
                .get("terrain_rand")
                .and_then(|v| v.as_u64())
                .and_then(|v| u16::try_from(v).ok()),
        })
    }
}

/// A `.mgcr` (zstd) or plain `.jsonl` recording, opened for streaming.
/// Compression is sniffed from the zstd magic, not the extension.
pub struct Recording {
    pub header: Header,
    /// The header record VERBATIM as JSON — every provenance field the
    /// typed [`Header`] leaves untyped, for a writer that derives a new
    /// recording from this one (`mgc-conform slice`).
    pub header_json: serde_json::Value,
    /// The take's [`InitRecord`], read by [`Recording::open`] so no tick
    /// reader ever sees it. `None` on takes without one.
    pub init: Option<InitRecord>,
    reader: Box<dyn BufRead>,
    /// The current line, reused across rows. A tick line is ~0.5 MB of
    /// JSON, so `BufRead::lines()`'s fresh `String` per row was a
    /// half-megabyte allocate/copy/free on every tick of every scan.
    line: String,
    /// `line` holds a row [`Self::skip_to`] read but did not consume:
    /// the next `next_line` hands it out instead of reading.
    pending: bool,
    pub line_no: u64,
}

/// The tick number off the recorder's line PREFIX — `{"t":N,` (or
/// `{"t":N}`), the shape every recorder writes `t` first in and the
/// shape `recordings/cut_mgcr.py` already relies on. `None` for any
/// other shape, and the caller then parses the line in full: the
/// prefix read only ever SELECTS a line, it never stands in for the
/// parser (docs/PERF-CONFORM.md "SELECT, not EXTRACT").
fn line_tick(line: &str) -> Option<u64> {
    let rest = line.strip_prefix("{\"t\":")?;
    let end = rest.find(|c: char| !c.is_ascii_digit())?;
    if end == 0 || !matches!(rest.as_bytes()[end], b',' | b'}') {
        return None;
    }
    rest[..end].parse().ok()
}

/// The terrain channel alone, for a line the skip path must fold but
/// will not otherwise decode.
#[derive(Deserialize)]
struct RawTerrainRow<'a> {
    #[serde(borrow, default)]
    terrain: Option<RawTerrain<'a>>,
}

impl Recording {
    pub fn open(path: &std::path::Path) -> Result<Recording, String> {
        let mut f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut magic = [0u8; 4];
        let got = {
            use std::io::Read as _;
            let n = f.read(&mut magic).map_err(|e| e.to_string())?;
            use std::io::Seek as _;
            f.seek(std::io::SeekFrom::Start(0))
                .map_err(|e| e.to_string())?;
            n
        };
        let zstd_magic = got == 4 && magic == [0x28, 0xB5, 0x2F, 0xFD];
        let reader: Box<dyn BufRead> = if zstd_magic {
            let dec: zstd::stream::read::Decoder<'_, BufReader<std::fs::File>> =
                zstd::stream::read::Decoder::new(f).map_err(|e| e.to_string())?;
            Box::new(BufReader::new(dec))
        } else {
            Box::new(BufReader::new(f))
        };
        let mut reader = reader;
        let mut first = String::new();
        if reader.read_line(&mut first).map_err(|e| e.to_string())? == 0 {
            return Err("empty recording".to_string());
        }
        let header: Header =
            serde_json::from_str(&first).map_err(|e| format!("header parse: {e}"))?;
        if !(1..=2).contains(&header.format) {
            return Err(format!("unsupported .mgcr format {}", header.format));
        }
        let header_json: serde_json::Value =
            serde_json::from_str(&first).map_err(|e| format!("header parse: {e}"))?;
        let mut rec = Recording {
            header,
            header_json,
            init: None,
            reader,
            line: String::new(),
            pending: false,
            line_no: 1,
        };
        // The init record, when present, sits between the header and the
        // first tick: take it here, and hand any other line back to the
        // tick readers untouched.
        if let Some(r) = rec.next_line() {
            r?;
            if InitRecord::is_init_line(&rec.line) {
                rec.init = Some(InitRecord::from_line(&rec.line, rec.line_no)?);
            } else {
                rec.pending = true;
            }
        }
        Ok(rec)
    }

    /// Read the next non-empty line into the reusable buffer. `None`
    /// at end of stream; the line is left in `self.line`.
    fn next_line(&mut self) -> Option<Result<(), String>> {
        if self.pending {
            self.pending = false;
            return Some(Ok(()));
        }
        loop {
            self.line.clear();
            match self.reader.read_line(&mut self.line) {
                Ok(0) => return None,
                Ok(_) => {}
                Err(e) => return Some(Err(e.to_string())),
            }
            self.line_no += 1;
            if !self.line.trim().is_empty() {
                return Some(Ok(()));
            }
        }
    }

    /// Next tick record as raw JSON, or None at end of stream.
    pub fn next_value(&mut self) -> Option<Result<serde_json::Value, String>> {
        if let Err(e) = self.next_line()? {
            return Some(Err(e));
        }
        Some(serde_json::from_str(&self.line).map_err(|e| format!("line {}: {e}", self.line_no)))
    }

    /// The next row's raw master-struct image (`state.struct_b64`),
    /// decoded into `out` — with every other channel STRUCTURALLY
    /// SKIPPED instead of materialised.
    ///
    /// The obs channel is ~200 KB of JSON per row and building it into
    /// a `serde_json::Value` (a `BTreeMap` of `String` keys per object,
    /// then dropped again) is the single most expensive thing a scan
    /// can do. A scanner that only wants the state image — the MC2
    /// replay witness below — pays serde's token skipper instead, which
    /// walks the same bytes with no allocation. Same JSON grammar, same
    /// accept/reject set; only the materialisation is skipped.
    ///
    /// `Ok(false)` = the row carries no state channel (the caller's
    /// `continue`); `Ok(true)` = `out` holds the image.
    fn next_state_image(&mut self, out: &mut Vec<u8>) -> Option<Result<bool, String>> {
        use base64::Engine as _;
        #[derive(Deserialize)]
        struct StateOnly<'a> {
            #[serde(borrow, default)]
            struct_b64: Option<std::borrow::Cow<'a, str>>,
        }
        #[derive(Deserialize)]
        struct RowStateOnly<'a> {
            #[serde(borrow, default)]
            state: Option<StateOnly<'a>>,
        }
        if let Err(e) = self.next_line()? {
            return Some(Err(e));
        }
        let row: RowStateOnly = match serde_json::from_str(&self.line) {
            Ok(r) => r,
            Err(e) => return Some(Err(format!("line {}: {e}", self.line_no))),
        };
        let Some(b64) = row.state.and_then(|s| s.struct_b64) else {
            return Some(Ok(false));
        };
        out.clear();
        match base64::engine::general_purpose::STANDARD.decode_vec(b64.as_ref(), out) {
            Ok(()) => Some(Ok(true)),
            Err(e) => Some(Err(format!("struct_b64: bad base64: {e}"))),
        }
    }

    /// Next tick record, typed at the container level.
    pub fn next_tick(&mut self) -> Option<Result<TickRecord, String>> {
        if let Err(e) = self.next_line()? {
            return Some(Err(e));
        }
        Some(TickRecord::from_line(&self.line, self.line_no))
    }

    /// Advance the stream to the first record with tick >= `t` WITHOUT
    /// decoding the records passed over. The next `next_tick` /
    /// `next_raw` returns that record; `Ok(false)` = the stream ended
    /// first.
    ///
    /// THE COST THIS REMOVES (docs/PERF-CONFORM.md): a targeted read —
    /// `dump-state <t>`, `replay --start <t>`, the slice cutter — used
    /// to parse and base64-decode every one of the ~450 KB rows before
    /// `t` only to look at its tick number; on mc2l22 that is 50 of the
    /// 70 seconds `dump-state 54000` took. Here each skipped row costs
    /// the zstd inflate plus one prefix read.
    ///
    /// SELECT, NEVER EXTRACT. Two decisions are made off the raw bytes
    /// and both only decide whether serde sees the line: the tick comes
    /// off the recorder's `{"t":N,` prefix ([`line_tick`]), and a line
    /// that fails that shape is parsed in full instead; the terrain
    /// channel — which MUST keep folding through skipped rows, because
    /// the measured planes at `t` are the sum of every delta before it
    /// — is detected with a substring search for `terrain` (a superset:
    /// a false hit costs one parse, a miss is impossible for a key the
    /// recorder writes verbatim) and then decoded by the same serde
    /// path every other reader uses. No value is ever read by pattern.
    pub fn skip_to(&mut self, t: u64, mut timg: Option<&mut TerrainImage>) -> Result<bool, String> {
        let finder = memchr::memmem::Finder::new(b"terrain");
        loop {
            match self.next_line() {
                None => return Ok(false),
                Some(Err(e)) => return Err(e),
                Some(Ok(())) => {}
            }
            let Some(lt) = line_tick(&self.line) else {
                // Not the recorder's prefix shape: the full parser is
                // the authority on what this line is.
                let rec = TickRecord::from_line(&self.line, self.line_no)?;
                if rec.t >= t {
                    self.pending = true;
                    return Ok(true);
                }
                if let (Some(img), Some(block)) = (timg.as_deref_mut(), rec.terrain.as_ref()) {
                    img.dump_delta(block, rec.t);
                    img.apply(block)
                        .map_err(|e| format!("t={}: terrain: {e}", rec.t))?;
                }
                continue;
            };
            if lt >= t {
                self.pending = true;
                return Ok(true);
            }
            let Some(img) = timg.as_deref_mut() else {
                continue;
            };
            if finder.find(self.line.as_bytes()).is_none() {
                continue;
            }
            let row: RawTerrainRow = serde_json::from_str(&self.line)
                .map_err(|e| format!("line {}: {e}", self.line_no))?;
            if let Some(tv) = row.terrain {
                let block = TerrainBlock {
                    base: b64_str("base_b64", tv.base_b64)?,
                    delta: b64_str("delta_b64", tv.delta_b64)?,
                };
                img.dump_delta(&block, lt);
                img.apply(&block)
                    .map_err(|e| format!("t={lt}: terrain: {e}"))?;
            }
        }
    }

    /// Next tick line RAW: its tick (off the prefix, or the full parse
    /// when the prefix is not the recorder's) and the line text without
    /// its newline. The slice writer's path — records are copied byte
    /// for byte, never re-serialised.
    pub fn next_raw(&mut self) -> Option<Result<(u64, &str), String>> {
        if let Err(e) = self.next_line()? {
            return Some(Err(e));
        }
        let line = self.line.trim_end_matches(['\n', '\r']);
        let t = match line_tick(line) {
            Some(t) => t,
            None => match TickRecord::from_line(line, self.line_no) {
                Ok(r) => r.t,
                Err(e) => return Some(Err(e)),
            },
        };
        Some(Ok((t, line)))
    }

    /// The game turn a WHOLE take's record 0 sits at (header
    /// `capture.lead_in.first_turn`, written by the retake driver), else
    /// `None`. A whole take opens at the level's first frame — turn 1 —
    /// where no record has yet run and the continuity bytes hold no
    /// settle phase to read.
    pub fn lead_in_first_turn(&self) -> Option<u64> {
        self.header_json
            .get("capture")?
            .get("lead_in")?
            .get("first_turn")?
            .as_u64()
    }

    /// Whether the take DECLARES the volcano-guarded binary (header
    /// `capture.exe.volcano_guard`, written by the retake rig; see
    /// docs/RECORDING.md). A take that does not say is not guarded.
    pub fn volcano_guarded(&self) -> bool {
        self.header_json
            .get("capture")
            .and_then(|c| c.get("exe"))
            .and_then(|e| e.get("volcano_guard"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }

    /// `"SLICE of <file> t=<from>..<to>"` when this recording was cut
    /// by `mgc-conform slice` (header `capture.slice`), else `None`.
    /// Every instrument that SEEDS from the first record prints it: a
    /// slice cannot show a divergence born before its first tick.
    pub fn slice_provenance(&self) -> Option<String> {
        let s = self.header_json.get("capture")?.get("slice")?;
        let file = s.get("file").and_then(|f| f.as_str()).unwrap_or("?");
        let from = s.get("from").and_then(|f| f.as_u64());
        let to = s.get("to").and_then(|f| f.as_u64());
        Some(format!(
            "SLICE of {file} t={}..{}",
            from.map(|f| f.to_string()).unwrap_or_else(|| "?".into()),
            to.map(|t| t.to_string()).unwrap_or_else(|| "END".into()),
        ))
    }
}

// ------------------------------------------------------------- byte readers

fn u8_(d: &[u8], o: usize) -> u8 {
    d[o]
}
fn i8_(d: &[u8], o: usize) -> i8 {
    d[o] as i8
}
fn u16_(d: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([d[o], d[o + 1]])
}
fn i16_(d: &[u8], o: usize) -> i16 {
    i16::from_le_bytes([d[o], d[o + 1]])
}
fn u32_(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]])
}
fn i32_(d: &[u8], o: usize) -> i32 {
    i32::from_le_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]])
}

// -------------------------------------------------------- obs schema: MC1/HW

/// MC1/HW struct geometry (`str_AE400_AE3F0`; offsets are the
/// recorder's `LAYOUT_MC1`, themselves the Basic.h field names).
mod m1 {
    pub const RNG: usize = 4;
    pub const LOCAL_PLAYER: usize = 8; // +2 = player count
    pub const WIZARDS: usize = 13_323;
    pub const WIZARD_STRIDE: usize = 2_049;
    pub const WIZARD_COUNT: usize = 8;
    pub const WIZ_PLAYINDEX: usize = 10;
    /// `var_u8_13332_9` (+9) — the AI-driven byte (`sub_46480` :55605).
    pub const WIZ_AI_FLAG: usize = 9;
    /// `messages_13351_28[]` — the wizard's 8 on-screen message slots
    /// (`Type_str_28`, 68 bytes: 64-byte text, `periods_13415` u16 at
    /// +64, `drawType_13417` u16 at +66). ⚠ Retail addresses these
    /// DOUBLE-indexed — `str_13323[local].messages[acting]` — so a
    /// player's own message lands in the slot of its own index; the
    /// decoder reads wizard `i`'s slot `i` accordingly.
    pub const WIZ_MSGS: usize = 28;
    pub const MSG_STRIDE: usize = 68;
    pub const MSG_TEXT_LEN: usize = 64;
    pub const MSG_TICKS: usize = 64;
    pub const T160: usize = 1_103; // Type_160 within the wizard record
    pub const T160_HAND_L: usize = 940;
    pub const T160_HAND_R: usize = 944;
    pub const CTRL: usize = 29_715;
    pub const CTRL_STRIDE: usize = 10;
    pub const CTRL_COUNT: usize = 8;
    pub const POOL: usize = 29_795;
    pub const ENT_STRIDE: usize = 164;
    pub const ENT_COUNT: usize = 1_000;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ObsMc1 {
    pub rng: u32,
    pub n_active: u32,
    pub local_player: u16,
    pub player_count: u16,
    pub wizards: Vec<WizardMc1>,
    pub control: Vec<ControlMc1>,
    pub player: Option<PlayerJoinMc1>,
    pub entities: Vec<EntObsMc1>,
}

/// One active MC1 pool entity, the recorder's projection (slot 0 and
/// class-0 slots are never emitted).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EntObsMc1 {
    pub slot: u16,
    pub class: u8,
    pub model: u8,
    pub sclass: u8,
    pub smodel: u8,
    pub flags: u32,
    pub id: u16,
    pub life: i32,
    pub max_life: u32,
    /// 8.8 fixed → exact float (tile units).
    pub x: f64,
    pub y: f64,
    pub z: i16,
    /// Applied yaw, 11-bit engine angle.
    pub heading: u16,
    pub pitch: u16,
    pub target_yaw: u16,
    pub speed: i16,
    pub mana: u32,
    pub mana_max: u32,
    pub chase: u16,
    /// Raw guest pointer to the owner wizard's Type_160.
    pub owner_ptr: u32,
    pub tick_byte: u8,
    pub rand: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WizardMc1 {
    pub index: u16,
    pub play_index: u16,
    pub hand_left: Option<u16>,
    pub hand_right: Option<u16>,
    pub castle: u16,
    pub flight: FlightMc1,
}

/// Persistent flight/steering accumulators (survive the tick, unlike
/// the consumed control slot).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlightMc1 {
    pub cmd_speed: i16,
    pub strafe: i16,
    pub roll_acc: u16,
    pub pitch_acc: u16,
}

/// The 10-byte per-player control command (reads all-zero at a
/// between-tick snapshot — consumed mid-tick).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ControlMc1 {
    pub player: u16,
    pub opcode: u8,
    pub param1: u8,
    pub param2: u8,
    pub aim_yaw: i8,
    pub aim_pitch: i8,
    pub move_fire: u8,
    pub thrust: bool,
    pub decel: bool,
    pub strafe_left: bool,
    pub strafe_right: bool,
    pub fire_left: bool,
    pub fire_right: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayerJoinMc1 {
    pub carpet_slot: u16,
    pub life: i32,
    pub max_life: u32,
    pub mana: u32,
    pub mana_max: u32,
    pub x: f64,
    pub y: f64,
    pub z: i16,
    pub heading: u16,
    pub pitch: u16,
    pub speed: i16,
    pub hand_left: Option<u16>,
    pub hand_right: Option<u16>,
    pub castle: u16,
    pub flight: FlightMc1,
    pub control: Option<ControlMc1>,
}

fn hand_mc1(v: u16) -> Option<u16> {
    if v == 0xFFFF || v == 0xFF {
        None
    } else {
        Some(v)
    }
}

fn ent_obs_mc1(d: &[u8], slot: u16) -> EntObsMc1 {
    let o = m1::POOL + slot as usize * m1::ENT_STRIDE;
    EntObsMc1 {
        slot,
        class: u8_(d, o + 64),
        model: u8_(d, o + 65),
        sclass: u8_(d, o + 66),
        smodel: u8_(d, o + 67),
        flags: u32_(d, o + 16),
        id: u16_(d, o + 24),
        life: i32_(d, o + 12),
        max_life: u32_(d, o + 8),
        x: u16_(d, o + 72) as f64 / 256.0,
        y: u16_(d, o + 74) as f64 / 256.0,
        z: i16_(d, o + 76),
        heading: u16_(d, o + 30),
        pitch: u16_(d, o + 32),
        target_yaw: u16_(d, o + 34),
        speed: i16_(d, o + 126),
        mana: u32_(d, o + 140),
        mana_max: u32_(d, o + 136),
        chase: u16_(d, o + 146),
        owner_ptr: u32_(d, o + 160),
        tick_byte: u8_(d, o + 63),
        rand: u32_(d, o + 4),
    }
}

fn wizard_mc1(d: &[u8], i: u16) -> WizardMc1 {
    let w = m1::WIZARDS + i as usize * m1::WIZARD_STRIDE;
    let t = w + m1::T160;
    WizardMc1 {
        index: i,
        play_index: u16_(d, w + m1::WIZ_PLAYINDEX),
        hand_left: hand_mc1(u16_(d, t + m1::T160_HAND_L)),
        hand_right: hand_mc1(u16_(d, t + m1::T160_HAND_R)),
        castle: u16_(d, t + 50),
        flight: FlightMc1 {
            cmd_speed: i16_(d, t + 12),
            strafe: i16_(d, t + 16),
            roll_acc: u16_(d, t + 327),
            pitch_acc: u16_(d, t + 329),
        },
    }
}

fn control_mc1(d: &[u8], player: u16) -> ControlMc1 {
    let o = m1::CTRL + player as usize * m1::CTRL_STRIDE;
    let mv = u8_(d, o + 5);
    ControlMc1 {
        player,
        opcode: u8_(d, o),
        param1: u8_(d, o + 1),
        param2: u8_(d, o + 2),
        aim_yaw: i8_(d, o + 3),
        aim_pitch: i8_(d, o + 4),
        move_fire: mv,
        thrust: mv & 1 != 0,
        decel: mv & 2 != 0,
        strafe_left: mv & 4 != 0,
        strafe_right: mv & 8 != 0,
        fire_left: mv & 16 != 0,
        fire_right: mv & 32 != 0,
    }
}

/// Decode the MC1/HW obs projection from a raw struct image — the
/// recorder's `decode_snapshot`, key for key.
pub fn decode_obs_mc1(d: &[u8]) -> ObsMc1 {
    let local = u16_(d, m1::LOCAL_PLAYER);
    let pcount = u16_(d, m1::LOCAL_PLAYER + 2);
    let entities: Vec<EntObsMc1> = (1..m1::ENT_COUNT as u16)
        .filter(|&s| d[m1::POOL + s as usize * m1::ENT_STRIDE + 64] != 0)
        .map(|s| ent_obs_mc1(d, s))
        .collect();
    let wizards: Vec<WizardMc1> = (0..m1::WIZARD_COUNT as u16)
        .map(|i| wizard_mc1(d, i))
        .collect();
    let control: Vec<ControlMc1> = (0..m1::CTRL_COUNT as u16)
        .map(|p| control_mc1(d, p))
        .collect();
    let player = wizards.get(local as usize).and_then(|w| {
        let carpet = entities.iter().find(|e| e.slot == w.play_index)?;
        Some(PlayerJoinMc1 {
            carpet_slot: w.play_index,
            life: carpet.life,
            max_life: carpet.max_life,
            mana: carpet.mana,
            mana_max: carpet.mana_max,
            x: carpet.x,
            y: carpet.y,
            z: carpet.z,
            heading: carpet.heading,
            pitch: carpet.pitch,
            speed: carpet.speed,
            hand_left: w.hand_left,
            hand_right: w.hand_right,
            castle: w.castle,
            flight: w.flight.clone(),
            control: control.get(local as usize).cloned(),
        })
    });
    ObsMc1 {
        rng: u32_(d, m1::RNG),
        n_active: entities.len() as u32,
        local_player: local,
        player_count: pcount,
        wizards,
        control,
        player,
        entities,
    }
}

// --------------------------------------------------------- obs schema: MC2

/// MC2 struct geometry (`D41A0_0`; the recorder's `LAYOUT_MC2`, from
/// the remc2 `LevelStructs.h` pass — see the mc2 recorder field map).
mod m2 {
    pub const RNG: usize = 8;
    pub const LOCAL_PLAYER: usize = 0xC; // +2 = player count
    pub const PLAYERS: usize = 0x2BDE;
    pub const PLAYER_STRIDE: usize = 2_124;
    pub const PP_ISAI: usize = 0x9;
    pub const PP_PLAYINDEX: usize = 0xA;
    pub const PP_TURN: usize = 0x12;
    pub const PP_NAME: usize = 0x39F;
    /// `CurrentNotificationText_0x01c` — the on-screen message text,
    /// and its lifetime counter `word_0x04d` (reset to 100 by
    /// `ShowMessage_52D70`, GameUI.cpp:4638; 200 for a level-up, 20
    /// for the change-spell toast) which ticks DOWN every frame.
    pub const PP_NOTIFY_TEXT: usize = 0x1C;
    pub const PP_NOTIFY_TEXT_LEN: usize = 48;
    pub const PP_NOTIFY_TICKS: usize = 0x4D;
    /// WRONG LANE, kept for recorder lockstep: the real
    /// `CastleEntityIndex_0x3A_58` sits at `PP_FLIGHT + 58` = 1056
    /// (verified on mc2l4 — +1056 tracks the live (3,2) slots 297/304
    /// and follows raze/rebuild, +1080 is dead 0 on every player of
    /// every sampled tick of every take). The recorder captures this
    /// same offset, so the stored `obs.players[].castle` is a constant
    /// 0 and `verify_mc2` PINS the port's projection from it — a
    /// conformance blind spot, not a false positive. Moving it here
    /// would break `check-decode` against the whole corpus; the fix
    /// belongs in the recorder + a re-record (see [`PP_CASTLE_TRUE`]).
    pub const PP_CASTLE: usize = 1_080;
    /// The real castle-index lane, for consumers that are NOT the
    /// recorder-lockstep obs projection.
    pub const PP_CASTLE_TRUE: usize = PP_FLIGHT + 58;
    pub const PP_HAND_L: usize = 2_103;
    pub const PP_HAND_R: usize = 2_105;
    pub const PP_FLIGHT: usize = 998; // type_str_164
    pub const CTRL: usize = 0x6E3E;
    pub const CTRL_STRIDE: usize = 10;
    pub const POOL: usize = 0x6E8E;
    pub const ENT_STRIDE: usize = 168;
    pub const ENT_COUNT: usize = 1_000;
    pub const ENT_CLASS: usize = 0x3F;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ObsMc2 {
    pub rng: u32,
    pub n_active: u32,
    pub local_player: u16,
    pub player_count: u16,
    pub players: Vec<PlayerMc2>,
    pub control: Vec<ControlMc2>,
    pub player: Option<PlayerJoinMc2>,
    pub entities: Vec<EntObsMc2>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EntObsMc2 {
    pub slot: u16,
    pub class: u8,
    pub model: u8,
    pub life: i32,
    pub max_life: i32,
    pub x: f64,
    pub y: f64,
    pub z: i16,
    /// World yaw — the live facing (the applied yaw @0x52 rests at a
    /// constant for the player; captured separately).
    pub heading: i16,
    pub pitch: i16,
    pub applied_yaw: i16,
    pub applied_pitch: i16,
    pub speed: i16,
    pub mana: i32,
    pub mana_max: i32,
    /// parentId @0x28.
    pub owner: u16,
    pub action: u8,
    pub sv1: u8,
    pub sv2: u8,
    pub player_ent_idx: u16,
    pub rand: u16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayerMc2 {
    pub index: u16,
    pub is_ai: bool,
    pub play_index: u16,
    pub turn: i32,
    pub name: String,
    pub castle: i16,
    pub hand_left: Option<i16>,
    pub hand_right: Option<i16>,
    pub flight: FlightMc2,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlightMc2 {
    pub cmd_speed: i16,
    pub v16: i16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ControlMc2 {
    pub player: u16,
    pub opcode: u8,
    pub param1: u8,
    pub param2: u8,
    pub aim_yaw: i8,
    pub aim_pitch: i8,
    pub buttons: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayerJoinMc2 {
    pub carpet_slot: u16,
    pub name: String,
    pub is_ai: bool,
    pub turn: i32,
    pub life: i32,
    pub max_life: i32,
    pub mana: i32,
    pub mana_max: i32,
    pub x: f64,
    pub y: f64,
    pub z: i16,
    pub heading: i16,
    pub pitch: i16,
    pub applied_yaw: i16,
    pub applied_pitch: i16,
    pub speed: i16,
    pub hand_left: Option<i16>,
    pub hand_right: Option<i16>,
    pub castle: i16,
    pub flight: FlightMc2,
    pub control: Option<ControlMc2>,
}

fn hand_mc2(v: i16) -> Option<i16> {
    if v < 0 { None } else { Some(v) }
}

/// Latin-1, NUL-terminated, capped at 24 — the recorder's `_name`.
fn name_mc2(d: &[u8], o: usize) -> String {
    d[o..o + 24]
        .iter()
        .take_while(|&&b| b != 0)
        .map(|&b| b as char)
        .collect()
}

fn ent_obs_mc2(d: &[u8], slot: u16) -> EntObsMc2 {
    let o = m2::POOL + slot as usize * m2::ENT_STRIDE;
    EntObsMc2 {
        slot,
        class: u8_(d, o + 0x3F),
        model: u8_(d, o + 0x40),
        life: i32_(d, o + 0x08),
        max_life: i32_(d, o + 0x04),
        x: u16_(d, o + 0x4C) as f64 / 256.0,
        y: u16_(d, o + 0x4E) as f64 / 256.0,
        z: i16_(d, o + 0x50),
        heading: i16_(d, o + 0x1C),
        pitch: i16_(d, o + 0x1E),
        applied_yaw: i16_(d, o + 0x52),
        applied_pitch: i16_(d, o + 0x54),
        speed: i16_(d, o + 0x82),
        mana: i32_(d, o + 0x90),
        mana_max: i32_(d, o + 0x8C),
        owner: u16_(d, o + 0x28),
        action: u8_(d, o + 0x45),
        sv1: u8_(d, o + 0x48),
        sv2: u8_(d, o + 0x49),
        player_ent_idx: u16_(d, o + 0x94),
        rand: u16_(d, o + 0x14),
    }
}

fn player_mc2(d: &[u8], i: u16) -> PlayerMc2 {
    let b = m2::PLAYERS + i as usize * m2::PLAYER_STRIDE;
    let t = b + m2::PP_FLIGHT;
    PlayerMc2 {
        index: i,
        is_ai: u8_(d, b + m2::PP_ISAI) != 0,
        play_index: u16_(d, b + m2::PP_PLAYINDEX),
        turn: i32_(d, b + m2::PP_TURN),
        name: name_mc2(d, b + m2::PP_NAME),
        castle: i16_(d, b + m2::PP_CASTLE),
        hand_left: hand_mc2(i16_(d, b + m2::PP_HAND_L)),
        hand_right: hand_mc2(i16_(d, b + m2::PP_HAND_R)),
        flight: FlightMc2 {
            cmd_speed: i16_(d, t + 12),
            v16: i16_(d, t + 16),
        },
    }
}

fn control_mc2(d: &[u8], player: u16) -> ControlMc2 {
    let o = m2::CTRL + player as usize * m2::CTRL_STRIDE;
    ControlMc2 {
        player,
        opcode: u8_(d, o),
        param1: u8_(d, o + 1),
        param2: u8_(d, o + 2),
        aim_yaw: i8_(d, o + 3),
        aim_pitch: i8_(d, o + 4),
        buttons: u8_(d, o + 5),
    }
}

/// Decode the MC2 obs projection from a raw struct image.
pub fn decode_obs_mc2(d: &[u8]) -> ObsMc2 {
    let local = u16_(d, m2::LOCAL_PLAYER);
    let pcount = u16_(d, m2::LOCAL_PLAYER + 2);
    let entities: Vec<EntObsMc2> = (1..m2::ENT_COUNT as u16)
        .filter(|&s| d[m2::POOL + s as usize * m2::ENT_STRIDE + m2::ENT_CLASS] != 0)
        .map(|s| ent_obs_mc2(d, s))
        .collect();
    let players: Vec<PlayerMc2> = (0..pcount).map(|p| player_mc2(d, p)).collect();
    let control: Vec<ControlMc2> = (0..pcount).map(|p| control_mc2(d, p)).collect();
    let player = players.get(local as usize).and_then(|p| {
        let carpet = entities.iter().find(|e| e.slot == p.play_index)?;
        Some(PlayerJoinMc2 {
            carpet_slot: p.play_index,
            name: p.name.clone(),
            is_ai: p.is_ai,
            turn: p.turn,
            life: carpet.life,
            max_life: carpet.max_life,
            mana: carpet.mana,
            mana_max: carpet.mana_max,
            x: carpet.x,
            y: carpet.y,
            z: carpet.z,
            heading: carpet.heading,
            pitch: carpet.pitch,
            applied_yaw: carpet.applied_yaw,
            applied_pitch: carpet.applied_pitch,
            speed: carpet.speed,
            hand_left: p.hand_left,
            hand_right: p.hand_right,
            castle: p.castle,
            flight: p.flight.clone(),
            control: control.get(local as usize).cloned(),
        })
    });
    ObsMc2 {
        rng: u32_(d, m2::RNG),
        n_active: entities.len() as u32,
        local_player: local,
        player_count: pcount,
        players,
        control,
        player,
        entities,
    }
}

// ----------------------------------------------------------- obs dispatch

/// A decoded obs projection, either family.
#[derive(Debug, Clone, PartialEq)]
pub enum Obs {
    Mc1(ObsMc1),
    Mc2(ObsMc2),
}

impl Obs {
    /// Decode from a raw master-struct image.
    pub fn decode(family: Family, image: &[u8]) -> Result<Obs, String> {
        match family {
            Family::Mc1 => {
                if image.len() != MC1_STRUCT_SIZE {
                    return Err(format!(
                        "MC1 struct image is {} bytes, want {MC1_STRUCT_SIZE}",
                        image.len()
                    ));
                }
                Ok(Obs::Mc1(decode_obs_mc1(image)))
            }
            Family::Mc2 => {
                if image.len() != MC2_STRUCT_SIZE {
                    return Err(format!(
                        "MC2 struct image is {} bytes, want {MC2_STRUCT_SIZE}",
                        image.len()
                    ));
                }
                Ok(Obs::Mc2(decode_obs_mc2(image)))
            }
        }
    }

    /// The recorder-schema JSON value (what the obs channel stores).
    pub fn to_value(&self) -> serde_json::Value {
        match self {
            Obs::Mc1(o) => serde_json::to_value(o).expect("obs serialize"),
            Obs::Mc2(o) => serde_json::to_value(o).expect("obs serialize"),
        }
    }

    /// Parse a stored obs channel value.
    pub fn from_value(family: Family, v: &serde_json::Value) -> Result<Obs, String> {
        match family {
            Family::Mc1 => serde_json::from_value(v.clone())
                .map(Obs::Mc1)
                .map_err(|e| format!("obs parse (mc1): {e}")),
            Family::Mc2 => serde_json::from_value(v.clone())
                .map(Obs::Mc2)
                .map_err(|e| format!("obs parse (mc2): {e}")),
        }
    }
}

// --------------------------------------- full retail closure, MC1 (import)

/// One fully-decoded MC1 pool entity — every `Type_AE400_29795` field
/// the port's `Ent` models, plus the two guest pointers (stable guest
/// addresses; the conformance importer converts them to indices).
/// Offsets per Basic.h:368-442.
#[derive(Debug, Clone, Copy, Default)]
pub struct RetailEntMc1 {
    /// `+0` — the record's `next` pointer, decoded to a POOL SLOT: the
    /// per-class TICK-TOP BUCKET chain (`var_u32_36462[k]`, rebuilt
    /// ascending at :52244-313 — class 3 → [0], mana balls → [1],
    /// (10,45) → [2], class 9 → [3], creatures per MODEL), tail = slot
    /// 0. The heads live in the OTHER struct (AE408, not captured);
    /// the links are here. Round 153: never decoded before.
    pub chain_next: u16,
    pub rand: u32,     // +4
    pub max_life: u32, // +8
    pub act_life: i32, // +12
    pub flags: u32,    // +16
    pub next20: u16,   // +20 (tile-list link, rebuilt per tick)
    pub prev22: u16,   // +22
    pub id24: u16,     // +24
    pub f26: i16,      // +26
    pub f28: u16,      // +28
    pub f30: u16,      // +30
    pub f32: u16,      // +32
    pub f34: u16,      // +34
    pub f36: u16,      // +36
    pub f38: u16,      // +38
    pub f40: u16,      // +40
    pub f42: u16,      // +42
    pub f44: u16,      // +44
    pub f46: i16,      // +46
    pub f48: u16,      // +48
    pub f50: i16,      // +50
    pub f52: u16,      // +52
    pub f54: u16,      // +54
    pub f56: u16,      // +56
    pub f58: i8,       // +58 (one byte in retail; the port widens)
    pub f59: u8,       // +59
    pub f61: u8,       // +61
    pub f62: u8,       // +62
    pub f63: u8,       // +63 (the per-tick continuity byte)
    pub class64: u8,   // +64 (0 = free slot)
    pub model65: u8,   // +65
    pub f66: u8,       // +66 (sClass / team)
    pub f67: u8,       // +67 (sModel)
    pub f68: u8,       // +68 (explosion class)
    pub f69: u8,       // +69 (explosion model)
    pub f70: u8,       // +70 (tick-handler index)
    pub f71: u8,       // +71
    pub x: u16,        // +72 (8.8)
    pub y: u16,        // +74
    pub z: i16,        // +76
    pub f78: u16,      // +78
    pub f80: u16,      // +80
    pub f82: u16,      // +82
    pub f84: u16,      // +84
    pub type86: u16,   // +86
    pub frame88: u8,   // +88
    pub frames89: u8,  // +89
    /// Damage mailboxes +90..126: six {u32 amount, u16 source}.
    pub mail: [(u32, u16); 6],
    pub f126: i16, // +126 (actual speed)
    pub f128: i16, // +128 (target speed)
    pub f130: i16, // +130 (acceleration)
    /// +132 — SIGNED 32-bit pending mana delta on wizard carpets
    /// (cast debits are negative and exceed 16 bits: mc1l1 records a
    /// −40000 castle-cast debit and deltas past ±65536; the old u16
    /// read truncated both).
    pub f132: i32,
    pub f136: i32, // +136 (mana cap)
    pub f140: i32, // +140 (mana)
    pub f144: u16, // +144 (ball owner)
    pub f146: u16, // +146 (chase target slot)
    /// +148 — the AI target SIGNATURE (sub_15420: id24 + model +
    /// class<<7, stamped at pick time; sub_15440 compares it raw).
    pub f148: u16,
    pub dest_x: u16, // +150
    pub dest_y: u16, // +152
    pub site_z: i16, // +154
    /// Guest pointer `Type_156*` @156 — behavior row = (ptr − 0x98F38)/32.
    pub model_ptr: u32,
    /// Guest pointer `Type_160*` @160 — the owner wizard's spell column.
    pub owner_ptr: u32,
}

/// One decoded MC1 wizard record (`TypeStrAE400_13323`, 2049 B) — the
/// slice of the Type_160 spell/flight column the importer consumes.
// Default is manual only because `[u16; 34]` (guard_reg) is past the
// std array-Default cap of 32; semantics are the derive's (all zero).
#[derive(Debug, Clone, Copy)]
pub struct RetailWizardMc1 {
    /// The banked-share WIN STREAK counter `var_u16_13323` (+0):
    /// `sub_415C0` :52130-35 `if (v5 < 16) +13323 = v5 + 1; else
    /// +13325 |= 2` — tested BEFORE the increment, so it parks at 16
    /// and the status bit lands on the seventeenth over-frame.
    pub win_streak: u16,
    /// Exit-status word `var_u16_13325` (+2; bit 2 = won).
    pub status: u16,
    /// `var_u8_13332_9` (+9) — the roster's AI-DRIVEN byte. Set to 1
    /// for every row but `var_u16_8`'s by the per-level roster reset
    /// (`sub_3DD50` :49154) and stored nowhere else; `sub_46480`
    /// :55605 dispatches a state-3 wizard's whole tick on `== 1`.
    /// A rival's row can nevertheless be cleared mid-level by the
    /// death scatter's `var_916[model]` overflow (see MC1
    /// `Rival::human_driven`), so it is IMPORTED, not assumed.
    pub ai_flag: u8,
    /// Pool slot of this wizard's carpet (+10).
    pub play_index: u16,
    // Type_160 (wizard+1103) fields, by their in-record offsets:
    /// The consumed move/fire byte (`dw_0`): the control command's
    /// byte [5], stamped by the consume loop every tick (:49022) and
    /// SURVIVING to the settled snapshot — unlike the 10-byte command
    /// itself, which is memset right after. Bits: 1 speed-up,
    /// 2 speed-down, 4 strafe-left, 8 strafe-right, 16/32 fire L/R.
    /// The value 48 exactly (both fires, no move) short-circuits
    /// sub_46840's whole integration block (:55759).
    pub move_bits: u32, // +0
    /// The stick filter's per-tick increments (`word_0x4_4`/`_0x6_6`):
    /// (2·stick − acc)/4, computed at consume (:49018-20), applied by
    /// the move (:55143-44). acc@N+1 − acc@N must equal these.
    pub roll_delta: i16, // +4
    pub pitch_delta: i16, // +6
    pub cmd_speed: i16,   // +12
    /// The v_14 latch (+14): armed when a speed press MOVED v_12 this
    /// dispatch (:55780) — during a boost the resisting press always
    /// arms it (v_12 sits outside the ±80 band) and the speed token's
    /// next pass kills the burst (:65146-50). Sampled post-tick, it is
    /// exactly what a below-carpet token reads on the pair's tick.
    pub v14: i16, // +14
    pub strafe: i16,      // +16
    /// Knock/buffet channel: magnitude v_22 / direction v_24.
    pub knock_mag: i16, // +22
    pub knock_dir: u16,   // +24
    /// Effective (authority-scaled) pitch fed to the polar step
    /// (`v_28`) — persisted because retail leaves it STALE on the
    /// speed-0 and pitch-0 branches (:55163-92).
    pub eff_pitch: u16, // +28
    /// Danger-music countdown (v_46).
    pub danger: i16, // +46
    pub castle: u16,      // +50 (established castle slot)
    /// The BALLOON REGISTER (+52 + 2*i, three u16 pool slots). The
    /// fleet dispatcher walks THIS, not a pool census (`sub_47400`
    /// :56329-95): register index decides ball-pick ORDER, the
    /// exclusion set is the other two slots' current targets read
    /// through a double indirection (:56377-80), and the over-quota
    /// cull frees the slots at index >= quota (:56399-411).
    pub balloon_reg: [u16; 3], // +52
    /// The castle-guard POINTER register (34 × u16 pool slots,
    /// +84..+152) — the `sub_47400` guard walk reads THIS, not a
    /// pool census: stale entries (dead guards) re-arm the castle's
    /// +46 cooldown, duplicates from ABA slot recycling occupy an
    /// index forever, and membership is by pointer (an owner
    /// re-stamped guard stays in its original owner's register).
    pub guard_reg: [u16; 34], // +84
    /// Claimed-house mana tally (u32_308).
    pub banked_houses: i32, // +308
    /// Cast-charge meter (u8_326): +1 per carpet tick to a 200 cap
    /// (:55377-78); every manifestation bolt spawner moves it into
    /// the new bolt's +26 and zeroes it (:65072-73 and siblings —
    /// possess :65246 forces the bolt's 200 but still zeroes).
    pub charge: u8, // +326
    pub roll_acc: u16,    // +327
    pub pitch_acc: u16,   // +329
    /// THE DUEL LOCK TRIPLE (`sub_46540` :55668-77 arms it, the
    /// mover's tail :55228-50 spends it): +314 = the VICTIM's pool
    /// slot (0 = no lock), +316 = the tick counter, armed to 200 and
    /// released at 1000, +318 = the HOLD distance,
    /// clamp(dist(caster, victim), 1024, 3072). While +314 is set the
    /// caster's own mover servos his heading onto the victim's
    /// bearing (cap 0x82) and steps him along it at the closing rate
    /// — the pose channel cannot reproduce a duelled tick without
    /// this triple.
    pub duel_victim: u16, // +314
    pub duel_count: u16,  // +316
    pub duel_hold: u32,   // +318
    /// Spawn grace (u16_331): mailbox wiped while > 0.
    pub grace: u16,
    /// Life-regen stall (u32_383): every processed hit sets 16 —
    /// no health regen while > 0 (:55387-90).
    pub regen_stall: u32,
    /// Life-regen rate REGISTER (u16_341): the regen tail applies
    /// this, THEN re-selects it from the at-castle test (:55388 /
    /// :55414-20) — the rate applied at tick N was chosen at N−1.
    pub life_rate: u16,
    pub shots: u32, // +343
    pub hits: u32,  // +347
    pub kills: u32, // +359
    /// Village-aggro timer (+528).
    pub aggro: i16,
    /// The wizard's TEMPO scalar (+526) — the live field behind every
    /// AI cadence: think period `64 − (+526 >> 2)` (:18025), turn-servo
    /// divisor `8 + (255 − +526)/16` (:18837), burst lockout
    /// `(255 − +526)/8 + 1` (:19129-36). Stamped from the per-wizard
    /// level table at init AND at every respawn (:54964-68); the port
    /// carried only a static config twin until session 49 (mc1hwl0
    /// t=16771: rival 1's dodge re-stamp needs period 1, the config
    /// said 16).
    pub tempo: u16,
    // AI brain lanes (rival AI-state reconstruction):
    /// Brain state byte (+415; dispatch sub_13170 :17847).
    pub ai_state: u8,
    /// Fireball/lightning burst counter (+404; negative = lockout
    /// counting back up, :17936-38).
    pub burst: i16,
    /// Mana-poverty latch (+406, :19468-91).
    pub poverty: u16,
    /// Hate ledger per player slot (str_456+4 → +460+8j; neutral
    /// 0x601F).
    pub hate: [u16; 8],
    /// War flags per player slot (+462+8j).
    pub war: [u16; 8],
    /// Spell-learn countdowns (+628, armed to 200, :19409-12).
    pub learn: [u16; 24],
    /// AI per-spell recast cooldowns (+724; [16] = var_756, the
    /// castle-build stagger).
    pub cooldown: [u16; 24],
    /// The owned-spell ACQUISITION list (+532, i32[24]): while alive,
    /// manifestation pool slots in pickup order (the death path
    /// rewrites it to model numbers for the respawn re-grant). The
    /// hand indices @940/@944 index into THIS list.
    pub spell_list: [i32; 24],
    /// Owned-spell manifestation pool slots BY INTERNAL SPELL ID
    /// (var_676, u16[24], 0 = not owned).
    pub owned_slots: [u16; 24],
    /// Blue-grant flags (var_916, u8[24]).
    pub blue: [u8; 24],
    /// RAW hand indices (+940/+944): index into `spell_list`, 255 /
    /// 0xFFFF = empty hand. Resolve to a spell id via
    /// [`RetailMc1::hand_spell`].
    pub hand_left: u16, // +940
    pub hand_right: u16, // +944
    /// HUD alert countdowns: castle/self/balloon under attack.
    /// ⚠ These are decremented by the HUD DRAW (`sub_22E50`
    /// :27217-20 / :27347-50 / :27287-90), not by the sim tick: only
    /// on frames where `frame & 1` (the blink bit `str_93[1]`,
    /// :48552-53), only while the HUD is drawn (`view` 0/3 and the
    /// carpet's `actLife >= 0`, :26414-15 / :26454), and the castle
    /// and balloon panels only while `+50` names a live castle
    /// (`+26 > 0` for the castle's own). See `World::mc1_alert_cadence`.
    pub castle_alert: u8, // +391
    pub player_alert: u8, // +392
    pub balloon_alert: u8, // +393
    /// The player block's FRAME COUNTER (`var_u32_13341_18`, block
    /// +18): `++` once per rendered frame in the command processor
    /// `sub_3C9D0` (:48548), BEFORE the tick function the recorder
    /// samples ahead of — so the value at record t is the parity the
    /// draw AFTER tick t blinks on. The HUD alert cadence's clock.
    pub frame: u32, // block +18
    /// The player's VIEW MODE (`var_14421_1098`, block +1098, set by
    /// `sub_3DC90` :49058): 0 = the game view, 2 = the big map / the
    /// level-intro fly-in, 3 = text entry. `DrawGameFrame` draws the
    /// HUD panels (and runs their alert decrements) in modes 0 and 3
    /// only (:26373-76).
    pub view: u8, // block +1098
    /// This wizard's own on-screen message slot ([`m1::WIZ_MSGS`]):
    /// the NUL-trimmed text and its lifetime counter. Presentation
    /// state — EXCEPT that retail's cheat handler writes its own name
    /// here, which makes it the only in-closure witness that a cheat
    /// fired (the 10-byte control command carrying opcode 30 is
    /// memset before the capture window opens, :49044). See
    /// [`crate::recover::Cheat`].
    pub notify: Notify,
}

impl Default for RetailWizardMc1 {
    fn default() -> Self {
        Self {
            win_streak: 0,
            status: 0,
            ai_flag: 0,
            play_index: 0,
            move_bits: 0,
            roll_delta: 0,
            pitch_delta: 0,
            cmd_speed: 0,
            v14: 0,
            strafe: 0,
            knock_mag: 0,
            knock_dir: 0,
            eff_pitch: 0,
            danger: 0,
            castle: 0,
            balloon_reg: [0; 3],
            guard_reg: [0; 34],
            banked_houses: 0,
            charge: 0,
            roll_acc: 0,
            pitch_acc: 0,
            duel_victim: 0,
            duel_count: 0,
            duel_hold: 0,
            grace: 0,
            regen_stall: 0,
            life_rate: 0,
            shots: 0,
            hits: 0,
            kills: 0,
            aggro: 0,
            tempo: 0,
            ai_state: 0,
            burst: 0,
            poverty: 0,
            hate: [0; 8],
            war: [0; 8],
            learn: [0; 24],
            cooldown: [0; 24],
            spell_list: [0; 24],
            owned_slots: [0; 24],
            blue: [0; 24],
            hand_left: 0,
            hand_right: 0,
            castle_alert: 0,
            player_alert: 0,
            balloon_alert: 0,
            frame: 0,
            view: 0,
            notify: Notify::default(),
        }
    }
}

/// A wizard/player on-screen message: the text and the countdown that
/// ages it out. Retail re-arms the counter to a fixed per-message-kind
/// value (100 cheat, 200 level-up, 50 assorted, 20 spell-select) and
/// steps it down from there, so the counter — not the text — is what
/// dates a repeat of a message already on screen.
///
/// ⚠⚠ HOW AN EXPIRED SLOT BEHAVES IS PER-GAME, so the fire edge has
/// two rules and no shared one: [`Notify::fired_since_mc1`] (clamps at
/// 0) and [`Notify::fired_since_mc2`] (wraps to 0xFFFF and parks).
///
/// The text is kept as raw NUL-padded bytes so the whole retail
/// closure stays `Copy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Notify {
    raw: [u8; Notify::CAP],
    pub ticks: u16,
}

impl Default for Notify {
    fn default() -> Self {
        Notify {
            raw: [0; Notify::CAP],
            ticks: 0,
        }
    }
}

impl Notify {
    /// The larger of the two engines' text fields (MC1 64, MC2 48).
    pub const CAP: usize = 64;

    /// Read `len` bytes of NUL-terminated retail text at `o`. A short
    /// or torn image yields an empty message rather than a panic.
    fn read(d: &[u8], o: usize, len: usize, ticks: u16) -> Notify {
        let mut raw = [0u8; Notify::CAP];
        let src = d.get(o..o + len.min(Notify::CAP)).unwrap_or(&[]);
        raw[..src.len()].copy_from_slice(src);
        Notify { raw, ticks }
    }

    /// Build one directly — for tests and for any consumer
    /// synthesizing a message slot.
    pub fn from_parts(raw: [u8; Notify::CAP], ticks: u16) -> Notify {
        Notify { raw, ticks }
    }

    /// The message text up to its NUL. Empty when the slot is clear or
    /// holds non-UTF-8 (retail writes plain ASCII).
    pub fn text(&self) -> &str {
        let end = self.raw.iter().position(|&b| b == 0).unwrap_or(Notify::CAP);
        std::str::from_utf8(&self.raw[..end]).unwrap_or("")
    }

    /// True when `self` was re-armed relative to `prev` — the fire
    /// edge, and the witness the cheat and spell-select recovery both
    /// run on. THE MC2 RULE; MC1 expires a toast differently and has
    /// its own twin ([`Self::fired_since_mc1`]) — do not unify them.
    ///
    /// ⭐ THE MC2 COUNTER PARKS ON 0xFFFF, IT DOES NOT SATURATE OR CLEAR.
    /// Measured tick by tick (mc2l0-spells-galore t=3000-3025): a
    /// `ShowMessage` sets a small reset value and every later tick
    /// steps it down by one — 19, 18, … 1, 0 — and the step off 0
    /// WRAPS to 65535, where the slot then sits untouched with its
    /// text intact. A plain `ticks > prev.ticks` test therefore got
    /// this wrong in BOTH directions: it read the `0 → 65535` wrap as
    /// a fresh fire (so an expiring cheat toast re-fired the cheat),
    /// and it read a genuine fire out of an expired slot — `@65535 →
    /// @99`, which is what EVERY press after the previous message has
    /// faded looks like — as no fire at all. mc2l0-spells-galore
    /// t=909 is the corpus row: `"Lightning Tower"@65535 → ".. CHEAT:
    /// more mana"@99`, dropped, so the port never applied the cheat.
    ///
    /// So: a different message is always a fire, and for a repeat of
    /// the SAME text only the counter can say — anything plain decay
    /// cannot explain is a re-arm.
    pub fn fired_since_mc2(&self, prev: &Notify) -> bool {
        if self.text() != prev.text() {
            return true;
        }
        let decayed = self.ticks == prev.ticks.wrapping_sub(1);
        let parked = self.ticks == u16::MAX && prev.ticks == u16::MAX;
        !(decayed || parked)
    }

    /// The MC1 twin of [`Self::fired_since_mc2`].
    ///
    /// ⚠⚠ THE TWO ENGINES EXPIRE A TOAST DIFFERENTLY, SO THE RULE IS
    /// NOT SHARED. remc1's draw loop steps `periods_13415` only from
    /// INSIDE `if (periods > 0)` — all three drawing arms do
    /// (:26526/:26531 drawType 0, :26540/:26545 type 2, :26549/:26563
    /// type 3) — so an MC1 counter CLAMPS at 0 and sits there with its
    /// text intact, where MC2's steps off 0 and WRAPS to 65535.
    /// Running the MC2 rule on MC1 reads that stationary `0 → 0` as a
    /// fresh fire on EVERY tick: an expired `.. CHEAT: more mana`
    /// re-applies its cheat forever, starting ~100 ticks (the handler's
    /// re-arm value, :48925) after the one real press.
    ///
    /// A counter that only falls or holds makes any INCREASE a re-arm
    /// and nothing else one. That also absorbs the draw-path cadence:
    /// retail ages the slot in the RENDER loop, not the sim tick, so a
    /// boundary the recorder took without an intervening draw leaves
    /// the counter unmoved — a hold, not a fire.
    ///
    /// ⚠ A re-press that lands on the counter's CURRENT value is
    /// invisible in this lane. That hole is in both engines' rules and
    /// has no other in-closure witness (the 10-byte control command
    /// carrying the opcode is memset before the capture window opens,
    /// :49044).
    pub fn fired_since_mc1(&self, prev: &Notify) -> bool {
        self.text() != prev.text() || self.ticks > prev.ticks
    }
}

/// The typed MC1 retail closure the conformance importer consumes.
///
/// `Default` is the all-zero/empty closure — never a decoded state, but
/// the seed for hand-built driver stubs in tests (the paused-turn pin
/// in `mgc-app`'s replay driver).
#[derive(Debug, Clone, Default)]
pub struct RetailMc1 {
    pub rand: u32,
    pub local_player: u16,
    pub player_count: u16,
    /// Per-model spawn ordinals (`str_12`, struct +12..32).
    pub spawn_count: [u8; 20],
    pub wizards: Vec<RetailWizardMc1>,
    /// All 1000 pool records, indexed by slot (slot 0 included).
    pub ents: Vec<RetailEntMc1>,
    /// The LIVE free-slot stack (+40 top index, +593 pointer cells;
    /// guest pointers are stable so cells convert to slots). Retail
    /// pops `entries[top]` then decrements — the LAST element here is
    /// the next allocation. Retail's own load discards and rebuilds
    /// this by slot scan, but the live order is what makes port-side
    /// spawns land on the same slots the recording's do.
    pub free_stack: Vec<u16>,
    /// The recycle stack (+4593 top, −1 = empty; +4597 cells).
    pub recycle_stack: Vec<u16>,
    /// Level number stashed in the tail (+232707).
    pub level: u16,
    /// `gamedata+36` — the erupting-volcano register: the pool slot of
    /// the (10,18) driver currently holding the eruption latch (0 =
    /// none). Retail stores `(ptr − pool)/164` (:28783) and clears it
    /// only on a clean death (:28828), so a driver that goes dead-idle
    /// leaves it latched forever — state no pool census can recover
    /// (the MC2 `vortex` law, same words at D41A0 +0x31/+0x33).
    pub erupting: u16,
    /// `gamedata+38` — the (10,19) plume register (:28792).
    pub plume: u16,
}

pub fn decode_retail_ent_mc1(d: &[u8], slot: u16) -> RetailEntMc1 {
    let o = m1::POOL + slot as usize * m1::ENT_STRIDE;
    let mut mail = [(0u32, 0u16); 6];
    for (ch, m) in mail.iter_mut().enumerate() {
        *m = (u32_(d, o + 90 + ch * 6), u16_(d, o + 94 + ch * 6));
    }
    // `+0`: a guest pointer into the pool, or the sentinel `str_29795`
    // (slot 0). Anything else (a stale pre-level value) reads as 0.
    let chain_next = {
        const STRUCT_GUEST: u32 = 0x1DE40;
        let ptr = u32_(d, o);
        ptr.checked_sub(STRUCT_GUEST + m1::POOL as u32)
            .filter(|rel| rel % m1::ENT_STRIDE as u32 == 0 && rel / (m1::ENT_STRIDE as u32) < 1000)
            .map_or(0, |rel| (rel / m1::ENT_STRIDE as u32) as u16)
    };
    RetailEntMc1 {
        chain_next,
        rand: u32_(d, o + 4),
        max_life: u32_(d, o + 8),
        act_life: i32_(d, o + 12),
        flags: u32_(d, o + 16),
        next20: u16_(d, o + 20),
        prev22: u16_(d, o + 22),
        id24: u16_(d, o + 24),
        f26: i16_(d, o + 26),
        f28: u16_(d, o + 28),
        f30: u16_(d, o + 30),
        f32: u16_(d, o + 32),
        f34: u16_(d, o + 34),
        f36: u16_(d, o + 36),
        f38: u16_(d, o + 38),
        f40: u16_(d, o + 40),
        f42: u16_(d, o + 42),
        f44: u16_(d, o + 44),
        f46: i16_(d, o + 46),
        f48: u16_(d, o + 48),
        f50: i16_(d, o + 50),
        f52: u16_(d, o + 52),
        f54: u16_(d, o + 54),
        f56: u16_(d, o + 56),
        f58: i8_(d, o + 58),
        f59: u8_(d, o + 59),
        f61: u8_(d, o + 61),
        f62: u8_(d, o + 62),
        f63: u8_(d, o + 63),
        class64: u8_(d, o + 64),
        model65: u8_(d, o + 65),
        f66: u8_(d, o + 66),
        f67: u8_(d, o + 67),
        f68: u8_(d, o + 68),
        f69: u8_(d, o + 69),
        f70: u8_(d, o + 70),
        f71: u8_(d, o + 71),
        x: u16_(d, o + 72),
        y: u16_(d, o + 74),
        z: i16_(d, o + 76),
        f78: u16_(d, o + 78),
        f80: u16_(d, o + 80),
        f82: u16_(d, o + 82),
        f84: u16_(d, o + 84),
        type86: u16_(d, o + 86),
        frame88: u8_(d, o + 88),
        frames89: u8_(d, o + 89),
        mail,
        f126: i16_(d, o + 126),
        f128: i16_(d, o + 128),
        f130: i16_(d, o + 130),
        f132: i32_(d, o + 132),
        f136: i32_(d, o + 136),
        f140: i32_(d, o + 140),
        f144: u16_(d, o + 144),
        f146: u16_(d, o + 146),
        f148: u16_(d, o + 148),
        dest_x: u16_(d, o + 150),
        dest_y: u16_(d, o + 152),
        site_z: i16_(d, o + 154),
        model_ptr: u32_(d, o + 156),
        owner_ptr: u32_(d, o + 160),
    }
}

fn decode_retail_wizard_mc1(d: &[u8], i: u16) -> RetailWizardMc1 {
    let w = m1::WIZARDS + i as usize * m1::WIZARD_STRIDE;
    let t = w + m1::T160;
    let mut spell_list = [0i32; 24];
    let mut owned_slots = [0u16; 24];
    let mut blue = [0u8; 24];
    let mut learn = [0u16; 24];
    let mut cooldown = [0u16; 24];
    for s in 0..24 {
        spell_list[s] = i32_(d, t + 532 + s * 4);
        owned_slots[s] = u16_(d, t + 676 + s * 2);
        blue[s] = u8_(d, t + 916 + s);
        learn[s] = u16_(d, t + 628 + s * 2);
        cooldown[s] = u16_(d, t + 724 + s * 2);
    }
    let mut hate = [0u16; 8];
    let mut war = [0u16; 8];
    for j in 0..8 {
        hate[j] = u16_(d, t + 460 + j * 8);
        war[j] = u16_(d, t + 462 + j * 8);
    }
    RetailWizardMc1 {
        win_streak: u16_(d, w),
        status: u16_(d, w + 2),
        ai_flag: u8_(d, w + m1::WIZ_AI_FLAG),
        play_index: u16_(d, w + m1::WIZ_PLAYINDEX),
        move_bits: u32_(d, t),
        roll_delta: i16_(d, t + 4),
        pitch_delta: i16_(d, t + 6),
        cmd_speed: i16_(d, t + 12),
        v14: i16_(d, t + 14),
        strafe: i16_(d, t + 16),
        knock_mag: i16_(d, t + 22),
        knock_dir: u16_(d, t + 24),
        eff_pitch: u16_(d, t + 28),
        danger: i16_(d, t + 46),
        castle: u16_(d, t + 50),
        balloon_reg: [u16_(d, t + 52), u16_(d, t + 54), u16_(d, t + 56)],
        guard_reg: core::array::from_fn(|k| u16_(d, t + 84 + k * 2)),
        banked_houses: i32_(d, t + 308),
        charge: u8_(d, t + 326),
        duel_victim: u16_(d, t + 314),
        duel_count: u16_(d, t + 316),
        duel_hold: u32_(d, t + 318),
        roll_acc: u16_(d, t + 327),
        pitch_acc: u16_(d, t + 329),
        grace: u16_(d, t + 331),
        regen_stall: u32_(d, t + 383),
        life_rate: u16_(d, t + 341),
        shots: u32_(d, t + 343),
        hits: u32_(d, t + 347),
        kills: u32_(d, t + 359),
        aggro: i16_(d, t + 528),
        tempo: u16_(d, t + 526),
        ai_state: u8_(d, t + 415),
        burst: i16_(d, t + 404),
        poverty: u16_(d, t + 406),
        hate,
        war,
        learn,
        cooldown,
        spell_list,
        owned_slots,
        blue,
        hand_left: u16_(d, t + m1::T160_HAND_L),
        hand_right: u16_(d, t + m1::T160_HAND_R),
        castle_alert: u8_(d, t + 391),
        player_alert: u8_(d, t + 392),
        balloon_alert: u8_(d, t + 393),
        frame: u32_(d, w + 18),
        view: u8_(d, w + 1098),
        notify: {
            // The DOUBLE index (see `m1::WIZ_MSGS`): wizard i's own
            // messages land in its own slot i.
            let m = w + m1::WIZ_MSGS + i as usize * m1::MSG_STRIDE;
            Notify::read(d, m, m1::MSG_TEXT_LEN, u16_(d, m + m1::MSG_TICKS))
        },
    }
}

impl RetailMc1 {
    /// Resolve a wizard's RAW hand index (+940/+944) to the equipped
    /// INTERNAL spell id: index into the acquisition list → the
    /// manifestation pool slot → its model byte. None = empty hand or
    /// an unresolvable entry.
    pub fn hand_spell(&self, wizard: usize, raw: u16) -> Option<u8> {
        if raw == 0xFFFF || raw == 0xFF {
            return None;
        }
        let slot = *self.wizards.get(wizard)?.spell_list.get(raw as usize)?;
        let e = self.ents.get(usize::try_from(slot).ok()?)?;
        (e.class64 == 12).then_some(e.model65)
    }
}

// --------------------------------------- full retail closure, MC2 (import)

/// One fully-decoded MC2 pool entity (`type_shadow_str_0x6E8E`, 168 B,
/// remc2 LevelStructs.h) — every field, by retail offset. Field names
/// here are RETAIL-offset flavored (hex offsets); the conformance
/// importer translates them onto the port's [`Ent`] via the SEMANTIC
/// alias table (mc2/mobs.rs) — MC2 offsets do NOT line up with the
/// port's MC1-numbered fields.
#[derive(Debug, Clone, Copy, Default)]
pub struct RetailEntMc2 {
    pub next0: u32,     // +0x00 (list link)
    pub max_life: i32,  // +0x04 (header comment says LIVE; live-dump verified MAX)
    pub life: i32,      // +0x08
    pub flags: u32,     // +0x0C (dw_w_b flag dword)
    pub scratch10: i32, // +0x10 (dword_0x10_16 — scratch/invis)
    pub rand: u16,      // +0x14 (u16 LCG stream)
    pub next16: u16,    // +0x16 (tile-chain NEXT — the lane the cell
    //                     walks follow: sub_108B0/sub_10780 iterate
    //                     `oldMapEntity_0x16_22` from `mapEntityIndex`;
    //                     measured mc2l3 t=268 cell (106,196):
    //                     152→137→241, exactly the probe order)
    pub prev18: u16, // +0x18 (tile-chain PREV — 0 at the chain head;
    //                     the old "next" label was backwards)
    pub f1a: u16,      // +0x1A
    pub yaw: i16,      // +0x1C (world yaw — the live facing)
    pub pitch: i16,    // +0x1E
    pub roll: i16,     // +0x20 (target-yaw channel)
    pub f22: i16,      // +0x22
    pub f24: i16,      // +0x24 (killer)
    pub f26: i16,      // +0x26 (hit source)
    pub owner28: u16,  // +0x28 (parentId — WHO OWNS ME)
    pub f2a: u16,      // +0x2A (subSpellIndex)
    pub f2c: i16,      // +0x2C
    pub f2e: i16,      // +0x2E
    pub f30: u16,      // +0x30
    pub f32: u16,      // +0x32 (pack leader)
    pub f34: u16,      // +0x34 (subentity chain)
    pub f36: u16,      // +0x36
    pub b38: i8,       // +0x38
    pub b39: i8,       // +0x39 (awake; 0xFA dead sentinel)
    pub b3a: i8,       // +0x3A (wake delay)
    pub b3b: i8,       // +0x3B
    pub b3c: i8,       // +0x3C
    pub b3d: i8,       // +0x3D
    pub phase3e: u8,   // +0x3E (per-handler-run phase byte)
    pub class3f: u8,   // +0x3F (0 = free slot)
    pub model40: u8,   // +0x40
    pub b41: i8,       // +0x41 (xtype)
    pub b42: i8,       // +0x42 (xsubtype)
    pub b43: i8,       // +0x43
    pub b44: i8,       // +0x44
    pub action45: u8,  // +0x45 (state/actionIndex)
    pub b46: i8,       // +0x46
    pub b47: i8,       // +0x47
    pub sv1: i8,       // +0x48 (StageVar1)
    pub sv2: i8,       // +0x49 (StageVar2)
    pub sv_timer: i16, // +0x4A
    pub x: u16,        // +0x4C (8.8)
    pub y: u16,        // +0x4E
    pub z: i16,        // +0x50
    pub ayaw: i16,     // +0x52 (applied yaw)
    pub apitch: i16,   // +0x54
    pub aroll: i16,    // +0x56
    pub afov: i16,     // +0x58
    pub f5a: i16,      // +0x5A (sprite-param index)
    pub b5c: i8,       // +0x5C (anim frame)
    pub b5d: i8,       // +0x5D
    /// Damage mailboxes +0x5E..0x82: six {i32 amount, u16 source}
    /// (type_str_0x5E_94 — same 36-byte 6-channel shape as MC1's).
    pub mail: [(i32, u16); 6],
    pub speed: i16,      // +0x82
    pub min_speed: i16,  // +0x84
    pub max_speed: i16,  // +0x86
    pub d88: i32,        // +0x88 (mana regen)
    pub mana_max: i32,   // +0x8C
    pub mana: i32,       // +0x90
    pub player_ent: u16, // +0x94
    pub target96: u16,   // +0x96
    pub f98: u16,        // +0x98
    pub dest_x: u16,     // +0x9A (axis_0x9A_154x)
    pub dest_y: u16,     // +0x9C
    pub dest_z: i16,     // +0x9E
    /// Guest pointer `dword_0xA0_160x` (special settings / str_160).
    pub ptr_a0: u32,
    /// Guest pointer `dword_0xA4_164x` (str_164).
    pub ptr_a4: u32,
}

/// The castle-guard register's 34 slots — a newtype only because
/// `[u16; 34]` has no `Default` impl (the std blanket stops at 32).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuardReg(pub [u16; 34]);

impl Default for GuardReg {
    fn default() -> Self {
        Self([0; 34])
    }
}

/// One decoded MC2 per-player block (`type_str_0x2BDE`, 2124 B) — the
/// slice the conformance importer consumes.
#[derive(Debug, Clone, Copy, Default)]
pub struct RetailPlayerMc2 {
    pub flags: u32,      // +0x00
    pub is_ai: bool,     // +0x09
    pub play_index: u16, // +0x0A (carpet entity slot)
    pub turn: i32,       // +0x12 (per-frame counter; local player only)
    /// The recorder-lockstep (DEAD, always 0) castle lane — see
    /// [`m2::PP_CASTLE`]. `verify_mc2` pins the port's obs projection
    /// from it, so it must keep tracking the recorder, not the truth.
    pub castle: i16,
    /// `CastleEntityIndex_0x3A_58` for real (+998+58): the pool slot
    /// of the wizard's own (3,2) castle, 0 = castle-less. Retail's AI
    /// READS this stored index (21 sites in the brain, EF:5396 down)
    /// where the port re-derives it by owner scan (`rival_castle`).
    pub castle_ent: i16,
    /// THE MANA-BALLOON REGISTER `array_0x3C_60[0..3]` (+998+60, u16
    /// ×3 — `array_0x5C_92` starts at +0x5C, so the fleet uses the
    /// first three of sixteen). `sub_5FF50` (EF:61377-61431) drives
    /// the WHOLE fleet pass from this array by INDEX: an empty slot
    /// spawns (and skips the retarget), a dead one converts and
    /// clears (replacement a pass late), and the two exclusions the
    /// sphere pick receives are indices `(v1+1)%3` and `(v1+2)%3` —
    /// so spawn order, not slot order, decides which balloon claims
    /// which sphere. MC1's twin is `Type_160 +52/+54/+56`
    /// (`RetailWizardMc1::balloon_reg`).
    pub balloons: [u16; 3],
    /// THE CASTLE-GUARD REGISTER `array_0x5C_92[0..34]` (+998+92,
    /// `std::array<uint16_t, 103>` per global_types.h:242 — level 7's
    /// quota of 34 is the most any castle indexes). `sub_5FF50`'s guard
    /// tail (EF:61483-61508) drives the whole pass from it BY INDEX,
    /// exactly like the fleet half above: an empty slot spawns one
    /// (5,15) if the cooldown is down, and a STALE one — a slot naming
    /// a record that is no longer a live (5,15) — is cleared and
    /// RE-ARMS the 16-pass cooldown WITHOUT spawning.
    ///
    /// ⭐ It is imported rather than rebuilt precisely because of that
    /// second arm: a stale entry is retail-only memory of a guard that
    /// is already gone, so a census of the live roster cannot
    /// reconstruct it (the MC1 twin says so in its own import comment
    /// and eats a divergence at mc1l1 t=2571 for it). And the register
    /// lives on the OWNER, so it outlives the castle: mc2l3's re-sited
    /// castle inherits four dead guards from the one the player
    /// demolished and pays a cooldown per rung to shed them.
    pub guards: GuardReg,
    pub cmd_speed: i16, // type_str_164 (+998) +12
    /// The approach BRAKE word `word_0xe_14` (flight block +14, right
    /// after `speed_0xc_12`): sub_14C90 clears it first on every
    /// approach call and sets it on arrive or a refused beyond-boost
    /// cast — the port's hash-silent `Mc2Rival.v14` (`BrakeWord`).
    /// Seeded at re-anchor so a replayed rival resumes mid-alternation
    /// (the every-other-tick SPEED pump) in retail's phase.
    pub brake: i16,
    /// The STORED life-regen rate `lifeRegen_0x163_355` (flight
    /// +355). `sub_12A70` applies it and only THEN re-selects it from
    /// the at-castle/dolmen test (EF:5425 apply, EF:5439/5447 select),
    /// so a rate change lands one tick after the test flips — which
    /// makes the register real state, not a derived value.
    pub life_regen: i16,
    pub strafe: i16, // +998 +16
    // The pose channel's flight lanes (Type_str_164 offsets, all
    // decompile-verified against remc2 global_types.h):
    /// The consumed move/fire byte (`entityIndex_0x0`): stamped from
    /// the command's byte 5 by the consume loop every tick
    /// (EF:38064) — MC2 stamps in PlayerEvents BEFORE the entity
    /// pass, so pair N→N+1 consumes the byte recorded at N+1
    /// (opposite of MC1's post-pass stamp).
    pub move_bits: u32, // +0
    /// The stick filter's per-tick increments (`rollDelta_0x4_4` /
    /// `pitchDelta_0x6_6`, EF:38060-63).
    pub roll_delta: i16, // +4
    pub pitch_delta: i16, // +6
    /// Knock/buffet channel (`moveBoost_0x1E_30` + its direction —
    /// remc2's `yaw_0x1E_30` name is stale, the field sits at +32).
    pub knock_mag: i16, // +30
    pub knock_dir: u16,   // +32
    /// Effective (authority-scaled) pitch fed to the polar step
    /// (`pitch_0x24_36`) — stale on the speed-0/pitch-0 branches,
    /// like MC1's v_28.
    pub eff_pitch: u16, // +36
    /// The stick accumulators (`roll_0x155_341`/`pitch_0x157_343`).
    pub roll_acc: u16, // +341
    pub pitch_acc: u16,   // +343
    /// Web-slow debuff ladder (`moveSpeed_0x14C_332` 0..3 + its
    /// 8-tick counter) and the paralyze pair (+334/+336).
    pub move_speed: u8, // +332
    pub move_speed_ctr: u8, // +333
    pub mobilize: u8,     // +334
    /// ⚠ **THE NAME IS THE LIE**: remc2 calls this
    /// `mobilizeCounter2_0x150_336`, but its serialized home is
    /// `0x14F` = **+335** — `engine_support_converts.cpp:99-101`
    /// memcpys `mobilizeCounter_0x14E_334` to `output + 0x14e` and
    /// `mobilizeCounter2_0x150_336` to `output + 0x14f`, with a
    /// DIFFERENT field (`byte_0x150_336`) at `0x150`. mc2l22
    /// t=412..420 is the witness: +335 walks 10,10,9,8,7,6,5,4,3
    /// across the paralyze stun while +336 sits on a constant 232.
    pub mobilize_ctr: u8, // +335
    /// Water-splash counter (`waterCounter_0x262_610` — an int8_t in
    /// retail; a u16 read here polluted the value with the 0xE0
    /// neighbor byte on every take) and the cave nudge latch
    /// (`byte_0x261_609`, EF:59869-81).
    pub water_ctr: u8, // +610
    pub nudge_latch: u8,  // +609
    /// The CAST-CHARGE METER (`byte_0x154_340`, +998+340) — MC2's
    /// twin of MC1's `u8_326`: +1 per live carpet tick saturating at
    /// 200 (EF:5424-25), banked into a spawned entity's `@0x10` and
    /// ZEROED by every cast site (EF:55869-70 and seventeen more).
    /// It was never decoded, so the MC2 import used to seed the CAP
    /// as a prior; the byte was in the capture the whole time — the
    /// per-player block reaches +2103, so no re-record was needed.
    pub charge: u8,
    /// Invulnerability-reset countdown (`word_0x159_345`, +998+345).
    pub invuln: i16,
    /// Life-regen stall (`dword_0x18D_397`, +998+397): every
    /// processed hit/grip/steal sets 16 — no health regen while > 0
    /// (EF:60000-60003; armed EF:60662/60710/62222).
    pub regen_stall: i32,
    /// The WANTED timer (`word_0x248_584`, +998+584) — village aggro.
    pub wanted: i16,
    /// THE DUEL LOCK REGISTER — `dword_0x142_322` (the HELD distance:
    /// the victim's stamp clamped to [1024, 3072]), `word_0x146_326`
    /// (the opponent's pool slot; 0 = no lock) and `word_0x14A_330`
    /// (the tier). `sub_5EFA0`'s duel block (EF:60643-57) stamps all
    /// three onto the CASTER off the victim's ch4 mail, and
    /// `sub_5DE30` (EF:59721, called from inside the mover) reads them
    /// back to servo the carpet's yaw and pull it toward its opponent.
    /// All three sit well inside the 2124-byte player block and were in
    /// every capture already — only the decoder was missing them (the
    /// `charge` / `+0x154` lesson).
    pub duel_hold: i32,
    pub duel_target: u16,
    pub duel_tier: u16,
    /// D1 PROBE: the BARREL-ROLL driver state (`byte_0x846_2BDE`
    /// phase / `byte_0x847` dir / `word_0x848` angle / `word_0x84A`
    /// vel) — inside the 2124-byte block, never decoded before.
    pub broll_phase: u8,
    pub broll_dir: i8,
    pub broll_angle: i16,
    pub broll_vel: i16,
    pub hand_left: i16,  // +2103 (SpellIndexLeft; -1 = empty)
    pub hand_right: i16, // +2105
    /// `MenuState_0x3DF_2BE4_12221` (+0x3DF) — the input dispatcher's
    /// top-level switch (PI:494): 0/4 = flying, 1 = the pause overlay,
    /// **5/8 = the CTRL spell-ring pane**, 6/7 = the map, 9/0xB the
    /// options menu. Only 5/8 can raise the ring-cast bit 0x40.
    pub menu_state: u8,
    /// `byte_0x457_1111` (+998+1111) — the ring pane's pending EQUIP:
    /// 0 = idle (a click picks a category), 1 = a left-hand equip is
    /// mid-flight, 2 = right (PI:806-91).
    pub hand_pending: u8,
    /// `spellIndex_0x458_1112` (+998+1112) — the ring pane's CATEGORY
    /// cursor. `spellIndex_D94FF[]` (GameUI.cpp:59, identity over
    /// 0..25) maps it to the spell the 0x40 lane casts.
    pub ring_cursor: u8,
    /// The str_611 spellbook block (block-relative offsets from the
    /// remc2 `_2BDE` comments): banked XP `SpellExperience_0x263`
    /// @+0x649, volatile XP `spellsExperience_0x2CB` @+0x6B1,
    /// manifestation pool slots `SpellsEnabled_0x333` @+0x719 (u16,
    /// 0 = not learned), cycle rings `array_0x3B5` @+0x79B, levels
    /// `SpellLevels_0x41D` @+0x803, selected tiers `array_0x437`
    /// @+0x81D. All keyed by spell index 0..25.
    pub xp_bank: [i32; 26],
    pub xp_vol: [i32; 26],
    pub spell_ent: [u16; 26],
    pub ring: [u8; 26],
    pub levels: [u8; 26],
    pub sel: [u8; 26],
    /// THE CASTLE RE-CAST SURCHARGE LATCH `byte_0x1BE_446` (+998+446
    /// = player-block offset 0x5A4). Set by a level-1 demolish
    /// (EF:37993-95), cleared by the castle level-up (EF:61593);
    /// `GetSpellManaCost_6D710` (Level.cpp:1723-26/1776-79) adds
    /// +3000 to Create Castle while it is up and the caster has no
    /// castle or one at level 0. Three bytes below `ai_state` and
    /// well inside the 2124-byte stride — it was ALWAYS in the
    /// capture and only the decoder was missing it (the `charge` /
    /// `+0x154` lesson again; no re-record needed).
    /// ⚠ THE OFFSET IS `t + 446`, NOT `t + 1444` — `t` is ALREADY
    /// `b + PP_FLIGHT`, so `t + 1444` would land in the NEXT
    /// player's block (the ledger banked that arithmetic wrong).
    pub recast_surcharge: u8,
    /// The AI brain state `byte_0x1C1_449` (+998+449) — the value the
    /// per-tick dispatch `sub_12910` switches on (EF:5252): 0 fresh,
    /// 1 upgrade, 3 build, 4/6 possess, 7 castle raid, 8 wizard, 9
    /// balloon, 0xB home, 0xC cruise, 0xD hunt-mana, 0xE defense.
    /// The rival's TARGET rides the wizard ENTITY (`word_0x96_150` +
    /// the signature `word_0x98_152`, EF:6114-15), not this block.
    pub ai_state: u8,
    /// Fireball-family burst counter `word_0x1A2_418` (+418): counts
    /// shots up, then goes NEGATIVE for the lockout the combat arm
    /// gates on (`>= 0`, EF:5947) and `sub_12A70` walks back up
    /// one per tick (EF:5358-59).
    pub burst: i16,
    /// Poverty latch `word_0x1A4_420` (+420) — mana below max/4 stops
    /// attack casting until max/4 + 6000.
    pub poverty: i16,
    /// Per-color hate ledger `array_0x1FC_508[4c+4]` (+516+8c) and its
    /// war flag `[4c+5]` (+518+8c) — 8 colors, 8-byte records. 0x601F
    /// (24607) is NEUTRAL: `sub_12A70` walks below-neutral up by
    /// aggression+1 and above-neutral down by 256-aggression unless
    /// the war flag pins it (EF:5375-93).
    pub hate: [u16; 8],
    pub war: [u16; 8],
    /// AI recast cooldowns `str_611.array_0x367_871x` (+871, 26 u16,
    /// one per spell) — decremented while > 0 every AI tick
    /// (EF:5364-70). Distinct from `spell_ent` (+819), the
    /// manifestation table; the AI arms this on each cast.
    pub cooldown: [u16; 26],
    /// Personality `word_0x242_578` (aggression), `word_0x244_580`
    /// (perception), `word_0x246_582` (reflexes) and the Life scalar
    /// `word_0x24A_586`.
    pub aggression: i16,
    pub perception: i16,
    pub reflexes: i16,
    pub life_scale: i16,
    /// The combat-weave micro-FSM: committed direction
    /// `str_611_byte_0x45C_1116` (+1116) and the phase counter
    /// `str_611_byte_0x45D_1117` (+1117); then the water-steer FSM
    /// `byte_0x45E_1118` (+1118) and its chosen exit (+1119).
    pub weave_dir: i8,
    pub weave: i8,
    pub avoid: i8,
    pub avoid_exit: i8,
    /// This player's on-screen message (`CurrentNotificationText_0x01c`
    /// plus its counter) — the in-closure cheat witness; see the MC1
    /// twin [`RetailWizardMc1::notify`] and [`crate::recover::Cheat`].
    pub notify: Notify,
}

/// The typed MC2 retail closure the conformance importer consumes.
#[derive(Debug, Clone)]
pub struct RetailMc2 {
    pub rand: u32,
    /// `D41A0_0.word_0x31` (+0x31) — the active volcano-vortex
    /// singleton: the slot of the live (10,18) eruption controller that
    /// currently holds the latch (0 = none). A controller's >2500-tick
    /// re-eruption reset (`sub_32A70`, EF:23924) only fires while this
    /// is clear, so it must be imported (it is NOT reconstructable from
    /// entity state — the same idle controller reads it 0 before its
    /// re-eruption and its own slot after).
    pub vortex: u16,
    /// `D41A0_0.word_0x33` (+0x33) — the active (10,19) fire-spray
    /// column singleton (0 = none); a new eruption kills the prior one.
    pub fire_col: u16,
    pub local_player: u16,
    pub player_count: u16,
    /// Per-model spawn ordinals (`array_0x10`, struct +0x10..0x2D) —
    /// the phase stagger MC2 class-5 ctors store into `byte_0x3E_62`.
    pub spawn_ord: [u8; 29],
    pub players: Vec<RetailPlayerMc2>,
    /// All 1000 pool records, indexed by slot (slot 0 included).
    pub ents: Vec<RetailEntMc2>,
    /// The LIVE free-slot stack: top index `dword_0x35` (−1 = empty;
    /// NOT the dead `dword_0x242`), pointer cells @+0x246. Retail pops
    /// `cells[top--]` (`NewEvent_4A050`, Events.cpp:561) and the load
    /// rebuild pushes by DESCENDING slot scan 999→1 (`sub_49F90`), so
    /// the top is the lowest-numbered free slot. Bottom-up here; the
    /// LAST element is the next allocation.
    pub free_stack: Vec<u16>,
    /// The recycle-victim stack (live but sacrificable entities,
    /// `flags byte[2] & 2`): top `dword_0x11E6`, cells @+0x11EA.
    /// Popped only when the free stack is EXHAUSTED (free-first —
    /// the opposite of MC1's recycle-first order).
    pub recycle_stack: Vec<u16>,
    /// Level id from the embedded level record (+0x2FED0).
    pub level: u16,
    /// The saved `type_str_160* dword_0x36DF6` — points at the
    /// behavior table's default row `&str_D7BD6[59]` at save time, so
    /// an entity's absolute behavior row is
    /// `(ptr_a0 − base160)/34 + 59` (retail's own load fixup,
    /// Level.cpp:1255-57).
    pub base160: u32,
    /// `dword_0x36DF6` AS RECORDED, with no recovery — the SAVE'S
    /// STAMP. Retail's two save routines are its only writers
    /// ([`mc2_base160`]'s doc has the three references), so it reads
    /// zero until the process first saves the level and
    /// `&str_D7BD6[59]` ever after. A WHOLE take (first record = game
    /// turn 1) therefore shows the level-start checkpoint autosave
    /// (`sub_57640`, the palette fade's third step, at the TOP of
    /// frame 3) as the one pair whose stamp goes zero → set; a take
    /// whose session had already saved carries the stamp from its
    /// first record and shows no edge at all. See
    /// [`mc2_autosave_lands`].
    pub save_stamp: u32,
    /// LAW A — the authored THING table `entity_0x30311[1200]`
    /// (BasicTerrain.h: 20 B rows at 0x30311..0x360D1) IS in every
    /// capture; the only runtime write is the consumption zero
    /// (`sub_4A1E0(id, 1)` — one-shot dispositions zero the released
    /// rows' types). Ten u16 words per row, mapping 1:1 onto the
    /// port's `Rec`: type, subtype, x, y, DisId, word_10, stageTag,
    /// par1, par2, par3. The old "not in the closure" doc was FALSE
    /// (the guard-register lesson verbatim).
    pub things: Vec<[u16; 10]>,
    /// The stage BIND table `stages_0x3654C[8]` (`type_str_3654C`,
    /// LevelStructs.h:146-151, stride 10) as
    /// `(kind byte0, flags byte1, bound slot)`: `flags & 1` = the
    /// row's named target is BOUND (`sub_58DA0` EF:40650-90 sets it
    /// when the THING spawns), `flags & 2` = the external
    /// force-complete. The union @+6 holds a guest ENTITY POINTER
    /// for kinds 1/2/3/4 (converted here against the recovered pool
    /// base) and a raw SLOT dword for kind 6; `None` when unbound or
    /// unconvertible. Without this the importer left `bound`
    /// port-carried and every anchored run's type-1/2 rows were
    /// DEAD.
    pub stage_binds: [(u8, u8, Option<u16>); 8],
    /// The per-player OBJECTIVE BOARD `struct_0x3659C[8]`
    /// (`type_substr_3659C`, LevelStructs.h:190-196, stride 11):
    /// `[0]` IsLevelEnd_0, `[1]` ObjectiveText_1 (the CURRENT row
    /// cursor), `[2]` ObjectiveDone_2 (the one-pass pause), `[3..11]`
    /// stage_0x3659F[8] (per-row state, 1 = active, 2 = done). These
    /// are GLOBALS, not entity state — `sub_58F00_game_objectives`
    /// (EF:40693) reads and writes them at the frame tail, and the
    /// class-11 model-32 switches gate on `stage_0x3659F[par1] == 2`
    /// (EF:54369). ⭐ The bytes were always in the capture:
    /// `0x3659C + 8*11 == 0x365F4`, the stagevar base decoded right
    /// below — the adjacency pins base AND stride, so this needed no
    /// re-record (the `+0x154` lesson again).
    pub objectives: [[u8; 11]; 8],
    /// `D41A0_0.word_0x36546` — the DOOMSDAY PYRAMID'S HURL-AWAY BEAM
    /// ramp (`sub_21AB0` case 7, EF:13427-40): armed to 1024 on the
    /// burst's first tick (`subSpellIndex_0x2A_42 & 2`), then stepped
    /// `-= 80` every beam tick with a floor of 10 and a ceiling of
    /// 1024, and handed straight to `MoveEntity_57FA0` as the distance
    /// the PLAYER'S OWN POSITION is shoved outward. A GLOBAL, not
    /// entity state — one word, adjacent to the `stages_0x3654C`
    /// table decoded right below, so it needed no re-record.
    /// mc2l24 t=44654..44677: 944, 864, …, 64, 10, 10, …
    pub doom_beam: u16,
    /// The LIVE StageVar table `StageVars2_0x365F4[11]` (LS:249), raw
    /// 8-byte rows: [kind, flags, chain, cadence, payload×4]. Runtime
    /// lanes (FIRED &4, kind-7 arm &0x18, the cadence counter, kind-6
    /// timer) mutate here; on &2-clear watch rows the payload can
    /// become a bound-entity guest POINTER (EF:4740) — consumers must
    /// range-guard before reading it as a value.
    pub stagevars: [[u8; 8]; 11],
    /// The `&2`-CLEAR watch rows' union decoded THROUGH RETAIL'S OWN
    /// POOL-RANGE GUARD: the pool slot when `StageVars2[i] + 4` holds a
    /// live guest ENTITY POINTER, and `0` when it does not (an unbound
    /// row, or one the in-level checkpoint autosave has SEVERED into a
    /// `slot × 0xA8` offset — docs/traces/
    /// mc2-level004-stagevar-ground-truth.md §6). `&2`-SET rows carry a
    /// SUBTYPE in the same union (`InitStageVars_11EE0`, EF:4682-83),
    /// never a pointer, so they decode 0 here and keep using the
    /// word74 resolve.
    ///
    /// ⭐ THE GUARD IS RETAIL'S, NOT OURS. `sub_1D8C0`'s idle arm
    /// (NETHERW.EXE **0x4221e-0x42232**) reads this dword and throws it
    /// away unless it clears the pool base:
    /// ```text
    ///   4221e  8b b6 f8 65 03 00  mov  0x365f8(%esi),%esi  ; StageVars2[sv1]+4
    ///   42224  85 f6              test %esi,%esi
    ///   42226  0f 84 78 01 00 00  je   0x423a4             ; NULL    -> GRAZE
    ///   4222c  3b 35 e4 a3 01 00  cmp  0x1a3e4,%esi        ; Entities_EA3E4[0]
    ///   42232  0f 86 6c 01 00 00  jbe  0x423a4             ; <= base -> GRAZE
    /// ```
    /// Measured payloads, `&2`-clear rows only: mc2l21 row 5 = 24696
    /// (= 147 × 168), row 6 = 336 (= 2 × 168), mc2l4 row 2 = 29232
    /// (= 174 × 168) — every one a bare slot offset against a pool base
    /// of ~3.5 M, i.e. SEVERED, i.e. no watch.
    pub stagevar_watch: [u16; 11],
}

pub fn decode_retail_ent_mc2(d: &[u8], slot: u16) -> RetailEntMc2 {
    let o = m2::POOL + slot as usize * m2::ENT_STRIDE;
    let mut mail = [(0i32, 0u16); 6];
    for (ch, m) in mail.iter_mut().enumerate() {
        *m = (i32_(d, o + 0x5E + ch * 6), u16_(d, o + 0x62 + ch * 6));
    }
    RetailEntMc2 {
        next0: u32_(d, o),
        max_life: i32_(d, o + 0x04),
        life: i32_(d, o + 0x08),
        flags: u32_(d, o + 0x0C),
        scratch10: i32_(d, o + 0x10),
        rand: u16_(d, o + 0x14),
        next16: u16_(d, o + 0x16),
        prev18: u16_(d, o + 0x18),
        f1a: u16_(d, o + 0x1A),
        yaw: i16_(d, o + 0x1C),
        pitch: i16_(d, o + 0x1E),
        roll: i16_(d, o + 0x20),
        f22: i16_(d, o + 0x22),
        f24: i16_(d, o + 0x24),
        f26: i16_(d, o + 0x26),
        owner28: u16_(d, o + 0x28),
        f2a: u16_(d, o + 0x2A),
        f2c: i16_(d, o + 0x2C),
        f2e: i16_(d, o + 0x2E),
        f30: u16_(d, o + 0x30),
        f32: u16_(d, o + 0x32),
        f34: u16_(d, o + 0x34),
        f36: u16_(d, o + 0x36),
        b38: i8_(d, o + 0x38),
        b39: i8_(d, o + 0x39),
        b3a: i8_(d, o + 0x3A),
        b3b: i8_(d, o + 0x3B),
        b3c: i8_(d, o + 0x3C),
        b3d: i8_(d, o + 0x3D),
        phase3e: u8_(d, o + 0x3E),
        class3f: u8_(d, o + 0x3F),
        model40: u8_(d, o + 0x40),
        b41: i8_(d, o + 0x41),
        b42: i8_(d, o + 0x42),
        b43: i8_(d, o + 0x43),
        b44: i8_(d, o + 0x44),
        action45: u8_(d, o + 0x45),
        b46: i8_(d, o + 0x46),
        b47: i8_(d, o + 0x47),
        sv1: i8_(d, o + 0x48),
        sv2: i8_(d, o + 0x49),
        sv_timer: i16_(d, o + 0x4A),
        x: u16_(d, o + 0x4C),
        y: u16_(d, o + 0x4E),
        z: i16_(d, o + 0x50),
        ayaw: i16_(d, o + 0x52),
        apitch: i16_(d, o + 0x54),
        aroll: i16_(d, o + 0x56),
        afov: i16_(d, o + 0x58),
        f5a: i16_(d, o + 0x5A),
        b5c: i8_(d, o + 0x5C),
        b5d: i8_(d, o + 0x5D),
        mail,
        speed: i16_(d, o + 0x82),
        min_speed: i16_(d, o + 0x84),
        max_speed: i16_(d, o + 0x86),
        d88: i32_(d, o + 0x88),
        mana_max: i32_(d, o + 0x8C),
        mana: i32_(d, o + 0x90),
        player_ent: u16_(d, o + 0x94),
        target96: u16_(d, o + 0x96),
        f98: u16_(d, o + 0x98),
        dest_x: u16_(d, o + 0x9A),
        dest_y: u16_(d, o + 0x9C),
        dest_z: i16_(d, o + 0x9E),
        ptr_a0: u32_(d, o + 0xA0),
        ptr_a4: u32_(d, o + 0xA4),
    }
}

fn decode_retail_player_mc2(d: &[u8], i: u16) -> RetailPlayerMc2 {
    let b = m2::PLAYERS + i as usize * m2::PLAYER_STRIDE;
    let t = b + m2::PP_FLIGHT;
    let mut xp_bank = [0i32; 26];
    let mut xp_vol = [0i32; 26];
    let mut spell_ent = [0u16; 26];
    let mut ring = [0u8; 26];
    let mut levels = [0u8; 26];
    let mut sel = [0u8; 26];
    let mut cooldown = [0u16; 26];
    for s in 0..26 {
        xp_bank[s] = i32_(d, b + 0x649 + s * 4);
        xp_vol[s] = i32_(d, b + 0x6B1 + s * 4);
        spell_ent[s] = u16_(d, b + 0x719 + s * 2);
        ring[s] = u8_(d, b + 0x79B + s);
        levels[s] = u8_(d, b + 0x803 + s);
        sel[s] = u8_(d, b + 0x81D + s);
        cooldown[s] = u16_(d, t + 871 + s * 2);
    }
    // The hate ledger is 8 EIGHT-BYTE colour records based at +516 —
    // retail indexes it `array_0x1FC_508[4*c + 4]` off a base 8 bytes
    // lower, so the value word lands at +516+8c and its war flag at
    // +518+8c (EF:5377-92 the decay, EF:6201/6257/7363 the readers).
    let mut hate = [0u16; 8];
    let mut war = [0u16; 8];
    for c in 0..8 {
        hate[c] = u16_(d, t + 516 + c * 8);
        war[c] = u16_(d, t + 518 + c * 8);
    }
    RetailPlayerMc2 {
        flags: u32_(d, b),
        is_ai: u8_(d, b + m2::PP_ISAI) != 0,
        play_index: u16_(d, b + m2::PP_PLAYINDEX),
        turn: i32_(d, b + m2::PP_TURN),
        castle: i16_(d, b + m2::PP_CASTLE),
        castle_ent: i16_(d, b + m2::PP_CASTLE_TRUE),
        balloons: [u16_(d, t + 60), u16_(d, t + 62), u16_(d, t + 64)],
        guards: GuardReg(std::array::from_fn(|k| u16_(d, t + 92 + 2 * k))),
        cmd_speed: i16_(d, t + 12),
        brake: i16_(d, t + 14),
        life_regen: i16_(d, t + 355),
        strafe: i16_(d, t + 16),
        move_bits: u32_(d, t),
        roll_delta: i16_(d, t + 4),
        pitch_delta: i16_(d, t + 6),
        knock_mag: i16_(d, t + 30),
        knock_dir: u16_(d, t + 32),
        eff_pitch: u16_(d, t + 36),
        roll_acc: u16_(d, t + 341),
        pitch_acc: u16_(d, t + 343),
        move_speed: u8_(d, t + 332),
        move_speed_ctr: u8_(d, t + 333),
        mobilize: u8_(d, t + 334),
        mobilize_ctr: u8_(d, t + 335),
        water_ctr: u8_(d, t + 610),
        nudge_latch: u8_(d, t + 609),
        charge: u8_(d, t + 340),
        invuln: i16_(d, t + 345),
        regen_stall: i32_(d, t + 397),
        wanted: i16_(d, t + 584),
        duel_hold: i32_(d, t + 322),
        duel_target: u16_(d, t + 326),
        duel_tier: u16_(d, t + 330),
        broll_phase: u8_(d, b + 0x846),
        broll_dir: i8_(d, b + 0x847),
        broll_angle: i16_(d, b + 0x848),
        broll_vel: i16_(d, b + 0x84A),
        hand_left: i16_(d, b + m2::PP_HAND_L),
        hand_right: i16_(d, b + m2::PP_HAND_R),
        menu_state: u8_(d, b + 0x3DF),
        hand_pending: u8_(d, t + 1111),
        ring_cursor: u8_(d, t + 1112),
        xp_bank,
        xp_vol,
        spell_ent,
        ring,
        levels,
        sel,
        recast_surcharge: u8_(d, t + 446),
        ai_state: u8_(d, t + 449),
        burst: i16_(d, t + 418),
        poverty: i16_(d, t + 420),
        hate,
        war,
        cooldown,
        aggression: i16_(d, t + 578),
        perception: i16_(d, t + 580),
        reflexes: i16_(d, t + 582),
        life_scale: i16_(d, t + 586),
        weave_dir: i8_(d, t + 1116),
        weave: i8_(d, t + 1117),
        avoid: i8_(d, t + 1118),
        avoid_exit: i8_(d, t + 1119),
        notify: Notify::read(
            d,
            b + m2::PP_NOTIFY_TEXT,
            m2::PP_NOTIFY_TEXT_LEN,
            u16_(d, b + m2::PP_NOTIFY_TICKS),
        ),
    }
}

/// Retail's campaign REPLAY gate (`x_D41A0_BYTEARRAY_4_struct.setting_38545
/// & 4`), DERIVED FROM THE CAPTURE rather than declared.
///
/// The world map raises bit 2 when the chosen MAIN portal carries
/// `activated_18 == 1` — i.e. this save has already completed the level
/// (MenusAndIntros.cpp:3347-48; the secret-portal twin is :3372 on
/// `activated_12 == 1`). It gates three in-sim behaviours: the (14,5) XP
/// scroll's ctor pre-hide (EF:37371), the scroll tick's instant hide +
/// soft-kill (EF:41161-65), and every entity XP award (`sub_6D8B0`,
/// EF:58235).
///
/// ⚠ The byte itself is NOT in the recording — it lives in the separate
/// `x_D41A0_BYTEARRAY_4_struct` block while the recorder captures only
/// `D41A0_0` (tools/mc_dosbox_recorder.py). A full 224,790-byte scan of all
/// seven MC2 takes finds no offset carrying its signature.
///
/// ⭐ But its EFFECT is in the capture, as a direct positive witness:
/// `sub_514E0` (EF:37315) sets byte[0] bits 2 and 3 only, so for model 5 the
/// SINGLE setter of byte[0] bit 0 is the gated ctor line EF:37371. A (14,5)
/// born under the gate therefore reads `flags & 1`; one born without it does
/// not. Measured: mc2l3's scrolls are born at 0xD, mc2l0's live at 0xC.
/// Deriving the flag from that witness is strictly better than a
/// hand-maintained per-take table, which would be a knob a human must set
/// correctly and which `for_each_pair` could not set at all (it sees the
/// FIXTURE path, not the take).
///
/// Scans until the first (14,5) and stops. A take with NO scroll falls back
/// to the gate's other consumer — a replayed level accrues no spell XP, so
/// the local human's `xp_vol` never moves (see the tail of the function).
///
/// ⚠ SIMPLIFICATION, deliberate: retail also CLEARS bit 2 in-sim at
/// EF:60541 (`sub_5E8C0_endGameSeq` case 0xC, `actionIndex == 11`), i.e. at
/// level completion. This derivation is a run-constant and is therefore
/// correct only up to that event, which no take in the corpus reaches while
/// still spawning scrolls.
///
/// ⭐⭐ IT LIVES HERE, BESIDE THE DECODER, BECAUSE EVERY RETAIL DRIVER NEEDS
/// IT. It was a conformance-runner private for four sessions, so the app's
/// own `--replay` ran every MC2 take ungated: mc2l3 (gate `true`) leaked all
/// 26 XP scrolls from t=6444, and the pool drift moved a fireball crater
/// enough to raise the mover's ground clamp 5 height units and hold `z` for
/// a tick at t=7367 — the app-vs-conform fork banked across three sessions.
/// mc2l0 hid it by being the one MC2 take whose gate is `false`.
pub fn mc2_take_replayed(path: &std::path::Path) -> Result<bool, String> {
    let mut rec = Recording::open(path)?;
    // The scan reads the ENTITY POOL and nothing else, so it decodes
    // the state image itself rather than a whole `RetailMc2` (1,000
    // entity structs + 1,200 thing rows + the stacks, per row, thrown
    // away): same slot order, same three lanes, same length check.
    let mut image: Vec<u8> = Vec::new();
    let (mut prev_xp, mut xp_moved): (Option<[i32; 26]>, bool) = (None, false);
    while let Some(r) = rec.next_state_image(&mut image) {
        if !r? {
            continue;
        }
        if image.len() != MC2_STRUCT_SIZE {
            return Err(format!(
                "MC2 struct image is {} bytes, want {MC2_STRUCT_SIZE}",
                image.len()
            ));
        }
        for slot in 0..m2::ENT_COUNT {
            let o = m2::POOL + slot * m2::ENT_STRIDE;
            if u8_(&image, o + 0x3F) == 14 && u8_(&image, o + 0x40) == 5 {
                return Ok(u32_(&image, o + 0x0C) & 1 != 0);
            }
        }
        // THE SECOND WITNESS (round 148), for a take that never mints a
        // scroll: the gate's OTHER consumer. `sub_6D8B0`'s first line
        // (`testb $4, setting_38545`, NETHERW.EXE 0x920C1 — round 147's
        // `MGC_NO_MC2_REPLAY_XP_GATE`) means a replayed level accrues NO
        // spell XP, so the local human's 26 `xp_vol` accumulators
        // (player block +0x6B1) never move for the whole take.
        let local = u16_(&image, m2::LOCAL_PLAYER) as usize;
        let b = m2::PLAYERS + local * m2::PLAYER_STRIDE;
        let mut xp = [0i32; 26];
        for (s, v) in xp.iter_mut().enumerate() {
            *v = i32_(&image, b + 0x6B1 + s * 4);
        }
        xp_moved |= prev_xp.is_some_and(|p| p != xp);
        prev_xp = Some(xp);
    }
    // No scroll anywhere in the take. "Returns false, the gate has no
    // other in-sim consumer" stood here until round 147 landed the XP
    // half of the gate and made it false: measured over the 40-take
    // corpus, retail's `xp_vol` moves on 597..8,323 boundaries of every
    // take the scroll witness calls un-replayed and on ZERO of the six
    // it calls replayed — and on zero of exactly three scroll-less
    // takes, mc2l19-taketwo, mc2l22 and mc2l6-rival-spells-galore
    // (second visits all), where the ungated port credited XP retail
    // never did: 12,267 pair-mode `xp_vol` rows, 1.1M in free run. A
    // take whose human never earns XP reads "replayed" here too, which
    // is harmless: with no scroll and no award the gate has nothing
    // left to decide.
    Ok(prev_xp.is_some() && !xp_moved)
}

/// Decode the full MC2 retail closure from a raw struct image.
pub fn decode_retail_mc2(d: &[u8]) -> Result<RetailMc2, String> {
    if d.len() != MC2_STRUCT_SIZE {
        return Err(format!(
            "MC2 struct image is {} bytes, want {MC2_STRUCT_SIZE}",
            d.len()
        ));
    }
    // Entity stacks: pointer cells → slots, off ONE pool base
    // recovered from the snapshot's own pool image (`mc2_pool_base`)
    // — both stacks index the same pool, and a per-stack guess is
    // ambiguous by construction.
    let pool_base = mc2_pool_base(d);
    let pcount = u16_(d, m2::LOCAL_PLAYER + 2);
    let mut spawn_ord = [0u8; 29];
    spawn_ord.copy_from_slice(&d[0x10..0x10 + 29]);
    Ok(RetailMc2 {
        rand: u32_(d, m2::RNG),
        vortex: u16_(d, 0x31),
        fire_col: u16_(d, 0x33),
        local_player: u16_(d, m2::LOCAL_PLAYER),
        player_count: pcount,
        spawn_ord,
        players: (0..pcount.min(8))
            .map(|i| decode_retail_player_mc2(d, i))
            .collect(),
        ents: (0..m2::ENT_COUNT as u16)
            .map(|s| decode_retail_ent_mc2(d, s))
            .collect(),
        free_stack: mc2_stack(d, 0x35, 0x246, pool_base),
        recycle_stack: mc2_stack(d, 0x11E6, 0x11EA, pool_base),
        level: u16_(d, m2::POOL + m2::ENT_COUNT * m2::ENT_STRIDE + 2),
        base160: mc2_base160(d, pool_base),
        save_stamp: u32_(d, 0x36DF6),
        things: (0..1200)
            .map(|i| {
                let b = 0x30311 + i * 20;
                let mut row = [0u16; 10];
                for (w, cell) in row.iter_mut().enumerate() {
                    *cell = u16_(d, b + w * 2);
                }
                row
            })
            .collect(),
        stage_binds: {
            let mut sb = [(0u8, 0u8, None); 8];
            for (i, row) in sb.iter_mut().enumerate() {
                let b = 0x3654C + i * 10;
                let (kind, flags) = (d[b], d[b + 1]);
                let un = u32_(d, b + 6);
                let slot = match kind {
                    // Kinds 1/2/3/4 store the bound ENTITY POINTER
                    // (sub_58DA0's ptr0x6E8E arms); kind 6 stores
                    // the slot index directly (`a2x − struct_0x6E8E`).
                    1..=4 => pool_base.and_then(|base| {
                        let off = un.wrapping_sub(base);
                        let s = off / m2::ENT_STRIDE as u32;
                        (off % m2::ENT_STRIDE as u32 == 0 && s != 0 && s < m2::ENT_COUNT as u32)
                            .then_some(s as u16)
                    }),
                    6 => (un != 0 && un < m2::ENT_COUNT as u32).then_some(un as u16),
                    _ => None,
                };
                *row = (kind, flags, slot);
            }
            sb
        },
        objectives: {
            let mut ob = [[0u8; 11]; 8];
            for (i, row) in ob.iter_mut().enumerate() {
                row.copy_from_slice(&d[0x3659C + i * 11..0x3659C + i * 11 + 11]);
            }
            ob
        },
        doom_beam: u16_(d, 0x36546),
        stagevars: {
            let mut sv = [[0u8; 8]; 11];
            for (i, row) in sv.iter_mut().enumerate() {
                row.copy_from_slice(&d[0x365F4 + i * 8..0x365F4 + i * 8 + 8]);
            }
            sv
        },
        stagevar_watch: {
            let mut w = [0u16; 11];
            for (i, cell) in w.iter_mut().enumerate() {
                let row = 0x365F4 + i * 8;
                // Only the kinds that BIND a pointer (pass 3 of
                // `sub_12100`, EF:4743-59), and only with `&2` clear —
                // a `&2` row's union is a subtype, not a pointer.
                if !matches!(d[row] & 0xF, 3 | 4 | 5 | 8 | 9) || d[row + 1] & 2 != 0 {
                    continue;
                }
                let p = u32_(d, row + 4);
                let Some(base) = pool_base else { continue };
                // `v12x > Entities_EA3E4[0]` — retail's own guard, plus
                // the pool ceiling `sub_12780` spells out (EF:5198).
                if p <= base || p >= base + (m2::ENT_COUNT * m2::ENT_STRIDE) as u32 {
                    continue;
                }
                let off = p - base;
                if off % m2::ENT_STRIDE as u32 == 0 {
                    *cell = (off / m2::ENT_STRIDE as u32) as u16;
                }
            }
            w
        },
    })
}

/// A stack's live pointer cells (`top` = index of the last cell,
/// −1 = empty). Raw guest pointers — see [`mc2_pool_base`].
fn mc2_stack_cells(d: &[u8], top_off: usize, cells_off: usize) -> Vec<u32> {
    let top = i32_(d, top_off) as i64;
    if !(0..m2::ENT_COUNT as i64).contains(&top) {
        return Vec::new();
    }
    (0..=top as usize)
        .map(|i| u32_(d, cells_off + i * 4))
        .collect()
}

fn mc2_class_at(d: &[u8], slot: usize) -> u8 {
    d[m2::POOL + slot * m2::ENT_STRIDE + m2::ENT_CLASS]
}

/// `byte[2]` of the flag dword at +0x0C — the SACRIFICABLE bit's home
/// (`struct_byte_0xc_12_15.byte[2] & 2`).
fn mc2_flag_byte2_at(d: &[u8], slot: usize) -> u8 {
    d[m2::POOL + slot * m2::ENT_STRIDE + 0x0E]
}

/// The one base under which every cell of `cells` decodes to a slot in
/// `1..1000` whose pool record is free (`want_free`) — or SACRIFICABLE
/// (`class != 0 && byte[2] & 2`), for the recycle stack's live victims. `None` when the cells are
/// unaligned, when nothing validates, or when the answer is NOT
/// unique (callers then keep the stack empty and let the consumer's
/// own free-list census take over).
fn mc2_base_from_cells(d: &[u8], cells: &[u32], want_free: bool) -> Option<u32> {
    let stride = m2::ENT_STRIDE as i64;
    let first = *cells.first()? as i64;
    // Cell k's slot is `delta_k + s` for one unknown `s` (cell 0's own
    // slot). Alignment does not depend on `s`, so every in-range
    // candidate is stride-clean and they form ONE contiguous interval
    // — only the pool image discriminates inside it.
    let mut deltas = Vec::with_capacity(cells.len());
    for &p in cells {
        let rel = p as i64 - first;
        if rel % stride != 0 {
            return None;
        }
        deltas.push(rel / stride);
    }
    // Slot 0 is the reserved null record and is never stacked.
    let lo = 1 - deltas.iter().copied().min()?;
    let hi = (m2::ENT_COUNT as i64 - 1) - deltas.iter().copied().max()?;
    let mut found = None;
    for s in lo..=hi {
        let hit = deltas.iter().all(|&k| {
            let slot = (k + s) as usize;
            if want_free {
                mc2_class_at(d, slot) == 0
            } else {
                // ⭐ THE VICTIM STACK'S CELLS ARE SACRIFICABLE, NOT
                // MERELY OCCUPIED. `sub_49F90` (Level.cpp:1289 /
                // NETHERW.EXE 0x6E819 `testb $0x2,0xe(%eax)`) pushes a
                // record ONLY when `byte[2] & 2` is set, so that is the
                // predicate the base has to satisfy. "Occupied" alone
                // is useless on the snapshots this path exists for: a
                // FULL pool makes ~every candidate shift validate, the
                // recovery reports AMBIGUOUS, and the stack decodes
                // EMPTY on exactly the frames that have victims.
                mc2_class_at(d, slot) != 0 && mc2_flag_byte2_at(d, slot) & 2 != 0
            }
        });
        if hit {
            if found.is_some() {
                return None;
            }
            found = Some(s);
        }
    }
    u32::try_from(first - found? * stride).ok()
}

/// The guest address of the MC2 entity pool. `D41A0_0` is a static
/// global, but DOS/4GW's load delta makes the guest base run-specific,
/// so it is recovered per snapshot — VALIDATED AGAINST THE POOL IMAGE.
///
/// Geometry alone does NOT pin it: every candidate `cells[0] − s·168`
/// keeps every cell stride-aligned (they are all pool pointers), so
/// the only constraint the pointers give is "max index < 1000", i.e.
/// the highest cell ↦ slot 999. The moment the TOP pool slots are in
/// use — and therefore absent from the free stack — that guess
/// inflates EVERY decoded slot by a constant shift (measured on
/// mc2l24: 14,219 of 69,221 snapshots, shifts 1..993, up to 43% of the
/// cells landing on live records). The pool image pins it instead:
/// retail's frame-top reap zeroes `class` before pushing
/// (`sub_57F20`), so every free-stack cell must land on a `class == 0`
/// record. That base is unique on every MC2 snapshot in the corpus
/// (104,824 across mc2l0/l4/l30/l24) and the decoded set is then
/// EXACTLY the class-0 slots minus slot 0 on all of them. Independent
/// corroboration: the recovered base is `base160 + 736_026` in every
/// one of those snapshots (both are statics in the same image, so
/// their distance is a build constant) — a cross-check, not the
/// recovery, since the constant is per-build.
///
/// The recycle stack shares this base: its cells are LIVE victims, so
/// they validate against occupied records instead (never a class-0
/// one, corpus-wide) — recovering it per-stack decoded mc2l4's
/// recycle cells onto bogus free slots.
fn mc2_pool_base(d: &[u8]) -> Option<u32> {
    let free = mc2_stack_cells(d, 0x35, 0x246);
    if let Some(b) = mc2_base_from_cells(d, &free, true) {
        return Some(b);
    }
    // ⭐⭐⭐ POOL FULL (EMPTY FREE STACK): the live-victim stack is the
    // only pointer set left — and this path is NOT theoretical, it is
    // the only path on every frame that actually sacrifices. mc2l22
    // t=10030 is the witness: 999 live records, `dword_0x35` = -1 and
    // `dword_0x11e6` = 66, i.e. a 67-deep victim stack that the old
    // "occupied" validator could not pin (with 999 of 1000 records
    // occupied, many shifts validate ⇒ AMBIGUOUS ⇒ None) — so BOTH
    // stacks decoded empty and every consumer read "retail's recycle
    // list is empty" on precisely the frames where retail was seizing
    // from it. The sacrificable predicate in `mc2_base_from_cells`
    // pins it: the 67 cells decode to slots 854..998 + 211, retail
    // pops all 67 during the tick, and t=10031 records `dword_0x11e6`
    // = -1 exactly.
    if !mc2_full_pool_victims() {
        return None;
    }
    let recycle = mc2_stack_cells(d, 0x11E6, 0x11EA);
    mc2_base_from_cells(d, &recycle, false)
}

/// THE RECORDED VICTIM STACK IS NEVER EMPTY ON A FULL-POOL FRAME —
/// the decoder simply could not read it. [`mc2_pool_base`] recovers
/// the MC2 pool base from the FREE stack's pointer cells, but a full
/// pool leaves that stack empty, and the live-victim fallback used to
/// validate a candidate base with "every cell lands on an OCCUPIED
/// record" — which 999-of-1000 occupancy satisfies for many shifts,
/// so the recovery came back AMBIGUOUS and both stacks decoded EMPTY
/// on exactly the frames that sacrifice. `sub_49F90` only ever pushes
/// `byte[2] & 2` records (`NETHERW.EXE` 0x6E819 `testb $0x2,0xe(%eax)`,
/// inside the descending 999 -> 1 scan at 0x6E7CC `mov $0x3e7,%ebx` /
/// 0x6E846 `dec %ebx`, with the ghost reap at 0x6E7A3
/// `testb $0x4,0xd(%ebx)`), so the SACRIFICABLE predicate is the right
/// validator and it is unique.
///
/// `MGC_NO_MC2_SAC_BIT=1` restores the pre-dig decode. Measured on
/// mc2l22, ONE binary: 10,427 -> 6,204 dirty CSV rows (-40.5%), 10
/// pairs better and ZERO worse; pair 10030 goes BIT-CLEAN, recovering
/// retail's exact 67-deep stack where the port had seized 0.
fn mc2_full_pool_victims() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *V.get_or_init(|| std::env::var_os("MGC_NO_MC2_SAC_BIT").is_none())
}

/// ⭐ **DID RETAIL'S LEVEL-START CHECKPOINT AUTOSAVE RUN INSIDE THE
/// PAIR `pre → post`?** Read off the capture, never declared: the
/// save's stamp ([`RetailMc2::save_stamp`]) is zero in `pre` and set
/// in `post`.
///
/// `sub_57640` has ONE caller, `PaletteChanges_47760`'s case 2 (remc2
/// EventsFunctions.cpp, the statement after `sub_47650(0x300)`), and
/// `PaletteChanges_47760` is the FIRST call of the frame
/// (`DrawAndEventsInGame_47560`), ahead of `PlayerEvents_51BB0` and
/// `UpdateEntities_57730`. The fade counts 0, 1, 2 from the level's
/// first frame, so a fresh boot saves at the top of frame 3 and the
/// record of game turn 3 is the first to carry the stamp — measured
/// on all 36 saving whole takes of the MC2 corpus (2026-09-28: zero
/// at records 0 and 1, `0x2A93AC` from record 2). The four takes whose
/// session had latched `setting_38545 & 0x80` before the level began
/// (mc2l30-new, mc2l31, mc2l32, mc2l33) carry the stamp from record 0
/// and never save.
///
/// The latch itself lives in `x_D41A0_BYTEARRAY_4_struct`, which no
/// recording holds; the stamp is its witness inside `D41A0_0`. It
/// lives here, beside the decoder, because every retail driver needs
/// it (the [`mc2_take_replayed`] lesson).
pub fn mc2_autosave_lands(pre: &RetailMc2, post: &RetailMc2) -> bool {
    pre.save_stamp == 0 && post.save_stamp != 0
}

/// The distance between the two statics `dword_0x36DF6` (the saved
/// `&str_D7BD6[59]`) and the entity pool `D41A0_0`, measured on the
/// GOG build: `pool_base − base160`. It is a BUILD constant, not a
/// run constant — DOS/4GW's load delta moves both together — and
/// [`mc2_pool_base`]'s doc already records it as the cross-check that
/// holds on all 104,824 sampled MC2 snapshots. Here it is the
/// RECOVERY, guarded by a validation pass over the pool's own row
/// pointers.
const MC2_BASE160_TO_POOL: u32 = 736_026;

/// ⭐⭐⭐ **`dword_0x36DF6` IS WRITTEN ONLY BY RETAIL'S TWO SAVE
/// PATHS, SO IT IS ZERO IN A CAPTURE TAKEN BEFORE THE FIRST SAVE —
/// AND A ZERO BASE SILENTLY STAMPS THE STAND-IN ROW 59 ON THE WHOLE
/// POOL.**
///
/// Every `ptr_a0 → absolute behaviour row` decode runs through
/// retail's own load fixup `(ptr − base160)/34 + 59`
/// (`conformance::decode_row156`; remc2 Level.cpp:1264-65 — resolve
/// by the EXE, below). With `base160 = 0` the quotient is ~82,000
/// steps, so the decode returns `None` for EVERY live record and the
/// importer falls back to the stand-in row 59 — `str_D7BD6[59]` =
/// `(v_2 56, v_12 0, v_14 −4, v_16 256, v_22 3072, v_26 50)` — for
/// the entire pool.
///
/// ⚠ IT IS NOT A RUNTIME GLOBAL. The shipped `NETHERW.EXE` has
/// exactly THREE references to `+0x36df6` (file = VA + 0x24800), and
/// two of them are the identical store `c7 80 f6 6d 03 00 ac 83 00
/// 00` = `movl $0x83ac,0x36df6(%eax)` with `eax = [0x41a0]` =
/// `&D41A0_0` — at VA **0x54F4E** inside `SaveSMAPSLEVmovie2_54F00`
/// and VA **0x552A1** inside `SaveLevelSLEV_55250`, retail's two
/// in-game SAVE routines (remc2 EventsFunctions.cpp `//----- \
/// (00054F00)`, Level.cpp `SaveLevelSLEV_55250`). The immediate
/// `0x83ac` IS `&str_D7BD6[59]`: `0x83ac − 34·59 = 0x7BD6`. The third
/// reference is the LOAD fixup's read, `8b 98 f6 6d 03 00` =
/// `mov 0x36df6(%eax),%ebx` at VA **0x576CB**. Nothing in the tick
/// loop touches it, so a capture whose process has not yet saved the
/// level reads whatever was there — zero.
///
/// WITNESS (`mc2l22-new.mgcr`, the ONLY take in the corpus whose
/// record 0 carries a zero here — all 39 other MC2 takes read
/// 2,790,316 at t=0, and this one reads 2,790,316 from record 1 on):
/// the seed anchor imported **645 of 645** live records on row 59 and
/// the very first graded boundary broke with 146 field rows, 0
/// missing/extra, 0 rng, 0 pose. The signature is the stand-in row's
/// own constants: every live `(5,2)` (really row 73, `v_12 51`,
/// `v_14 −32`) stepped `z −= 4` with NO hover clamp instead of
/// settling to `ground + 51` — slot 17 sat at
/// `ground(53438,45426) + 51 = 4019` in retail for t=0..3 while the
/// port sank it to 4015, and slots 15..46 each moved EXACTLY
/// `z0 − 4`. The `heading` rows are the same row's `v_2` turn cap
/// (56 instead of 113) and the `rand`/`action45` rows its decision
/// constants. Record 1 already carries the true base, which is why
/// the take then runs 2,660 boundaries bit-exact from the re-anchor
/// at t=1, and why the certified sibling `mc2l22.mgcr` — the same
/// level, the same opening, captured 7 ticks later — never saw it.
///
/// The recovery is [`mc2_pool_base`]'s own cross-check run backwards:
/// both globals are statics in one image, so their distance is a
/// build constant ([`MC2_BASE160_TO_POOL`]), and the pool base is
/// itself recovered per snapshot and VALIDATED against the pool
/// image. The candidate is then validated a second time here against
/// the very pointers it is about to decode: every live record's
/// `ptr_a0` must be an exact 34-byte step from it inside
/// `str_D7BD6`'s 157 rows. A capture that fails that check keeps the
/// recorded zero and the old fallback.
///
/// `MGC_NO_MC2_BASE160_RECOVER=1` restores the pre-dig decode.
fn mc2_base160(d: &[u8], pool_base: Option<u32>) -> u32 {
    let saved = u32_(d, 0x36DF6);
    if saved != 0 || !mc2_base160_recover() {
        return saved;
    }
    let Some(cand) = pool_base.and_then(|p| p.checked_sub(MC2_BASE160_TO_POOL)) else {
        return saved;
    };
    // The same predicate `decode_row156` applies, over every LIVE
    // record: an exact 34-byte step landing inside `str_D7BD6[157]`.
    let mut live = 0usize;
    for slot in 1..m2::ENT_COUNT {
        let o = m2::POOL + slot * m2::ENT_STRIDE;
        if u8_(d, o + m2::ENT_CLASS) == 0 {
            continue;
        }
        let dlt = u32_(d, o + 0xA0).wrapping_sub(cand) as i32;
        if dlt % 34 != 0 || !(-59..98).contains(&(dlt / 34)) {
            return saved;
        }
        live += 1;
    }
    if live == 0 { saved } else { cand }
}

/// A/B kill switch for the zero-`base160` recovery above.
fn mc2_base160_recover() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *V.get_or_init(|| std::env::var_os("MGC_NO_MC2_BASE160_RECOVER").is_none())
}

/// Decode an MC2 entity stack (top dword + guest-pointer cells into
/// the pool) against a recovered pool `base` ([`mc2_pool_base`]).
/// Returns slots bottom-up (last = next allocation).
fn mc2_stack(d: &[u8], top_off: usize, cells_off: usize, base: Option<u32>) -> Vec<u16> {
    let stride = m2::ENT_STRIDE as u32;
    let Some(base) = base else { return Vec::new() };
    mc2_stack_cells(d, top_off, cells_off)
        .iter()
        .filter_map(|&p| {
            let rel = p.wrapping_sub(base);
            (rel % stride == 0 && rel / stride < m2::ENT_COUNT as u32)
                .then_some((rel / stride) as u16)
        })
        .collect()
}

/// Decode the full MC1 retail closure from a raw struct image.
pub fn decode_retail_mc1(d: &[u8]) -> Result<RetailMc1, String> {
    if d.len() != MC1_STRUCT_SIZE {
        return Err(format!(
            "MC1 struct image is {} bytes, want {MC1_STRUCT_SIZE}",
            d.len()
        ));
    }
    let mut spawn_count = [0u8; 20];
    spawn_count.copy_from_slice(&d[12..32]);
    // Free/recycle stacks: pointer cells → slots. The struct's heap
    // guest base is fixed (0x1DE40, both builds); a cell that does
    // not convert cleanly ends the stack (stale garbage sits above
    // the live top from earlier pops).
    const STRUCT_GUEST: u32 = 0x1DE40;
    let cell_slot = |ptr: u32| -> Option<u16> {
        let rel = ptr.checked_sub(STRUCT_GUEST + m1::POOL as u32)?;
        (rel % m1::ENT_STRIDE as u32 == 0 && (rel / m1::ENT_STRIDE as u32) < 1000)
            .then_some((rel / m1::ENT_STRIDE as u32) as u16)
    };
    let stack = |top: i64, cells_off: usize| -> Vec<u16> {
        if !(0..1000).contains(&top) {
            return Vec::new();
        }
        (0..=top as usize)
            .filter_map(|i| cell_slot(u32_(d, cells_off + i * 4)))
            .collect()
    };
    let free_stack = stack(u32_(d, 40) as i64, 593);
    let recycle_stack = stack(i32_(d, 4_593) as i64, 4_597);
    Ok(RetailMc1 {
        rand: u32_(d, m1::RNG),
        local_player: u16_(d, m1::LOCAL_PLAYER),
        player_count: u16_(d, m1::LOCAL_PLAYER + 2),
        spawn_count,
        wizards: (0..m1::WIZARD_COUNT as u16)
            .map(|i| decode_retail_wizard_mc1(d, i))
            .collect(),
        ents: (0..m1::ENT_COUNT as u16)
            .map(|s| decode_retail_ent_mc1(d, s))
            .collect(),
        free_stack,
        recycle_stack,
        level: u16_(d, 232_707),
        erupting: u16_(d, 36),
        plume: u16_(d, 38),
    })
}

// --------------------------------------------------------- terrain (format 2)

/// One record's raw terrain channel. `base` is the full plane set (the
/// take's FIRST record only — the t=0 image, which doubles as the
/// stock-bake validator); `delta` is the changes since the PREVIOUS
/// RECORD — not the previous tick: whatever a `t` gap edited is simply
/// contained in the next record's delta, self-healing by construction.
/// An absent channel on a record = empty delta.
#[derive(Debug, Clone, Default)]
pub struct TerrainBlock {
    pub base: Option<Vec<u8>>,
    pub delta: Option<Vec<u8>>,
}

/// Decode a delta blob: per declared plane (in header order), a u32 LE
/// count then `count × (u16 LE cell, u8 value)`. Trailing bytes, a
/// truncated stream, or an out-of-range cell are hard errors — a torn
/// blob must never half-apply.
pub fn decode_terrain_delta(
    blob: &[u8],
    plane_count: usize,
    cells: usize,
) -> Result<Vec<Vec<(u16, u8)>>, String> {
    let mut out = Vec::with_capacity(plane_count);
    let mut o = 0usize;
    for p in 0..plane_count {
        if blob.len() < o + 4 {
            return Err(format!("terrain delta: plane {p} count truncated"));
        }
        let n = u32_(blob, o) as usize;
        o += 4;
        if blob.len() < o + n * 3 {
            return Err(format!("terrain delta: plane {p} entries truncated"));
        }
        let mut plane = Vec::with_capacity(n);
        for i in 0..n {
            let cell = u16_(blob, o + i * 3);
            let val = blob[o + i * 3 + 2];
            if (cell as usize) >= cells {
                return Err(format!(
                    "terrain delta: plane {p} cell {cell} out of range (< {cells})"
                ));
            }
            plane.push((cell, val));
        }
        o += n * 3;
        out.push(plane);
    }
    if o != blob.len() {
        return Err(format!(
            "terrain delta: {} trailing bytes after {plane_count} planes",
            blob.len() - o
        ));
    }
    Ok(out)
}

/// Encode a delta blob — the exact inverse of [`decode_terrain_delta`]
/// (the recorder's Python emitter mirrors this layout byte for byte).
pub fn encode_terrain_delta(planes: &[Vec<(u16, u8)>]) -> Vec<u8> {
    let mut out = Vec::new();
    for plane in planes {
        out.extend_from_slice(&(plane.len() as u32).to_le_bytes());
        for &(cell, val) in plane {
            out.extend_from_slice(&cell.to_le_bytes());
            out.push(val);
        }
    }
    out
}

/// The streaming terrain accumulator: feed every record's
/// [`TerrainBlock`] in order and the running plane images stay
/// current in O(delta) per record. A consumer that starts mid-take
/// (no base seen) still accumulates, but [`TerrainImage::based`]
/// stays false — the planes are then relative to an unknown origin
/// and must not be compared absolutely.
#[derive(Debug, Clone)]
pub struct TerrainImage {
    decl: TerrainDecl,
    planes: Vec<Vec<u8>>,
    based: bool,
}

impl TerrainImage {
    pub fn new(decl: &TerrainDecl) -> TerrainImage {
        TerrainImage {
            decl: decl.clone(),
            planes: vec![vec![0u8; decl.cells()]; decl.planes.len()],
            based: false,
        }
    }

    /// Apply one record's channel (base and/or delta, base first).
    pub fn apply(&mut self, block: &TerrainBlock) -> Result<(), String> {
        let cells = self.decl.cells();
        if let Some(base) = &block.base {
            let want = cells * self.planes.len();
            if base.len() != want {
                return Err(format!(
                    "terrain base is {} bytes, want {want} ({} planes × {cells})",
                    base.len(),
                    self.planes.len()
                ));
            }
            for (i, plane) in self.planes.iter_mut().enumerate() {
                plane.copy_from_slice(&base[i * cells..(i + 1) * cells]);
            }
            self.based = true;
        }
        if let Some(delta) = &block.delta {
            let decoded = decode_terrain_delta(delta, self.planes.len(), cells)?;
            for (plane, edits) in self.planes.iter_mut().zip(&decoded) {
                for &(cell, val) in edits {
                    plane[cell as usize] = val;
                }
            }
        }
        Ok(())
    }

    /// Whether a base image anchored this accumulator (absolute
    /// values are only meaningful once true).
    pub fn based(&self) -> bool {
        self.based
    }

    /// `MGC_TERRAIN_DELTA_DUMP=t0:t1` — print a record's delta rows
    /// (plane, (x,y), old→new) BEFORE they apply: the truth channel's
    /// own changelog, the only view of WHICH cells retail wrote on a
    /// tick (a cell trace shows watched values, never the changed
    /// set). Call right before [`TerrainImage::apply`].
    pub fn dump_delta(&self, block: &TerrainBlock, t: u64) {
        let Ok(v) = std::env::var("MGC_TERRAIN_DELTA_DUMP") else {
            return;
        };
        let Some((a, b)) = v.split_once(':') else {
            return;
        };
        let (Ok(t0), Ok(t1)) = (a.parse::<u64>(), b.parse::<u64>()) else {
            return;
        };
        if t < t0 || t > t1 {
            return;
        }
        let Some(delta) = &block.delta else { return };
        let Ok(rows) = decode_terrain_delta(delta, self.planes.len(), self.decl.cells()) else {
            return;
        };
        for (pi, plane) in rows.iter().enumerate() {
            for &(cell, val) in plane {
                eprintln!(
                    "[tdelta] t={t} plane={} cell=({},{}) {}->{val}",
                    self.decl.planes[pi],
                    cell & 0xFF,
                    cell >> 8,
                    self.planes[pi][cell as usize],
                );
            }
        }
    }

    /// The running image of a declared plane, by name.
    pub fn plane(&self, name: &str) -> Option<&[u8]> {
        let i = self.decl.planes.iter().position(|p| p == name)?;
        Some(&self.planes[i])
    }

    /// The measured height/type planes — plus the cave CEILING when
    /// the take declares it — once the accumulator is anchored. A
    /// mid-stream start without the base yields None: relative-only
    /// planes must never be installed as absolute terrain.
    pub fn measured(&self) -> Option<(&[u8], &[u8], Option<&[u8]>, Option<&[u8]>)> {
        if !self.based {
            return None;
        }
        Some((
            self.plane("height")?,
            self.plane("type")?,
            self.plane("ceiling"),
            self.plane("angle"),
        ))
    }

    pub fn decl(&self) -> &TerrainDecl {
        &self.decl
    }

    /// The running plane set as ONE blob in declaration order — the
    /// exact layout of a record's `base_b64`, so a stream can be
    /// re-based mid-take (`mgc-conform slice` materialises the planes
    /// at the cut into the slice's first record). `None` until a base
    /// has been seen: relative-only planes must never be written as
    /// a base.
    pub fn base_blob(&self) -> Option<Vec<u8>> {
        if !self.based {
            return None;
        }
        Some(self.planes.concat())
    }
}

// ------------------------------------------------------ port recordings

/// Base64 (standard alphabet) — the channel encoding every b64 field
/// of the format uses, exposed for header builders/consumers (the
/// port recorder's `start_mgcs_b64`).
pub fn b64_encode(data: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(data)
}

pub fn b64_decode(s: &str) -> Result<Vec<u8>, String> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(s)
        .map_err(|e| format!("bad base64: {e}"))
}

fn is_false(v: &bool) -> bool {
    !*v
}
fn is_zero_f32(v: &f32) -> bool {
    *v == 0.0
}
fn is_zero_i16(v: &i16) -> bool {
    *v == 0
}

/// The `channels.input:"exact"` record payload — the serialization
/// mirror of the sim's `FlightInput` (the Rust type is normative by
/// reference, docs/RECORDING.md "The input channel"; raw spell ids
/// stand in for `SpellId`). Every field is default-skipped so an idle
/// tick serializes to `{}` — port recordings stay tiny.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct PortInput {
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub thrust: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub strafe: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub lift: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub yaw_delta: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub pitch_delta: f32,
    #[serde(default, skip_serializing_if = "is_zero_i16")]
    pub stick_x: i16,
    #[serde(default, skip_serializing_if = "is_zero_i16")]
    pub stick_y: i16,
    #[serde(default, skip_serializing_if = "is_false")]
    pub fire_left: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub fire_right: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equip_left: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equip_right: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mc2_select: Option<(u8, u8, u8)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spell_ring: Option<(u8, u8)>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub full_stop: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub respawn: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub demolish: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub barrel_roll: bool,
    /// `thrust`/`strafe` are a gamepad stick's deflection
    /// (`FlightInput::analog`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub analog: bool,
    #[serde(default, skip_serializing_if = "is_zero_i16")]
    pub raw_dx: i16,
    /// The replay exact move byte (retail `dw_0` bits) — written by
    /// transcoders, never by live play.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mc1_move_byte: Option<u8>,
    /// MC2's absolute cruise command (`FlightInput::mc2_cmd_speed`);
    /// the recovery sets it on every MC2 pair, so a take without it
    /// cannot reproduce an MC2 run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mc2_cmd_speed: Option<i16>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub mc2_park: bool,
    /// Shift+K. MC1 pairs recover it from the state witness
    /// ([`crate::recover::RecoveredPair::suicide`] — life > 0 →
    /// exactly −1, no fresh knock); a `--record` session that omitted
    /// it lost the player's own suicide.
    #[serde(default, skip_serializing_if = "is_false")]
    pub suicide: bool,
    /// A retail CHEAT sub-code ([`crate::recover::Cheat::code`]), for
    /// transcoding a cheated retail take (`--replay --record`). The
    /// cheat mutates the world, so a transcode that dropped it would
    /// produce an input-only take that cannot reproduce its own source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cheat: Option<u8>,
}

/// The `.mgcr` WRITER (the port recorder's sink; the retail twin is
/// `tools/mc_dosbox_recorder.py::RecordSink`). Same container law as
/// the reader: zstd-compressed JSONL, except a `.jsonl` path stays
/// plain for greppability. The header value is written verbatim as
/// line 1; every record is one line. Flushed every 32 records so a
/// crash loses at most a tail.
pub struct RecordingWriter {
    out: WriterOut,
    pending: u32,
    records: u64,
}

enum WriterOut {
    Plain(std::io::BufWriter<std::fs::File>),
    Zstd(zstd::stream::write::Encoder<'static, std::fs::File>),
}

impl RecordingWriter {
    pub fn create(path: &std::path::Path, header: &serde_json::Value) -> Result<Self, String> {
        Self::create_with_level(path, header, 9)
    }

    /// [`Self::create`] at an explicit zstd level. The recorders keep 9
    /// (a take is written once and read hundreds of times); a temporary
    /// slice wants a fast level — it is read a few times and thrown
    /// away, and level 9 on a 1 GB inflated window is most of the cut.
    pub fn create_with_level(
        path: &std::path::Path,
        header: &serde_json::Value,
        level: i32,
    ) -> Result<Self, String> {
        let file = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let plain = path.extension().and_then(|e| e.to_str()) == Some("jsonl");
        let out = if plain {
            WriterOut::Plain(std::io::BufWriter::new(file))
        } else {
            let enc = zstd::stream::write::Encoder::new(file, level)
                .map_err(|e| format!("{}: zstd: {e}", path.display()))?;
            WriterOut::Zstd(enc)
        };
        let mut w = RecordingWriter {
            out,
            pending: 0,
            records: 0,
        };
        w.write_line(header)?;
        Ok(w)
    }

    fn write_line(&mut self, v: &serde_json::Value) -> Result<(), String> {
        let line = serde_json::to_string(v).map_err(|e| e.to_string())?;
        self.write_text(&line)
    }

    fn write_text(&mut self, line: &str) -> Result<(), String> {
        let go = |w: &mut dyn std::io::Write| -> std::io::Result<()> {
            w.write_all(line.as_bytes())?;
            w.write_all(b"\n")
        };
        match &mut self.out {
            WriterOut::Plain(w) => go(w),
            WriterOut::Zstd(w) => go(w),
        }
        .map_err(|e| e.to_string())
    }

    /// Append one tick record; flushes every 32.
    pub fn write_record(&mut self, v: &serde_json::Value) -> Result<(), String> {
        self.write_line(v)?;
        self.count_record()
    }

    /// Append one tick record given as its JSON line (no newline) —
    /// the slice writer's byte-for-byte copy of a source row.
    pub fn write_raw(&mut self, line: &str) -> Result<(), String> {
        self.write_text(line)?;
        self.count_record()
    }

    fn count_record(&mut self) -> Result<(), String> {
        use std::io::Write as _;
        self.records += 1;
        self.pending += 1;
        if self.pending >= 32 {
            self.pending = 0;
            match &mut self.out {
                WriterOut::Plain(w) => w.flush(),
                WriterOut::Zstd(w) => w.flush(),
            }
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Records written so far (header excluded).
    pub fn records(&self) -> u64 {
        self.records
    }

    /// Finish the stream (zstd frame end + flush).
    pub fn finish(self) -> Result<(), String> {
        use std::io::Write as _;
        match self.out {
            WriterOut::Plain(mut w) => w.flush().map_err(|e| e.to_string()),
            WriterOut::Zstd(w) => {
                let mut f = w.finish().map_err(|e| e.to_string())?;
                f.flush().map_err(|e| e.to_string())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A zeroed MC2 snapshot with a synthetic pool: every slot LIVE
    /// (class 1) except `free`, and the two stacks written as guest
    /// pointers off `base`.
    fn mc2_snapshot(base: u32, free: &[u16], stack: &[u16], recycle: &[u16]) -> Vec<u8> {
        let mut d = vec![0u8; MC2_STRUCT_SIZE];
        for slot in 1..m2::ENT_COUNT {
            d[m2::POOL + slot * m2::ENT_STRIDE + m2::ENT_CLASS] = 1;
        }
        for &s in free {
            d[m2::POOL + s as usize * m2::ENT_STRIDE + m2::ENT_CLASS] = 0;
        }
        let mut put = |top_off: usize, cells_off: usize, cells: &[u16]| {
            let top = cells.len() as i32 - 1;
            d[top_off..top_off + 4].copy_from_slice(&top.to_le_bytes());
            for (i, &s) in cells.iter().enumerate() {
                let p = base + s as u32 * m2::ENT_STRIDE as u32;
                d[cells_off + i * 4..cells_off + i * 4 + 4].copy_from_slice(&p.to_le_bytes());
            }
        };
        put(0x35, 0x246, stack);
        put(0x11E6, 0x11EA, recycle);
        d
    }

    /// The pool base comes from the POOL IMAGE, not from "the highest
    /// stacked cell is slot 999": with the top of the pool in use, the
    /// old max-index guess inflated every decoded slot by a constant.
    #[test]
    fn mc2_pool_base_is_pinned_by_the_free_records_not_the_max_index() {
        const BASE: u32 = 0x0012_0000;
        let free = [5u16, 100, 101, 700];
        // Retail pushes by descending scan, so the stack reads
        // bottom-up 700, 101, 100, 5 (5 pops next).
        let stack = [700u16, 101, 100, 5];
        let d = mc2_snapshot(BASE, &free, &stack, &[]);
        assert_eq!(mc2_pool_base(&d), Some(BASE));
        let st = decode_retail_mc2(&d).unwrap();
        assert_eq!(st.free_stack, stack);
        // Non-vacuity: the pre-fix recovery mapped the highest cell
        // (700) to slot 999, i.e. everything +299.
        let legacy: Vec<u16> = stack.iter().map(|s| s + 299).collect();
        assert_ne!(st.free_stack, legacy);
    }

    /// The stage bind table decodes against the SAME recovered pool
    /// base: kinds 1..=4 store a guest ENTITY POINTER in the union
    /// (converted to a slot), kind 6 stores the slot index raw, and
    /// the flags byte carries retail's own bound (&1) / force (&2)
    /// bits. Law B1 — without this `Mc2Stage::bound` was
    /// port-carried and dead on every anchored run.
    #[test]
    fn mc2_stage_binds_decode_against_the_pool_base() {
        const BASE: u32 = 0x0012_0000;
        let mut d = mc2_snapshot(BASE, &[5, 100, 101, 700], &[700, 101, 100, 5], &[]);
        // Row 0: kind 1, bound, pointer to slot 42.
        d[0x3654C] = 1;
        d[0x3654D] = 1;
        let p = BASE + 42 * m2::ENT_STRIDE as u32;
        d[0x3654C + 6..0x3654C + 10].copy_from_slice(&p.to_le_bytes());
        // Row 1: kind 6, force, slot stored raw.
        let b1 = 0x3654C + 10;
        d[b1] = 6;
        d[b1 + 1] = 2;
        d[b1 + 6..b1 + 10].copy_from_slice(&77u32.to_le_bytes());
        // Row 2: kind 1, UNBOUND (flags 0) with a garbage pointer.
        let b2 = 0x3654C + 20;
        d[b2] = 1;
        d[b2 + 6..b2 + 10].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
        let st = decode_retail_mc2(&d).unwrap();
        assert_eq!(st.stage_binds[0], (1, 1, Some(42)));
        assert_eq!(st.stage_binds[1], (6, 2, Some(77)));
        assert_eq!(
            st.stage_binds[2].2, None,
            "a misaligned pointer never mints a slot"
        );
    }

    /// ⭐⭐⭐ ROUND 143 — **A CAPTURE CAN BE MISSING A GLOBAL THE PORT
    /// NEEDS, AND A ZERO `base160` SILENTLY STAMPS THE STAND-IN ROW 59
    /// ON THE WHOLE POOL.** `dword_0x36DF6` is not a runtime global:
    /// the shipped `NETHERW.EXE` has exactly THREE references to it,
    /// two of which are the same store inside retail's two SAVE
    /// routines (VA 0x54F4E / 0x552A1, `movl $0x83ac,0x36df6(%eax)` —
    /// and `0x83ac − 34·59 = 0x7BD6` IS `&str_D7BD6[59]`), the third
    /// the load fixup's read at VA 0x576CB. Nothing in the tick loop
    /// touches it, so a take captured before its process ever saved
    /// the level reads ZERO — and with a zero base every
    /// `(ptr − base160)/34 + 59` decode is ~82,000 steps out of range,
    /// returns `None`, and the importer falls back to the stand-in row
    /// for EVERY live record.
    ///
    /// The recovery is [`mc2_pool_base`]'s own cross-check run
    /// backwards — both are statics in one image, so their distance is
    /// the build constant [`MC2_BASE160_TO_POOL`] — and the candidate
    /// is VALIDATED a second time against the very pointers it is
    /// about to decode. This test pins all four arms of that
    /// validation; the corpus witness is `mc2l22-new.mgcr`, the only
    /// take whose record 0 carries the zero (its seed imported 645 of
    /// 645 live records on row 59 and the first graded boundary broke
    /// with 146 `z`/`heading`/`rand` rows, 0 missing, 0 extra, 0 rng).
    ///
    /// `MGC_NO_MC2_BASE160_RECOVER=1` turns the recovery off and this
    /// test fails on its first assertion — the kill-switch proof.
    #[test]
    fn a_zero_base160_is_recovered_from_the_pool_base_and_validated() {
        const BASE: u32 = 0x0012_0000;
        let want = BASE - MC2_BASE160_TO_POOL;
        // Every live record's `ptr_a0` must be an exact 34-byte step
        // from the candidate, landing inside `str_D7BD6`'s 157 rows
        // (the decode's own `-59..98` window around row 59).
        let pool = |rows: &dyn Fn(usize) -> i32| -> Vec<u8> {
            let mut d = mc2_snapshot(BASE, &[5, 100, 101, 700], &[700, 101, 100, 5], &[]);
            for slot in 1..m2::ENT_COUNT {
                let o = m2::POOL + slot * m2::ENT_STRIDE;
                if d[o + m2::ENT_CLASS] == 0 {
                    continue;
                }
                let p = (want as i32 + 34 * rows(slot)) as u32;
                d[o + 0xA0..o + 0xA4].copy_from_slice(&p.to_le_bytes());
            }
            d
        };

        // A capture whose process never saved: the zero is recovered.
        let d = pool(&|slot| (slot % 157) as i32 - 59);
        assert_eq!(u32_(&d, 0x36DF6), 0, "the capture carries no base160");
        assert_eq!(
            mc2_base160(&d, Some(BASE)),
            want,
            "a zero base160 recovers from the pool base"
        );

        // A capture that DID save is authoritative — the recovery must
        // never second-guess a recorded value.
        let mut saved = pool(&|slot| (slot % 157) as i32 - 59);
        saved[0x36DF6..0x36DFA].copy_from_slice(&0x1234_5678u32.to_le_bytes());
        assert_eq!(
            mc2_base160(&saved, Some(BASE)),
            0x1234_5678,
            "a recorded base160 is taken verbatim"
        );

        // ONE record whose pointer is not an exact 34-step refuses the
        // whole candidate: a base that cannot decode the pool it is
        // about to be used on is not a base.
        let mut off_step = pool(&|slot| (slot % 157) as i32 - 59);
        let o = m2::POOL + 42 * m2::ENT_STRIDE;
        let bad = want.wrapping_add(34 * 3 + 1);
        off_step[o + 0xA0..o + 0xA4].copy_from_slice(&bad.to_le_bytes());
        assert_eq!(
            mc2_base160(&off_step, Some(BASE)),
            0,
            "an off-step pointer refuses the candidate"
        );

        // …and so does one that steps cleanly but lands outside the
        // 157-row table.
        let mut out_of_range = pool(&|slot| (slot % 157) as i32 - 59);
        let far = want.wrapping_add(34 * 200);
        out_of_range[o + 0xA0..o + 0xA4].copy_from_slice(&far.to_le_bytes());
        assert_eq!(
            mc2_base160(&out_of_range, Some(BASE)),
            0,
            "a pointer outside str_D7BD6's 157 rows refuses the candidate"
        );

        // No pool base to run the cross-check backwards from — the old
        // fallback stands.
        assert_eq!(
            mc2_base160(&d, None),
            0,
            "without a pool base there is nothing to recover from"
        );
    }

    /// ⭐⭐⭐ ROUND 98 — **"BOUND BUT UNREADABLE" IS A THIRD STATE, AND
    /// IT IS NOT RARE.** [`mc2_pool_base`] recovers the pool base from
    /// the FREE stack's pointer cells and, on a full pool, from the
    /// RECYCLE stack's — so a frame on which BOTH stacks are empty has
    /// no pointer set left to recover from and EVERY stage bind decodes
    /// `None`, however healthy retail's own pointer is. That state is
    /// distinguishable ONLY by the flags byte: `flags & 1` set with a
    /// `None` slot means "retail says BOUND and we could not read it",
    /// which is a completely different fact from `flags & 1` clear.
    ///
    /// It reaches the port through `import_ent_mc2`'s objective-board
    /// arm, which used to import both as "unbound" and so killed the
    /// port's type-1/2 objectives on exactly the ticks a level's
    /// buildings are being razed (the debris fills the pool, both
    /// stacks drain). mc2l22 rows 2 and 3 completed a tick late for
    /// that reason; see `MGC_NO_STAGE_BIND_KEEP_UNREADABLE`.
    #[test]
    fn a_bound_stage_row_whose_pool_base_is_unrecoverable_is_not_an_unbound_row() {
        const BASE: u32 = 0x0012_0000;
        // BOTH stacks empty — the pool is full, which is the state the
        // recording is in whenever a razing spree has filled it.
        let mut d = mc2_snapshot(BASE, &[], &[], &[]);
        // Row 0: kind 2, retail's own BOUND bit set, a perfectly valid
        // pointer to slot 42 in the union.
        d[0x3654C] = 2;
        d[0x3654D] = 1;
        let p = BASE + 42 * m2::ENT_STRIDE as u32;
        d[0x3654C + 6..0x3654C + 10].copy_from_slice(&p.to_le_bytes());
        let st = decode_retail_mc2(&d).unwrap();
        assert!(
            st.free_stack.is_empty() && st.recycle_stack.is_empty(),
            "the premise: no pointer set to recover the base from"
        );
        let (kind, flags, slot) = st.stage_binds[0];
        assert_eq!((kind, slot), (2, None), "the slot is UNREADABLE here");
        assert_eq!(
            flags & 1,
            1,
            "…but retail's own BOUND bit still says the row IS bound — \
             a consumer that reads only the slot cannot tell this apart \
             from a genuinely unbound row"
        );
        // The control: with either stack populated the very same bytes
        // decode to the slot, so nothing about the row itself is wrong.
        let mut d2 = mc2_snapshot(BASE, &[5], &[5], &[]);
        d2[0x3654C..0x3654C + 10].copy_from_slice(&d[0x3654C..0x3654C + 10]);
        assert_eq!(
            decode_retail_mc2(&d2).unwrap().stage_binds[0],
            (2, 1, Some(42))
        );
    }

    /// The recycle stack holds LIVE victims, so it can never be
    /// base-recovered on its own the way the free stack can — it rides
    /// the free stack's base (per-stack recovery decoded mc2l4's
    /// victims onto bogus free slots).
    #[test]
    fn mc2_recycle_stack_rides_the_free_stack_pool_base() {
        const BASE: u32 = 0x0012_0000;
        let d = mc2_snapshot(BASE, &[5, 100, 101, 700], &[700, 101, 100, 5], &[900, 950]);
        let st = decode_retail_mc2(&d).unwrap();
        assert_eq!(st.free_stack, [700, 101, 100, 5]);
        assert_eq!(st.recycle_stack, [900, 950]);
        // Non-vacuity: recovering the recycle base from its own cells
        // would have mapped 950 to slot 999 (everything +49).
        assert_ne!(st.recycle_stack, [949, 999]);
    }

    /// ⭐⭐⭐ A FULL POOL LEAVES ONLY THE VICTIM STACK, AND ITS CELLS
    /// PIN THE BASE ONLY UNDER THE SACRIFICABLE PREDICATE. With the
    /// pool full the free stack is empty, so the base has to come off
    /// `dword_0x11EA`; "these cells land on OCCUPIED records" is
    /// satisfied by many shifts when 999 of 1000 records are live
    /// (ambiguous ⇒ None ⇒ the stack silently decoded EMPTY on every
    /// frame that actually sacrifices). `sub_49F90` only ever pushes
    /// `byte[2] & 2` records, so that is the predicate — and it is
    /// unique. mc2l22 t=10030 is the live witness: 67 cells, one base.
    #[test]
    fn mc2_victim_stack_base_is_pinned_by_the_sacrificable_bit() {
        const BASE: u32 = 0x0012_0000;
        let victims = [900u16, 950, 300];
        // Full pool: no free record anywhere, so only the victim
        // cells are left to recover the base from.
        let mut d = mc2_snapshot(BASE, &[], &[], &victims);
        for &s in &victims {
            d[m2::POOL + s as usize * m2::ENT_STRIDE + 0x0E] |= 2;
        }
        assert_eq!(
            mc2_base_from_cells(&d, &mc2_stack_cells(&d, 0x11E6, 0x11EA), false),
            Some(BASE),
            "the sacrificable bit pins the base a bare occupancy test cannot"
        );
        // Non-vacuity: without the bit every shift validates.
        let mut plain = mc2_snapshot(BASE, &[], &[], &victims);
        for slot in 1..m2::ENT_COUNT {
            plain[m2::POOL + slot * m2::ENT_STRIDE + 0x0E] &= !2;
        }
        assert_eq!(
            mc2_base_from_cells(&plain, &mc2_stack_cells(&plain, 0x11E6, 0x11EA), false),
            None
        );
    }

    /// No unique base (here: an empty pool makes every candidate
    /// validate) ⇒ empty stacks, so the consumer's own free-slot
    /// census takes over instead of importing a shifted list.
    #[test]
    fn mc2_ambiguous_pool_base_yields_no_stack() {
        const BASE: u32 = 0x0012_0000;
        let all: Vec<u16> = (1..m2::ENT_COUNT as u16).collect();
        let d = mc2_snapshot(BASE, &all, &[42], &[]);
        assert_eq!(mc2_pool_base(&d), None);
        let st = decode_retail_mc2(&d).unwrap();
        assert!(st.free_stack.is_empty());
    }

    /// The wizard-extension AI lanes come off `type_str_164`, which is
    /// EMBEDDED in the per-player block at +998 — every lane's offset
    /// is the decimal in its remc2 name. Stamps player 1's lanes with
    /// distinct values and reads them back; the hate/war pair is the
    /// one that is easy to get wrong (8-byte colour records based at
    /// +516, i.e. retail's `array_0x1FC_508[4c+4]`, NOT a flat array
    /// at +508), so it gets a per-colour signature.
    #[test]
    fn mc2_wizard_ext_ai_lanes_decode_off_str_164() {
        let mut d = vec![0u8; MC2_STRUCT_SIZE];
        d[m2::LOCAL_PLAYER + 2..m2::LOCAL_PLAYER + 4].copy_from_slice(&2u16.to_le_bytes());
        let b = m2::PLAYERS + m2::PLAYER_STRIDE;
        let t = b + m2::PP_FLIGHT;
        let mut put16 = |o: usize, v: i16| d[o..o + 2].copy_from_slice(&v.to_le_bytes());
        put16(t + 449, 13); // ai_state (a byte lane; 450 stays 0)
        put16(t + 418, -27); // burst lockout
        put16(t + 420, 1); // poverty
        put16(t + 578, 243); // aggression
        put16(t + 580, 73); // perception
        put16(t + 582, 50); // reflexes
        put16(t + 586, 60); // Life scalar
        put16(b + m2::PP_CASTLE_TRUE, 297);
        for c in 0..8 {
            put16(t + 516 + c * 8, 24607 + c as i16);
            put16(t + 518 + c * 8, (c as i16) & 1);
        }
        for s in 0..26 {
            put16(t + 871 + s * 2, 100 + s as i16);
        }
        d[t + 1116] = 2;
        d[t + 1117] = 16;
        d[t + 1118] = 3;
        d[t + 1119] = 4;

        let p = decode_retail_player_mc2(&d, 1);
        assert_eq!(p.ai_state, 13, "byte_0x1C1_449 = the dispatch switch");
        assert_eq!((p.burst, p.poverty), (-27, 1));
        assert_eq!(
            (p.aggression, p.perception, p.reflexes, p.life_scale),
            (243, 73, 50, 60)
        );
        assert_eq!(p.castle_ent, 297, "CastleEntityIndex is at +998+58");
        assert_eq!(p.castle, 0, "the recorder-lockstep lane stays dead");
        assert_eq!(
            p.hate,
            [24607, 24608, 24609, 24610, 24611, 24612, 24613, 24614]
        );
        assert_eq!(p.war, [0, 1, 0, 1, 0, 1, 0, 1]);
        assert_eq!(p.cooldown[0], 100);
        assert_eq!(p.cooldown[25], 125);
        assert_eq!((p.weave_dir, p.weave, p.avoid, p.avoid_exit), (2, 16, 3, 4));
        // Non-vacuity: player 0's block is untouched, so a decode that
        // ignored the per-player stride would report player 1's lanes
        // for it too.
        let p0 = decode_retail_player_mc2(&d, 0);
        assert_eq!((p0.ai_state, p0.burst, p0.hate[1]), (0, 0, 0));
        // Non-vacuity for the record stride: reading hate as a FLAT
        // array at +508 would have shifted every colour by four words.
        let flat: Vec<u16> = (0..8)
            .map(|c| u16_(&d, t + 508 + c * 2))
            .collect::<Vec<_>>();
        assert_ne!(flat, p.hate.to_vec());
    }

    fn decl_2x() -> TerrainDecl {
        TerrainDecl {
            planes: vec!["height".into(), "type".into()],
            dims: (16, 16),
        }
    }

    #[test]
    fn terrain_delta_round_trips_and_accumulates() {
        let decl = decl_2x();
        let mut img = TerrainImage::new(&decl);
        assert!(!img.based(), "no base yet");

        // Record 0: full base — height ramps, type all 3.
        let mut base = Vec::new();
        base.extend((0..256u32).map(|i| (i % 200) as u8));
        base.extend(std::iter::repeat_n(3u8, 256));
        img.apply(&TerrainBlock {
            base: Some(base),
            delta: None,
        })
        .unwrap();
        assert!(img.based());
        assert_eq!(img.plane("height").unwrap()[10], 10);
        assert_eq!(img.plane("type").unwrap()[42], 3);

        // Record 1: a terraform window — 3 height cells, 1 type cell.
        let delta = encode_terrain_delta(&[vec![(5, 99), (6, 98), (255, 1)], vec![(5, 7)]]);
        let round = decode_terrain_delta(&delta, 2, 256).unwrap();
        assert_eq!(round[0], vec![(5, 99), (6, 98), (255, 1)]);
        assert_eq!(round[1], vec![(5, 7)]);
        img.apply(&TerrainBlock {
            base: None,
            delta: Some(delta),
        })
        .unwrap();
        assert_eq!(img.plane("height").unwrap()[5], 99);
        assert_eq!(img.plane("height").unwrap()[255], 1);
        assert_eq!(img.plane("type").unwrap()[5], 7);
        assert_eq!(img.plane("height").unwrap()[10], 10, "untouched cell holds");

        // An empty delta is 4 bytes per plane and a no-op.
        let empty = encode_terrain_delta(&[vec![], vec![]]);
        assert_eq!(empty.len(), 8);
        let before = img.plane("height").unwrap().to_vec();
        img.apply(&TerrainBlock {
            base: None,
            delta: Some(empty),
        })
        .unwrap();
        assert_eq!(img.plane("height").unwrap(), &before[..]);
    }

    /// A torn blob must never half-apply: truncation, trailing bytes
    /// and out-of-range cells are all hard errors.
    #[test]
    fn terrain_delta_rejects_malformed_blobs() {
        let good = encode_terrain_delta(&[vec![(1, 2)], vec![]]);
        assert!(decode_terrain_delta(&good, 2, 256).is_ok());
        // Truncated mid-entry.
        assert!(decode_terrain_delta(&good[..good.len() - 1], 2, 256).is_err());
        // Trailing garbage.
        let mut long = good.clone();
        long.push(0);
        assert!(decode_terrain_delta(&long, 2, 256).is_err());
        // Cell beyond the plane.
        let oob = encode_terrain_delta(&[vec![(300, 1)], vec![]]);
        assert!(decode_terrain_delta(&oob, 2, 256).is_err());
        // Plane-count mismatch (one plane declared, two encoded).
        assert!(decode_terrain_delta(&good, 1, 256).is_err());
        // Base of the wrong size.
        let mut img = TerrainImage::new(&decl_2x());
        let bad = TerrainBlock {
            base: Some(vec![0u8; 100]),
            delta: None,
        };
        assert!(img.apply(&bad).is_err());
    }

    /// The header terrain declaration parses from its JSON shape and
    /// stays absent on v1 headers.
    #[test]
    fn terrain_header_declaration_parses() {
        let h: Header = serde_json::from_str(
            r#"{"format":2,"game":"mc1","source":"retail","tick_hz":24,
                "channels":{"input":"raw","obs":true,"state":true,"hash":false,
                            "terrain":{"planes":["height","type"],"dims":[256,256]}}}"#,
        )
        .unwrap();
        let decl = h.channels.terrain.expect("terrain declared");
        assert_eq!(decl.planes, ["height", "type"]);
        assert_eq!(decl.dims, (256, 256));
        assert_eq!(decl.cells(), 65536);

        let v1: Header = serde_json::from_str(
            r#"{"format":1,"game":"mc1","source":"retail","tick_hz":24,
                "channels":{"input":"raw","obs":true,"state":true,"hash":false}}"#,
        )
        .unwrap();
        assert!(v1.channels.terrain.is_none());

        // A record's terrain block decodes off the container view.
        use base64::Engine as _;
        let d64 = base64::engine::general_purpose::STANDARD
            .encode(encode_terrain_delta(&[vec![(9, 42)]]));
        let rec: serde_json::Value =
            serde_json::from_str(&format!(r#"{{"t":5,"terrain":{{"delta_b64":"{d64}"}}}}"#))
                .unwrap();
        let tick = TickRecord::from_value(&rec).unwrap();
        let block = tick.terrain.expect("terrain block");
        assert!(block.base.is_none());
        let dec = decode_terrain_delta(&block.delta.unwrap(), 1, 256).unwrap();
        assert_eq!(dec[0], vec![(9, 42)]);
    }

    /// The init record (a recorder line between the header and t=0) is
    /// taken by `open` — typed, with its full plane image — and every
    /// tick reader starts at t=0 exactly as on a take without one.
    #[test]
    fn init_record_is_taken_by_open() {
        use base64::Engine as _;
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        let dir = std::env::temp_dir();
        let header = r#"{"type":"header","format":2,"game":"mc2","level":0,"source":"retail","tick_hz":24,"channels":{"input":"none","obs":false,"state":true,"hash":false,"terrain":{"planes":["type"],"dims":[4,1]},"init":true}}"#;
        let init = format!(
            r#"{{"type":"init","counter":0,"state":{{"struct_b64":"{}"}},"terrain_rand":44470,"terrain_b64":"{}","building_f2cd0_b64":"{}"}}"#,
            b64(&[1, 2, 3]),
            b64(&[9, 8, 7, 6]),
            b64(&[5; 4])
        );
        let tick = |t: u64| {
            format!(
                r#"{{"t":{t},"state":{{"struct_b64":"{}"}},"terrain_rand":7}}"#,
                b64(&[t as u8])
            )
        };
        for with_init in [true, false] {
            let path = dir.join(format!("mgcr-init-record-test-{with_init}.jsonl"));
            let mut lines = vec![header.to_string()];
            if with_init {
                lines.push(init.clone());
            }
            lines.extend((0..3).map(tick));
            std::fs::write(&path, lines.join("\n") + "\n").unwrap();

            let mut rec = Recording::open(&path).unwrap();
            assert!(rec.header.channels.init);
            match (&rec.init, with_init) {
                (Some(i), true) => {
                    assert_eq!(i.counter, 0);
                    assert_eq!(i.tick.state.as_deref(), Some(&[1u8, 2, 3][..]));
                    assert_eq!(i.tick.terrain_rand, Some(44470));
                    assert_eq!(i.terrain.as_deref(), Some(&[9u8, 8, 7, 6][..]));
                    assert_eq!(i.building_f2cd0.as_deref(), Some(&[5u8; 4][..]));
                }
                (None, false) => {}
                other => panic!("init record: {:?}", other.0.is_some()),
            }
            let ticks: Vec<u64> = std::iter::from_fn(|| rec.next_tick())
                .map(|r| r.unwrap().t)
                .collect();
            assert_eq!(ticks, [0, 1, 2]);
            let mut rec = Recording::open(&path).unwrap();
            assert!(rec.skip_to(1, None).unwrap());
            let t1 = rec.next_tick().unwrap().unwrap();
            assert_eq!((t1.t, t1.terrain_rand), (1, Some(7)));
            let _ = std::fs::remove_file(&path);
        }
    }

    /// The writer's output must reopen through the reader — container
    /// (zstd JSONL), header, record framing and the PortInput mirror
    /// all round-trip.
    #[test]
    fn writer_roundtrip() {
        let path = std::env::temp_dir().join("mgcr-writer-roundtrip-test.mgcr");
        let header = serde_json::json!({
            "format": 1, "game": "mc1", "level": 0, "source": "port",
            "tick_hz": 24,
            "channels": {"input": "exact", "obs": false, "state": false, "hash": true},
        });
        let mut w = RecordingWriter::create(&path, &header).unwrap();
        let input = PortInput {
            thrust: 1.0,
            fire_left: true,
            ..PortInput::default()
        };
        for t in 0..40u64 {
            w.write_record(&serde_json::json!({
                "t": t, "input": input, "hash": format!("{t:016x}")
            }))
            .unwrap();
        }
        assert_eq!(w.records(), 40);
        w.finish().unwrap();

        let mut rec = Recording::open(&path).unwrap();
        assert_eq!(rec.header.game, "mc1");
        assert_eq!(rec.header.source, "port");
        assert_eq!(rec.header.channels.input, "exact");
        let mut n = 0u64;
        while let Some(r) = rec.next_tick() {
            let tick = r.unwrap();
            assert_eq!(tick.t, n);
            let inp: PortInput = serde_json::from_value(tick.input.clone().unwrap()).unwrap();
            assert_eq!(inp.thrust, 1.0);
            assert!(inp.fire_left);
            assert_eq!(inp.stick_x, 0);
            n += 1;
        }
        assert_eq!(n, 40);
        let _ = std::fs::remove_file(&path);
    }

    /// ⚠⚠ **THE DECOMPILE'S FIELD NAME IS THE LIE, NOT THE OFFSET.**
    /// remc2 calls the mobilize decay counter
    /// `mobilizeCounter2_0x150_336`, but `global_types.h:254-255`
    /// declares it as the SECOND of two consecutive `int8_t`
    /// (`mobilizeCounter_0x14E_334` then this one), so its home is
    /// `0x14F` = **+335**, not +336 — and
    /// `engine_support_converts.cpp:99-101` serializes it there
    /// explicitly, with a DIFFERENT field (`byte_0x150_336`) written
    /// to `0x150` at `:103`. The shipped EXE agrees: `sub_38F70`
    /// (NETHERW.EXE 0x5d801/0x5d80e) does
    /// `mov BYTE PTR [eax+0x14e],0x1` then
    /// `mov BYTE PTR [eax+0x14f],0xa` for the decompile's
    /// `mobilizeCounter_0x14E_334 = 1` / `= 10`.
    ///
    /// Reading +336 fed `Mc2Ext.mobilize_ctr` a neighbouring byte at
    /// every re-anchor (`conformance.rs`), which on mc2l22 was a
    /// constant 232 — a 232-tick stun seeded into every segmented
    /// replay, where the true lane walks 10,10,9,8,7,… down from the
    /// paralyze stamp. Corpus witness: mc2l22 t=412..420.
    /// Ledger SESSION 95 dig 1.
    #[test]
    fn the_mc2_mobilize_counter_is_at_335_not_336() {
        let mut d = vec![0u8; MC2_STRUCT_SIZE];
        let t = m2::PLAYERS + m2::PP_FLIGHT;
        // Retail's own pair of writes, distinguishable from each
        // other and from the +336 neighbour.
        d[t + 334] = 1; // mobilizeCounter_0x14E_334 = 1
        d[t + 335] = 10; // mobilizeCounter2 ("_0x150_336") = 10, at 0x14F
        d[t + 336] = 232; // byte_0x150_336 — the decoy the port used to read
        let p = decode_retail_player_mc2(&d, 0);
        assert_eq!(p.mobilize, 1, "mobilize latch is +334 (0x14E)");
        assert_eq!(
            p.mobilize_ctr, 10,
            "the decay counter is at +335 (0x14F) — reading 232 here \
             means the decoder is back on the field NAME's +336 and \
             every re-anchor seeds a bogus stun"
        );
    }
}
