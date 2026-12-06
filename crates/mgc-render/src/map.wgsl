// The overhead map — both the fullscreen book screen (Enter view) and
// the in-flight round minimap. Faithful port of the original's
// DrawMinimap_49300_49640 (remc1 sub_main.cpp:57491): the map is
// PLAYER-CENTERED and YAW-ROTATED — the player sits dead center and the
// world scrolls + spins under it (not a static axis-aligned grid). The
// world map texture is composed on the CPU through the engine's color
// path (see map_pixels); here we sample it under the rotated,
// player-centered affine so the baked entity dots rotate together with
// the terrain. (Icon stamps and the guide path draw screen-space over
// this pass — upright and evenly spaced — see project_map_stamps /
// project_guide_path in lib.rs.)

struct MapGlobals {
    // xy = quad center in NDC, zw = quad half-extents in NDC
    rect: vec4<f32>,
    // xy = player position in tile coordinates (the sample center),
    // z = heading in radians (yaw), w = zoom (tiles across the quad's
    // shorter axis; smaller = more zoomed in)
    player: vec4<f32>,
    // x = round mask (1 = circular disc for the HUD minimap, 0 = the
    // rectangular book map), y = aspect (quad width / height in pixels),
    // z = output alpha (HUD transparency; 1 = opaque), w = world period
    // in tiles (MAP_TILES; the toroidal wrap + texture size)
    mode: vec4<f32>,
    // x = Beyond-Sight ripple strength (0 = off), y = its animation
    // clock in seconds, z = the death greyscale amount (retail's
    // black-and-white palette greys the radar with everything else),
    // w = the map tiles' covered type count (0 = off)
    fx: vec4<f32>,
};

@group(0) @binding(0) var<uniform> mg: MapGlobals;
@group(0) @binding(1) var t_map: texture_2d<f32>;
// The Beyond-Sight area field: one texel per tile, r = trap density,
// b = effector density (lib.rs sight_field_pixels), filtered + wrapped.
// (The channel is only a slot: the effector TINT is SIGHT_EFFECT.)
@group(0) @binding(2) var t_sight: texture_2d<f32>;
@group(0) @binding(3) var s_sight: sampler;
// The pre-rendered map tiles (`map_texture_edges`): tile types,
// orientation bytes (bits 4-6), each atlas cell shrunk to MASK_CELL²
// (sRGB, 8 cells a row), and per type (x) row 0 = the texture's mean,
// row 1 = the type's flat map colour.
@group(0) @binding(4) var t_type: texture_2d<u32>;
@group(0) @binding(5) var t_angle: texture_2d<u32>;
@group(0) @binding(6) var t_mask: texture_2d<f32>;
@group(0) @binding(7) var t_mask_mean: texture_2d<f32>;

const MASK_CELL: i32 = 8;
const MASK_CELLS_PER_ROW: i32 = 8;
// The mask fades in between these tile sizes (screen px per tile): at
// the default zooms a tile is a pixel or two and the map stays the
// retail blocks.
const MASK_FADE_FROM: f32 = 2.5;
const MASK_FADE_TO: f32 = 4.0;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    // Centered quad coordinates in [-1,1]: (0,0) is the player.
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VsOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0),
    );
    let c = corners[vi];
    var out: VsOut;
    out.clip = vec4<f32>(mg.rect.xy + c * mg.rect.zw, 0.0, 1.0);
    out.uv = c;
    return out;
}

// ---- the pre-rendered map tiles (`map_texture_edges`, opt-in) --------
//
// Zoomed in, a retail map tile is a flat square of its type's colour
// under its own shade step. Here each tile draws as its type's terrain
// texture shrunk to MASK_CELL² (lib.rs map_edge_mask), oriented by the
// angle bits exactly like terrain.wgsl so transition pieces join — a
// terrain type looks the same wherever it sits, so no neighbour has to
// be consulted for its colours. The texture's own colours ARE the map's
// (measured within a few steps on every common type). The LIGHT is the
// retail map's: a tile's shade = its baked map colour's luminance over
// its type's flat map colour's, bilinearly interpolated between tile
// centres (the map's smooth shading), so plains lose their shade steps.

fn mask_texel(ty: i32, st: vec2<f32>) -> vec3<f32> {
    // Bilinear inside the type's own cell (clamped — the next cell is
    // another terrain type).
    let cell = vec2<i32>(ty % MASK_CELLS_PER_ROW, ty / MASK_CELLS_PER_ROW) * MASK_CELL;
    let t = st * f32(MASK_CELL) - vec2<f32>(0.5);
    let i0 = vec2<i32>(floor(t));
    let f = t - floor(t);
    var acc = vec3<f32>(0.0);
    for (var k = 0; k < 4; k = k + 1) {
        let d = vec2<i32>(k & 1, k >> 1u);
        let at = clamp(i0 + d, vec2<i32>(0), vec2<i32>(MASK_CELL - 1));
        let w = select(1.0 - f.x, f.x, d.x == 1) * select(1.0 - f.y, f.y, d.y == 1);
        acc += w * textureLoad(t_mask, cell + at, 0).rgb;
    }
    return acc;
}

fn wrap_tile(t: vec2<i32>) -> vec2<i32> {
    let n = i32(mg.mode.w);
    return vec2<i32>((t.x % n + n) % n, (t.y % n + n) % n);
}

fn luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

// A tile's shade: its baked map colour's brightness over its type's
// flat map colour's. A dot texel (alpha 0) or an untextured type lends
// `fallback` instead.
fn tile_shade(t: vec2<i32>, fallback: f32) -> f32 {
    let c = textureLoad(t_map, t, 0);
    let ty = i32(textureLoad(t_type, t, 0).r);
    if c.a < 0.5 || ty >= i32(mg.fx.w) {
        return fallback;
    }
    let base = textureLoad(t_mask_mean, vec2<i32>(ty, 1), 0).rgb;
    return luma(c.rgb) / max(luma(base), 1e-4);
}

fn edge_mask(world: vec2<f32>, own: vec4<f32>) -> vec3<f32> {
    let tile = map_tile(world);
    let ty = i32(textureLoad(t_type, tile, 0).r);
    // A baked entity dot keeps its whole tile; an untextured type has
    // nothing to draw.
    if own.a < 0.5 || ty >= i32(mg.fx.w) {
        return own.rgb;
    }
    // The sub-tile point, oriented like terrain.wgsl's UVs.
    let orient = (textureLoad(t_angle, tile, 0).r >> 4u) & 7u;
    var st = fract(world);
    if (orient & 1u) != 0u {
        st.x = 1.0 - st.x;
    }
    if (orient & 2u) != 0u {
        st.y = 1.0 - st.y;
    }
    if (orient & 4u) != 0u {
        st = st.yx;
    }
    // The shade, bilinear between the four nearest tile centres.
    let own_s = tile_shade(tile, 1.0);
    let q = world - vec2<f32>(0.5);
    let t0 = vec2<i32>(floor(q));
    let f = q - floor(q);
    let s00 = tile_shade(wrap_tile(t0), own_s);
    let s10 = tile_shade(wrap_tile(t0 + vec2<i32>(1, 0)), own_s);
    let s01 = tile_shade(wrap_tile(t0 + vec2<i32>(0, 1)), own_s);
    let s11 = tile_shade(wrap_tile(t0 + vec2<i32>(1, 1)), own_s);
    let s = mix(mix(s00, s10, f.x), mix(s01, s11, f.x), f.y);
    return min(mask_texel(ty, st) * s, vec3<f32>(1.0));
}

// ---- the Beyond-Sight ripple (`map_beyond_sight_areas`, a deviation:
// neither original reveals trigger areas) ------------------------------
//
// A trigger area shows as DISTURBED MAP rather than as a shape: inside
// it the map is looked up through a rippling surface, like the bed of
// a pond seen through its waves — the terrain texels swim up to a tile
// and more, a faint glint rides the swell (which is what carries the
// effect over flat-coloured ground), and only a trace of tint says
// which kind it is: red over traps, cyan over every other effect
// (cyan, not blue: it has to read against the sea). The area's own
// outline is warped by slow noise, so the edge swims and reshapes too.
// All in world tile space, so both map surfaces show the same thing
// whatever their zoom.
const SIGHT_RIPPLE: f32 = 1.7;   // peak texel displacement, tiles
const SIGHT_GLINT: f32 = 0.20;   // peak brightness swing on the swell
const SIGHT_TINT: f32 = 0.17;    // the tint's share at full density
const SIGHT_EDGE: f32 = 2.6;     // outline swim, tiles peak to peak
const SIGHT_TRAP: vec3<f32> = vec3<f32>(0.90, 0.07, 0.05);
const SIGHT_EFFECT: vec3<f32> = vec3<f32>(0.04, 0.80, 0.66);

fn hash21(p: vec2<f32>) -> f32 {
    var q = fract(p * vec2<f32>(123.34, 456.21));
    q = q + dot(q, q + 45.32);
    return fract(q.x * q.y);
}

fn vnoise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    return mix(
        mix(hash21(i), hash21(i + vec2<f32>(1.0, 0.0)), u.x),
        mix(hash21(i + vec2<f32>(0.0, 1.0)), hash21(i + vec2<f32>(1.0, 1.0)), u.x),
        u.y,
    );
}

fn fbm(p: vec2<f32>) -> f32 {
    return 0.5 * vnoise(p) + 0.3 * vnoise(p * 2.03 + 17.1) + 0.2 * vnoise(p * 4.11 + 5.7);
}

// The nearest map texel under a world position: toroidal wrap into the
// world period (mode.w = MAP_TILES). The % guards the fract·tiles ==
// tiles rounding edge (the old & 255 mask, period-agnostic).
fn map_tile(world: vec2<f32>) -> vec2<i32> {
    let tiles = mg.mode.w;
    return vec2<i32>(
        i32(fract(world.x / tiles) * tiles) % i32(tiles),
        i32(fract(world.y / tiles) * tiles) % i32(tiles),
    );
}

// The water surface: two sheets of smooth noise sliding across each
// other, the second turned off the tile axes. xy = the refraction
// offset, z = the swell height, all within ±1 (and mostly well inside
// it). NOISE, not wave trains: crossing sine trains interfere into a
// fixed lattice, which read as a moiré over the map's own dither.
fn sight_waves(p: vec2<f32>, t: f32) -> vec3<f32> {
    let turned = vec2<f32>(p.x * 0.80 - p.y * 0.60, p.x * 0.60 + p.y * 0.80);
    let a = p * 0.42 + vec2<f32>(t * 0.55, t * 0.31);
    let b = turned * 0.71 + vec2<f32>(-t * 0.47, t * 0.38);
    let x = vnoise(a) + vnoise(b + 19.3) - 1.0;
    let y = vnoise(a + 7.7) + vnoise(b + 41.9) - 1.0;
    return vec3<f32>(x, y, (x + y) * 0.5);
}

fn sight_ripple(rgb: vec3<f32>, world: vec2<f32>) -> vec3<f32> {
    let t = mg.fx.y;
    // The area field, read through a slow noise warp: the outline
    // swims and reshapes instead of standing as an edge.
    let warp = vec2<f32>(
        fbm(world * 0.13 + vec2<f32>(t * 0.07, -t * 0.05)),
        fbm(world * 0.13 + vec2<f32>(31.7 - t * 0.06, 12.3 + t * 0.08)),
    ) - 0.5;
    let field = textureSampleLevel(t_sight, s_sight, (world + warp * SIGHT_EDGE) / mg.mode.w, 0.0);
    let trap = field.r;
    let effect = field.b;
    let depth = clamp(max(trap, effect), 0.0, 1.0) * mg.fx.x;
    if depth <= 0.0 {
        return rgb;
    }
    // The water surface: the map under it is fetched displaced. A
    // displaced fetch that lands on a baked entity dot (alpha 0) keeps
    // the undisturbed texel — markers neither smear nor swim.
    let waves = sight_waves(world, t);
    let moved = textureLoad(t_map, map_tile(world + waves.xy * (SIGHT_RIPPLE * depth)), 0);
    var out = select(rgb, moved.rgb, moved.a > 0.5);
    out = out * (1.0 + SIGHT_GLINT * waves.z * depth);
    let tint = (SIGHT_TRAP * trap + SIGHT_EFFECT * effect) / max(trap + effect, 0.0001);
    return mix(out, tint, depth * SIGHT_TINT * (0.75 + 0.25 * waves.z));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // Centered coordinates; correct the shorter axis so the round mask
    // is a true circle and the zoom is isotropic. mg.mode.y = w/h aspect.
    let aspect = mg.mode.y;
    // Derivative taken up front: fwidth needs uniform control flow, so
    // it must precede the round-mask discard.
    let pxw = fwidth(in.uv);
    var p = in.uv;
    if aspect >= 1.0 {
        p.x = p.x * aspect;    // wider than tall: stretch x span
    } else {
        p.y = p.y / aspect;    // taller than wide: stretch y span
    }

    // Round mask: discard outside the unit disc (HUD minimap).
    let r = length(p);
    if mg.mode.x > 0.5 && r > 1.0 {
        discard;
    }

    // Rotate the centered offset by the player heading and scale to
    // tiles. yaw 0 = north (-Z / up on the map), matching the sim's
    // convention; +yaw turns the world clockwise beneath the player.
    let half = mg.player.w * 0.5;          // tiles from center to edge
    let s = sin(mg.player.z);
    let cth = cos(mg.player.z);
    // Screen-up (-y) should map to "ahead" (world -Z rotated by yaw).
    let off = vec2<f32>(p.x * half, p.y * half);
    let world = vec2<f32>(
        mg.player.x + off.x * cth + off.y * s,
        mg.player.y + off.x * s - off.y * cth,
    );

    // Nearest-texel fetch under the toroidal wrap.
    let texel = textureLoad(t_map, map_tile(world), 0);
    var rgb = texel.rgb;
    // The pre-rendered tiles, faded in by the screen size of a tile (tiles per
    // pixel from the uv derivative taken above the discard).
    if mg.fx.w > 0.0 {
        let tiles_per_px = pxw.x * select(1.0, aspect, aspect >= 1.0) * half;
        let fade = smoothstep(MASK_FADE_FROM, MASK_FADE_TO, 1.0 / max(tiles_per_px, 1e-6));
        if fade > 0.0 {
            rgb = mix(rgb, edge_mask(world, texel), fade);
        }
    }
    // The Beyond-Sight ripple disturbs the terrain UNDER the baked
    // entity dots (alpha 0 marks a dot texel — the pass never outputs
    // it).
    if mg.fx.x > 0.0 && texel.a > 0.5 {
        rgb = sight_ripple(rgb, world);
    }

    // Player marker (sub_48710 epilogue :57449-69): a four-arm CROSS
    // at the pane center, arm length = pane_width/12 (= 1/6 of the
    // centered half-width; the vertical arms match in PIXELS, hence
    // aspect/6 in uv.y), one surface pixel thick (retail keeps 1px at
    // both its 320 and 640 surfaces — the rule is one pixel of the
    // output surface). Retail fades each step through the fog ramp
    // 0x2C00→0x2400; a linear WHITE-mix approximates that until the
    // LUT bake. POLARITY CHECK OWED: the locked-spell wash proved fog
    // row 0x30 DARKENS (player 2026-07-08), so rows 0x24-0x2C may
    // darken too — if retail's cross reads dark on the map, flip the
    // mix target to black.
    let cuv = abs(in.uv);
    let arm_x = 1.0 / 6.0;      // pane_w/12 px over a pane_w/2 half-span
    let arm_y = aspect / 6.0;   // the same PIXEL length in uv.y units
    let on_h = cuv.y < pxw.y && cuv.x < arm_x;
    let on_v = cuv.x < pxw.x && cuv.y < arm_y;
    if on_h || on_v {
        // Distance along the arm: 0 at center = full bright, 1 at the
        // tip = no lift.
        let d = select(cuv.y / arm_y, cuv.x / arm_x, on_h);
        rgb = mix(rgb, vec3<f32>(1.0), (1.0 - d) * 0.85);
    }

    // The death greyscale: the world shaders' sRGB `(r+g+b)/3` mix.
    if mg.fx.z > 0.0 {
        var srgb = select(1.055 * pow(rgb, vec3<f32>(1.0 / 2.4)) - 0.055, rgb * 12.92, rgb <= vec3<f32>(0.0031308));
        srgb = mix(srgb, vec3<f32>((srgb.r + srgb.g + srgb.b) / 3.0), mg.fx.z);
        rgb = select(pow((srgb + 0.055) / 1.055, vec3<f32>(2.4)), srgb / 12.92, srgb <= vec3<f32>(0.04045));
    }

    // Output alpha carries the HUD transparency (radar follows the same
    // toggle as the panels); the book map passes 1.
    return vec4<f32>(rgb, mg.mode.z);
}

// The extent fog (opt-in DEVIATION, `map_extent_fog`): the world is
// toroidal, so the player-centered pane repeats every entity beyond
// half a period from the player — retail simply shows the duplicates.
// This pass alpha-blends black over the whole pane, clear inside the
// TRUE-extent rectangle (axis-aligned in world space, so it rotates
// with heading here) and saturating EXTENT_FADE tiles beyond it. It
// draws AFTER the map, dots, stamps and guide overlays (player ruling:
// the fog is the topmost map layer) and before the app's own UI.
const EXTENT_FADE: f32 = 16.0;

@fragment
fn fs_fog(in: VsOut) -> @location(0) vec4<f32> {
    // The same aspect correction + heading rotation as fs_main, up to
    // the world-space delta — but NOT the toroidal wrap, which is
    // exactly what the fog exists to mark.
    let aspect = mg.mode.y;
    var p = in.uv;
    if aspect >= 1.0 {
        p.x = p.x * aspect;
    } else {
        p.y = p.y / aspect;
    }
    let half = mg.player.w * 0.5;
    let s = sin(mg.player.z);
    let cth = cos(mg.player.z);
    let off = vec2<f32>(p.x * half, p.y * half);
    let d = vec2<f32>(off.x * cth + off.y * s, off.x * s - off.y * cth);
    // Chebyshev distance against half the world period: the extent
    // rect's edge, per axis.
    let extent = mg.mode.w * 0.5;
    let m = max(abs(d.x), abs(d.y));
    let fog = smoothstep(extent, extent + EXTENT_FADE, m);
    return vec4<f32>(0.0, 0.0, 0.0, fog);
}
