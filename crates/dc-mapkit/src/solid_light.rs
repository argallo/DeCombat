//! A solid's own light (DC-DEFAULT: MAP-127, MAP-128): a fixed value, or the light of the ROM piece surfaces
//! around it, instead of the map's one bake (MAP-44).
//!
//! The bake lights every face of a map's own solids from the map's sun and ambient alone, so a flat slab gets one
//! value everywhere, while a ROM piece's ground beside it carries its world's lightmaps. A slab laid flush with that
//! ground then shows as a lighter or darker patch with a straight edge. `light` on a solid changes that:
//!
//! - a value or `[r, g, b]` (1.0 is the neutral 0x80 of a vertex colour, as the bake's values): every corner of the
//!   solid gets it (MAP-127);
//! - `"match"` (MAP-128): the solid's faces are cut into cells of [`MATCH_CELL`] units on the world's axes (drawing
//!   only: the collision keeps the solid's faces), and each corner takes the light of the nearest surface of a ROM
//!   piece that faces the same way (normals within 60 degrees), read where that surface is nearest: its lightmap
//!   texel (bilinear) or its vertex colour, raised to the piece's `min_light`. Within [`MATCH_NEAR`] units the corner
//!   takes that light whole, past [`MATCH_FAR`] it keeps the bake, and between the two it blends linearly, so a slab
//!   reaching away from a piece fades into the map's own light instead of ending in a new edge.
//!
//! Both work on vertex colours, which every kind-1 section draws as `texture * colour * 2`; a lightmap texel is drawn
//! as `texture * texel * 2` (RENDER_2009.md 5.2, buckets 1, 14 and 15), so a texel byte and a vertex colour byte
//! are the same light. The light groups a world adds over its lightmaps (RENDER_2009.md 6.2) are not read. A map that
//! bakes lightmaps (`bake_lightmap`) lights its solids there; `light` is ignored then (`light.ignored`).

use crate::bake::{self, BakeInput};
use crate::geom::{Poly, V3};
use crate::project::{BoxF, LightMode, Project, RomPiece, SolidLight, MAX_SOLID_LIGHT};
use std::collections::BTreeMap;

/// The cell a matched solid's faces are cut into for drawing, in world units.
pub const MATCH_CELL: f32 = 32.0;
/// Up to this distance a corner takes the piece's light whole.
pub const MATCH_NEAR: f32 = 24.0;
/// From this distance on a corner keeps the bake.
pub const MATCH_FAR: f32 = 256.0;
/// The least cosine between a corner's normal and the piece surface's.
pub const MATCH_FACING: f32 = 0.5;
/// The most cells one face is cut into; a larger face gets larger cells.
const MAX_CELLS: usize = 4096;
/// The side of the search grid's cells.
const GRID: f32 = 256.0;
/// A triangle over more grid cells than this is tested for every corner.
const BIG_TRIANGLE_CELLS: i64 = 1024;

/// The problem with a `light` value, `None` when it is fine.
pub fn check(l: Option<SolidLight>) -> Option<String> {
    let ok = |v: f32| v.is_finite() && (0.0..=MAX_SOLID_LIGHT).contains(&v);
    match l? {
        SolidLight::Value(v) if !ok(v) => Some(format!("light {v} is outside 0 .. 2")),
        SolidLight::Rgb(c) if !c.iter().all(|v| ok(*v)) => {
            Some(format!("light {c:?} is outside 0 .. 2"))
        }
        _ => None,
    }
}

fn byte(v: f32) -> u32 {
    (v * 128.0).round().clamp(0.0, 255.0) as u32
}

/// The ARGB vertex colour of a light (the bake's byte rule, MAP-44).
pub fn argb(rgb: [f32; 3]) -> u32 {
    0xFF00_0000 | (byte(rgb[0]) << 16) | (byte(rgb[1]) << 8) | byte(rgb[2])
}

/// The light of an ARGB vertex colour.
pub fn light_of_argb(c: u32) -> [f32; 3] {
    [
        ((c >> 16) & 0xff) as f32 / 128.0,
        ((c >> 8) & 0xff) as f32 / 128.0,
        (c & 0xff) as f32 / 128.0,
    ]
}

/// What lights a piece triangle.
#[derive(Debug, Clone)]
enum TriLight {
    /// The vertex colours (kinds 1 and 8), as light.
    Colours([[f32; 3]; 3]),
    /// A lightmap page and the corners' coordinates on it (kind 2).
    Map { page: usize, uv: [[f32; 2]; 3] },
}

#[derive(Debug, Clone)]
struct LitTri {
    p: [V3; 3],
    n: V3,
    light: TriLight,
    piece: usize,
}

#[derive(Debug, Clone)]
struct Page {
    w: usize,
    h: usize,
    rgb: Vec<u8>,
}

/// Where a piece's surfaces are kept in the composed world, and its light floor.
#[derive(Debug, Clone)]
struct Area {
    region: BoxF,
    cuts: Vec<BoxF>,
    min_light: u8,
}

/// A piece surface's light at a point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    /// The distance from the asked point to the surface.
    pub dist: f32,
    /// The light, 1.0 = 0x80.
    pub rgb: [f32; 3],
    /// The piece's index in the project's `pieces`.
    pub piece: usize,
    /// Read from a lightmap (else from vertex colours).
    pub lightmap: bool,
}

/// The drawn surfaces of a map's ROM pieces near the places asked about, in the map's coordinates.
#[derive(Debug, Clone, Default)]
pub struct PieceLight {
    tris: Vec<LitTri>,
    pages: Vec<Page>,
    areas: Vec<Area>,
    cells: BTreeMap<(i32, i32), Vec<u32>>,
    big: Vec<u32>,
}

fn f32_at(b: &[u8], o: usize) -> f32 {
    f32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// Unpacks a lightmap payload to `w * h` RGB texels (the light grid's run-length packing); `None` unless it
/// expands to exactly that.
// SPEC: RENDER_2009.md §6.1 (engine+0x4fbb0), FMT_DAT85.md §8 (packing)
fn unpack(payload: &[u8], w: usize, h: usize) -> Option<Vec<u8>> {
    let total = w.checked_mul(h)?.checked_mul(3)?;
    if total == 0 || total > 0x30000 {
        return None;
    }
    let mut out = Vec::with_capacity(total);
    let mut p = payload;
    while let Some((&c, rest)) = p.split_first() {
        let run = (c & 0x7f) as usize + 1;
        if c & 0x80 != 0 {
            let t = rest.get(..3)?;
            if out.len() + 3 * run > total {
                return None;
            }
            for _ in 0..run {
                out.extend_from_slice(t);
            }
            p = &rest[3..];
        } else {
            let lit = rest.get(..3 * run)?;
            if out.len() + lit.len() > total {
                return None;
            }
            out.extend_from_slice(lit);
            p = &rest[3 * run..];
        }
    }
    (out.len() == total).then_some(out)
}

fn overlaps(lo: V3, hi: V3, b: &BoxF) -> bool {
    lo.x <= b.max[0]
        && hi.x >= b.min[0]
        && lo.y <= b.max[1]
        && hi.y >= b.min[1]
        && lo.z <= b.max[2]
        && hi.z >= b.min[2]
}

fn inside(p: V3, b: &BoxF) -> bool {
    p.x >= b.min[0]
        && p.x <= b.max[0]
        && p.y >= b.min[1]
        && p.y <= b.max[1]
        && p.z >= b.min[2]
        && p.z <= b.max[2]
}

impl PieceLight {
    /// Reads the drawn world of every piece whose region comes near one of `wanted` (map coordinates) and keeps the
    /// lit triangles that reach into one of them.
    pub fn load(
        pieces: &[RomPiece],
        read: &mut dc_world::compose::RomRead<'_>,
        wanted: &[BoxF],
    ) -> Result<PieceLight, String> {
        let mut out = PieceLight::default();
        for (k, piece) in pieces.iter().enumerate() {
            out.areas.push(Area {
                region: piece.world_region(),
                cuts: piece.world_cuts(),
                min_light: piece.min_light,
            });
            let region = piece.world_region();
            let near: Vec<BoxF> = wanted
                .iter()
                .filter(|b| overlaps(V3::from_array(b.min), V3::from_array(b.max), &region))
                .copied()
                .collect();
            if near.is_empty() {
                continue;
            }
            let bytes = read(&piece.world).map_err(|e| format!("{}: {e}", piece.id))?;
            let w = dc_world::World::parse(&bytes).map_err(|e| format!("{}: {e}", piece.id))?;
            if let Some(r) = &w.render {
                out.add_world(&r.world, V3::from_array(piece.pos), k, &near);
            }
        }
        out.index();
        Ok(out)
    }

    fn add_world(&mut self, w: &dc_world::RenderWorld<'_>, t: V3, piece: usize, near: &[BoxF]) {
        for b in &w.blocks {
            self.add_block(b, t, piece, near);
        }
        for m in &w.models {
            self.add_world(&m.world, t, piece, near);
        }
    }

    // SPEC: FMT_DAT85.md §10.2 (sections take consecutive triangle ranges; 68-byte vertex: position 0, uv 12,
    // colour 28 as ARGB, normal 32); RENDER_2009.md §5.2 (kind 2 carries the lightmap, its uv0 is the lightmap
    // coordinate; kinds 1 and 8 draw the vertex colour)
    fn add_block(&mut self, b: &dc_world::RenderBlock<'_>, t: V3, piece: usize, near: &[BoxF]) {
        const VB: usize = dc_world::RENDER_VERTEX_BYTES;
        let vert = |i: u32| -> Option<&[u8]> {
            let o = (i as usize).checked_mul(VB)?;
            b.vertices.get(o..o + VB)
        };
        let mut first = 0u32;
        for s in &b.sections {
            let range = first..first.saturating_add(s.triangles);
            first = range.end;
            let kind = s.shader_kind;
            if !matches!(kind, 1 | 2 | 8) {
                continue;
            }
            let mut page: Option<Option<usize>> = None;
            for i in range {
                let Some([a, bb, c, _]) = b.triangle(i) else {
                    break;
                };
                let (Some(va), Some(vb), Some(vc)) = (vert(a), vert(bb), vert(c)) else {
                    continue;
                };
                let vs = [va, vb, vc];
                let p = vs.map(|v| V3::new(f32_at(v, 0), f32_at(v, 4), f32_at(v, 8)) + t);
                let lo = p[0].min(p[1]).min(p[2]);
                let hi = p[0].max(p[1]).max(p[2]);
                if !near.iter().any(|w| overlaps(lo, hi, w)) {
                    continue;
                }
                let Some(mut n) = (p[1] - p[0]).cross(p[2] - p[0]).normalized() else {
                    continue;
                };
                let stored = V3::new(f32_at(va, 32), f32_at(va, 36), f32_at(va, 40));
                if stored.length() > 0.5 && stored.dot(n) < 0.0 {
                    n = -n;
                }
                let light = if kind == 2 {
                    let pg = *page.get_or_insert_with(|| {
                        let (w, h) = (s.lightmap_w as usize, s.lightmap_h as usize);
                        unpack(s.lightmap, w, h).map(|rgb| {
                            self.pages.push(Page { w, h, rgb });
                            self.pages.len() - 1
                        })
                    });
                    let Some(pg) = pg else {
                        break;
                    };
                    TriLight::Map {
                        page: pg,
                        uv: vs.map(|v| [f32_at(v, 12), f32_at(v, 16)]),
                    }
                } else {
                    TriLight::Colours(
                        vs.map(|v| light_of_argb(u32::from_le_bytes([v[28], v[29], v[30], v[31]]))),
                    )
                };
                self.tris.push(LitTri { p, n, light, piece });
            }
        }
    }

    fn cell(v: f32) -> i32 {
        (v / GRID).floor().clamp(-1.0e6, 1.0e6) as i32
    }

    fn index(&mut self) {
        for (i, t) in self.tris.iter().enumerate() {
            let lo = t.p[0].min(t.p[1]).min(t.p[2]);
            let hi = t.p[0].max(t.p[1]).max(t.p[2]);
            let (x0, x1, z0, z1) = (
                Self::cell(lo.x),
                Self::cell(hi.x),
                Self::cell(lo.z),
                Self::cell(hi.z),
            );
            if (x1 - x0 + 1) as i64 * (z1 - z0 + 1) as i64 > BIG_TRIANGLE_CELLS {
                self.big.push(i as u32);
                continue;
            }
            for x in x0..=x1 {
                for z in z0..=z1 {
                    self.cells.entry((x, z)).or_default().push(i as u32);
                }
            }
        }
    }

    /// The number of piece triangles kept.
    pub fn triangles(&self) -> usize {
        self.tris.len()
    }

    /// The light of the nearest piece surface within [`MATCH_FAR`] of `q` that faces along `n` (cosine at least
    /// [`MATCH_FACING`]; `n` zero: any way), where it lies in its piece's region outside the cuts.
    pub fn sample(&self, q: V3, n: V3) -> Option<Sample> {
        let mut ids: Vec<u32> = Vec::new();
        for x in Self::cell(q.x - MATCH_FAR)..=Self::cell(q.x + MATCH_FAR) {
            for z in Self::cell(q.z - MATCH_FAR)..=Self::cell(q.z + MATCH_FAR) {
                if let Some(v) = self.cells.get(&(x, z)) {
                    ids.extend_from_slice(v);
                }
            }
        }
        ids.extend_from_slice(&self.big);
        ids.sort_unstable();
        ids.dedup();
        let any_way = n.length() < 0.5;
        let mut best: Option<(f32, usize, V3)> = None;
        for i in ids {
            let t = &self.tris[i as usize];
            if !any_way && t.n.dot(n) < MATCH_FACING {
                continue;
            }
            let Some(at) = self.kept_point(t, closest_on_triangle(q, &t.p)) else {
                continue;
            };
            let d = (at - q).length();
            if d < MATCH_FAR && best.is_none_or(|(bd, _, _)| d < bd) {
                best = Some((d, i as usize, at));
            }
        }
        let (dist, i, at) = best?;
        let t = &self.tris[i];
        let w = barycentric(&t.p, at);
        let mut rgb = match &t.light {
            TriLight::Colours(c) => {
                let mut o = [0f32; 3];
                for (k, wk) in w.iter().enumerate() {
                    for ch in 0..3 {
                        o[ch] += c[k][ch] * wk;
                    }
                }
                o
            }
            TriLight::Map { page, uv } => {
                let u = uv[0][0] * w[0] + uv[1][0] * w[1] + uv[2][0] * w[2];
                let v = uv[0][1] * w[0] + uv[1][1] * w[1] + uv[2][1] * w[2];
                self.pages[*page].bilinear(u, v)
            }
        };
        let floor = self.areas[t.piece].min_light as f32 / 128.0;
        for c in &mut rgb {
            *c = c.max(floor);
        }
        Some(Sample {
            dist,
            rgb,
            piece: t.piece,
            lightmap: matches!(t.light, TriLight::Map { .. }),
        })
    }

    /// `at` (on `t`) when the composed world keeps it: in the piece's region and outside its cuts. A point past the
    /// region's sides is moved onto them, a point in a cut across the cut's nearest side wall, and either is kept when
    /// it still lies on the triangle (the composer clips the triangle there).
    fn kept_point(&self, t: &LitTri, mut at: V3) -> Option<V3> {
        let area = &self.areas[t.piece];
        let r = &area.region;
        for _ in 0..4 {
            let to = if at.x < r.min[0] || at.x > r.max[0] || at.z < r.min[2] || at.z > r.max[2] {
                V3::new(
                    at.x.clamp(r.min[0] + 0.5, r.max[0] - 0.5),
                    at.y,
                    at.z.clamp(r.min[2] + 0.5, r.max[2] - 0.5),
                )
            } else if let Some(c) = area.cuts.iter().find(|c| inside(at, c)) {
                let moves = [
                    (at.x - c.min[0], V3::new(c.min[0] - 0.5, at.y, at.z)),
                    (c.max[0] - at.x, V3::new(c.max[0] + 0.5, at.y, at.z)),
                    (at.z - c.min[2], V3::new(at.x, at.y, c.min[2] - 0.5)),
                    (c.max[2] - at.z, V3::new(at.x, at.y, c.max[2] + 0.5)),
                ];
                moves
                    .iter()
                    .copied()
                    .fold((f32::INFINITY, at), |a, m| if m.0 < a.0 { m } else { a })
                    .1
            } else {
                break;
            };
            // back onto the triangle's plane, then refused unless inside it
            let on = to - t.n * t.n.dot(to - t.p[0]);
            let w = barycentric_raw(&t.p, on)?;
            if w.iter().any(|x| *x < -1.0e-3) {
                return None;
            }
            at = on;
        }
        (inside(at, r) && !area.cuts.iter().any(|c| inside(at, c))).then_some(at)
    }
}

impl Page {
    /// The light at lightmap coordinate (u, v), bilinear between texel centres, clamped at the edges (RENDER_2009.md
    /// 6.1: the lightmap pass samples with CLAMP); texel bytes in R, G, B order (dc-render's reading, REN-20).
    fn bilinear(&self, u: f32, v: f32) -> [f32; 3] {
        let x = (u * self.w as f32 - 0.5).clamp(0.0, (self.w - 1) as f32);
        let y = (v * self.h as f32 - 0.5).clamp(0.0, (self.h - 1) as f32);
        let (x0, y0) = (x.floor() as usize, y.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(self.w - 1), (y0 + 1).min(self.h - 1));
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let at = |xx: usize, yy: usize, ch: usize| self.rgb[(yy * self.w + xx) * 3 + ch] as f32;
        let mut o = [0f32; 3];
        for (ch, c) in o.iter_mut().enumerate() {
            let top = at(x0, y0, ch) * (1.0 - fx) + at(x1, y0, ch) * fx;
            let bottom = at(x0, y1, ch) * (1.0 - fx) + at(x1, y1, ch) * fx;
            *c = (top * (1.0 - fy) + bottom * fy) / 128.0;
        }
        o
    }
}

/// Barycentric weights of `p` (on the triangle's plane), `None` for a degenerate triangle.
fn barycentric_raw(t: &[V3; 3], p: V3) -> Option<[f32; 3]> {
    let (e0, e1, e2) = (t[1] - t[0], t[2] - t[0], p - t[0]);
    let (d00, d01, d11) = (e0.dot(e0), e0.dot(e1), e1.dot(e1));
    let (d20, d21) = (e2.dot(e0), e2.dot(e1));
    let den = d00 * d11 - d01 * d01;
    if den.abs() < 1.0e-12 {
        return None;
    }
    let v = (d11 * d20 - d01 * d21) / den;
    let w = (d00 * d21 - d01 * d20) / den;
    Some([1.0 - v - w, v, w])
}

/// Barycentric weights clamped into the triangle.
fn barycentric(t: &[V3; 3], p: V3) -> [f32; 3] {
    let w = barycentric_raw(t, p).unwrap_or([1.0, 0.0, 0.0]);
    let c = w.map(|x| x.max(0.0));
    let s = c[0] + c[1] + c[2];
    if s > 0.0 {
        c.map(|x| x / s)
    } else {
        [1.0, 0.0, 0.0]
    }
}

/// The point of triangle `t` nearest to `p` (the region test over the vertices, edges and face).
fn closest_on_triangle(p: V3, t: &[V3; 3]) -> V3 {
    let (a, b, c) = (t[0], t[1], t[2]);
    let (ab, ac, ap) = (b - a, c - a, p - a);
    let (d1, d2) = (ab.dot(ap), ac.dot(ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = p - b;
    let (d3, d4) = (ab.dot(bp), ac.dot(bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return a + ab * (d1 / (d1 - d3));
    }
    let cp = p - c;
    let (d5, d6) = (ab.dot(cp), ac.dot(cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return a + ac * (d2 / (d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        return b + (c - b) * ((d4 - d3) / ((d4 - d3) + (d5 - d6)));
    }
    let den = 1.0 / (va + vb + vc);
    a + ab * (vb * den) + ac * (vc * den)
}

/// The weight of a piece's light at distance `d`: 1 to [`MATCH_NEAR`], 0 from [`MATCH_FAR`], linear between.
pub fn match_weight(d: f32) -> f32 {
    ((MATCH_FAR - d) / (MATCH_FAR - MATCH_NEAR)).clamp(0.0, 1.0)
}

/// The boxes [`PieceLight::load`] needs for a project's matched solids: each solid's bounding sphere's box grown by
/// [`MATCH_FAR`].
pub fn match_boxes(p: &Project) -> Vec<BoxF> {
    p.solids
        .iter()
        .filter(|s| s.light == Some(SolidLight::Mode(LightMode::Match)))
        .map(|s| {
            let r = V3::from_array(s.size).length() * 0.5 + MATCH_FAR;
            BoxF {
                min: [s.pos[0] - r, s.pos[1] - r, s.pos[2] - r],
                max: [s.pos[0] + r, s.pos[1] + r, s.pos[2] + r],
            }
        })
        .collect()
}

/// A convex polygon clipped to `lo <= p[axis] <= hi`; a corner made on a cell line lies exactly on it, so
/// neighbouring cells share their corners.
fn slab(poly: &[V3], axis: usize, lo: f32, hi: f32) -> Vec<V3> {
    let get = |v: V3| v.to_array()[axis];
    let half = |pts: &[V3], bound: f32, sign: f32| -> Vec<V3> {
        let mut out = Vec::with_capacity(pts.len() + 2);
        for i in 0..pts.len() {
            let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
            let (da, db) = ((get(a) - bound) * sign, (get(b) - bound) * sign);
            if da >= 0.0 {
                out.push(a);
            }
            if (da >= 0.0) != (db >= 0.0) {
                let t = da / (da - db);
                let mut q = (a + (b - a) * t).to_array();
                q[axis] = bound;
                out.push(V3::from_array(q));
            }
        }
        out
    };
    let a = half(poly, lo, 1.0);
    if a.len() < 3 {
        return Vec::new();
    }
    half(&a, hi, -1.0)
}

/// A polygon cut on the world's axis grid of `MATCH_CELL` (larger for a face past [`MAX_CELLS`]) across the two
/// axes its normal leans least along; a polygon with its own per-corner data is kept whole.
fn cells_of(poly: &Poly) -> Vec<Poly> {
    if poly.corner_uvs.is_some() || poly.corner_normals.is_some() || poly.corners.len() < 3 {
        return vec![poly.clone()];
    }
    let n = poly.plane.n.to_array().map(f32::abs);
    let main = if n[0] >= n[1] && n[0] >= n[2] {
        0
    } else if n[1] >= n[2] {
        1
    } else {
        2
    };
    let (ax, bx) = match main {
        0 => (2, 1),
        1 => (0, 2),
        _ => (0, 1),
    };
    let range = |axis: usize| {
        let vals = poly.corners.iter().map(|c| c.to_array()[axis]);
        let lo = vals.clone().fold(f32::INFINITY, f32::min);
        let hi = vals.fold(f32::NEG_INFINITY, f32::max);
        (lo, hi)
    };
    let ((a0, a1), (b0, b1)) = (range(ax), range(bx));
    let mut cell = MATCH_CELL;
    while ((a1 - a0) / cell + 1.0) * ((b1 - b0) / cell + 1.0) > MAX_CELLS as f32 {
        cell *= 2.0;
    }
    let mut out = Vec::new();
    let mut ia = (a0 / cell).floor();
    while ia * cell < a1 {
        let strip = slab(&poly.corners, ax, ia * cell, (ia + 1.0) * cell);
        if strip.len() >= 3 {
            let mut ib = (b0 / cell).floor();
            while ib * cell < b1 {
                let piece = slab(&strip, bx, ib * cell, (ib + 1.0) * cell);
                if piece.len() >= 3 && area(&piece) > 1.0e-3 {
                    let mut q = poly.clone();
                    q.corners = piece;
                    out.push(q);
                }
                ib += 1.0;
            }
        }
        ia += 1.0;
    }
    if out.is_empty() {
        vec![poly.clone()]
    } else {
        out
    }
}

fn area(pts: &[V3]) -> f32 {
    let mut s = V3::ZERO;
    for i in 1..pts.len() - 1 {
        s = s + (pts[i] - pts[0]).cross(pts[i + 1] - pts[0]);
    }
    s.length() * 0.5
}

/// The drawn polygons and their corner colours, with every solid's `light` applied.
#[derive(Debug, Clone, Default)]
pub struct Lit {
    pub polys: Vec<Poly>,
    pub colours: Vec<Vec<u32>>,
    /// Matched solids no corner of which found a piece surface (`light.unmatched`).
    pub unmatched: Vec<String>,
    /// Corners that took some piece light.
    pub matched_corners: usize,
}

/// Lights `polys` (with `sources`, the solid id of each; other sources keep the bake): a solid with a value gets
/// it at every corner (MAP-127); a matched solid is cut into cells and each corner blends the nearest piece light
/// with its bake by distance (MAP-128). Everything else is [`bake::bake_poly`] as before.
pub fn light_polys(
    polys: &[Poly],
    sources: &[&str],
    p: &Project,
    input: &BakeInput<'_>,
    pieces: Option<&PieceLight>,
) -> Lit {
    let light: BTreeMap<&str, SolidLight> = p
        .solids
        .iter()
        .filter_map(|s| s.light.map(|l| (s.id.as_str(), l)))
        .collect();
    let mut out = Lit::default();
    let mut found: BTreeMap<&str, bool> = BTreeMap::new();
    let mut cache: BTreeMap<([u32; 3], [u32; 3]), Option<Sample>> = BTreeMap::new();
    for (i, poly) in polys.iter().enumerate() {
        let source = sources.get(i).copied().unwrap_or("");
        match light.get(source).copied() {
            None | Some(SolidLight::Mode(LightMode::Bake)) => {
                out.colours.push(bake::bake_poly(input, poly));
                out.polys.push(poly.clone());
            }
            Some(SolidLight::Mode(LightMode::Match)) => {
                let hit = found.entry(source).or_insert(false);
                for q in cells_of(poly) {
                    let base = bake::bake_poly(input, &q);
                    let colours = q
                        .corners
                        .iter()
                        .zip(base)
                        .map(|(c, b)| {
                            let key = (
                                [c.x.to_bits(), c.y.to_bits(), c.z.to_bits()],
                                [
                                    q.plane.n.x.to_bits(),
                                    q.plane.n.y.to_bits(),
                                    q.plane.n.z.to_bits(),
                                ],
                            );
                            let s = *cache
                                .entry(key)
                                .or_insert_with(|| pieces.and_then(|pl| pl.sample(*c, q.plane.n)));
                            let Some(s) = s else {
                                return b;
                            };
                            let w = match_weight(s.dist);
                            if w <= 0.0 {
                                return b;
                            }
                            *hit = true;
                            out.matched_corners += 1;
                            let own = light_of_argb(b);
                            argb([0, 1, 2].map(|ch| s.rgb[ch] * w + own[ch] * (1.0 - w)))
                        })
                        .collect();
                    out.colours.push(colours);
                    out.polys.push(q);
                }
            }
            Some(l) => {
                let c = argb(l.rgb().unwrap_or([1.0; 3]));
                out.colours.push(vec![c; poly.corners.len()]);
                out.polys.push(poly.clone());
            }
        }
    }
    out.unmatched = found
        .into_iter()
        .filter(|(_, hit)| !hit)
        .map(|(id, _)| id.to_string())
        .collect();
    out
}

/// The answer of `dc-mapkit light`: the nearest piece surface's light at a point and the map's bake there.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct LightAt {
    pub at: [f32; 3],
    pub normal: [f32; 3],
    /// The light an upward-facing (or `normal`-facing) corner of a solid there gets from the bake (MAP-44).
    pub bake: [f32; 3],
    /// The nearest piece surface facing that way, within [`MATCH_FAR`].
    pub piece: Option<PieceAt>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct PieceAt {
    pub id: String,
    pub dist: f32,
    /// The light (1.0 = 0x80), what `light = [r, g, b]` takes.
    pub light: [f32; 3],
    /// The same as vertex colour bytes.
    pub bytes: [u8; 3],
    pub lightmap: bool,
}

/// The light of the nearest piece surface facing along `normal` at `at`, and the bake there.
pub fn light_at(
    p: &Project,
    h: &crate::project::Heights,
    at: [f32; 3],
    normal: [f32; 3],
    read: Option<&mut dc_world::compose::RomRead<'_>>,
) -> Result<LightAt, String> {
    let n = V3::from_array(normal)
        .normalized()
        .unwrap_or(V3::new(0.0, 1.0, 0.0));
    let q = V3::from_array(at);
    let input = BakeInput {
        settings: &p.settings,
        bake: &p.build.bake,
        terrain: p.terrain.as_ref().map(|t| (t, h)),
        occluders: &[],
    };
    let bake = light_of_argb(bake::colour_at(&input, n, q));
    let mut piece = None;
    if let Some(read) = read {
        let r = MATCH_FAR;
        let wanted = [BoxF {
            min: [at[0] - r, at[1] - r, at[2] - r],
            max: [at[0] + r, at[1] + r, at[2] + r],
        }];
        let pl = PieceLight::load(&p.pieces, read, &wanted)?;
        piece = pl.sample(q, n).map(|s| PieceAt {
            id: p.pieces[s.piece].id.clone(),
            dist: s.dist,
            light: s.rgb,
            bytes: s.rgb.map(|c| byte(c) as u8),
            lightmap: s.lightmap,
        });
    }
    Ok(LightAt {
        at,
        normal: n.to_array(),
        bake,
        piece,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::{build, build_with_reader, Assets};
    use crate::script::{generate, RunOptions};
    use crate::template::{self, Template};

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("dc-mapkit-light-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// The worlds of the committed templates, the committed example generators and a map with a ROM piece (the
    /// composer's fixture world, its composed world too), built before `light` existed (origin/master 773650cc7):
    /// a project without the field builds the same bytes (MAP-127).
    #[test]
    fn projects_without_light_build_the_bytes_they_built_before() {
        let mut got = Vec::new();
        for t in Template::ALL {
            let dir = scratch(t.name());
            let made = template::make(t, "Digest", "tests", 11);
            crate::cli::write_project(&dir, &made, t).unwrap();
            let (p, h) = Project::open(&dir).unwrap();
            let b = build(&p, &h, &Assets::new(&dir), &p.build).unwrap();
            got.push((t.name().to_string(), dc_rom::sha256_hex(&b.dat)));
        }
        for (name, text) in [
            (
                "arena_symmetric",
                include_str!("../../../examples/mapkit/arena_symmetric.lua"),
            ),
            (
                "canyon_river",
                include_str!("../../../examples/mapkit/canyon_river.lua"),
            ),
            (
                "koth_tower",
                include_str!("../../../examples/mapkit/koth_tower.lua"),
            ),
        ] {
            let dir = scratch(name);
            let made = template::make(Template::Flat, "Example", "tests", 7);
            crate::cli::write_project(&dir, &made, Template::Flat).unwrap();
            let (p, h) = Project::open(&dir).unwrap();
            let g = generate(&p, &h, text, &RunOptions::default()).unwrap();
            let b = build(&g.project, &g.heights, &Assets::new(&dir), &g.project.build).unwrap();
            got.push((name.to_string(), dc_rom::sha256_hex(&b.dat)));
        }
        let (dir, p, h) = piece_project("digest");
        let mut read = dc_world::compose::fixture::reader();
        let b = build_with_reader(
            &p,
            &h,
            &Assets::new(&dir),
            &p.build,
            Some(&mut read as &mut dc_world::compose::RomRead<'_>),
        )
        .unwrap();
        got.push(("piece".into(), dc_rom::sha256_hex(&b.dat)));
        got.push((
            "piece composed".into(),
            dc_rom::sha256_hex(b.composed.as_ref().unwrap()),
        ));
        let want = [
            (
                "flat",
                "1561342c2cde146294bcea49e195041ff122ab409244317de791468fba9522bc",
            ),
            (
                "arena",
                "3b11e50c7e921feb2031812ae5d9d4f0adcd02c446785f70bb3c7a10b25b09ec",
            ),
            (
                "starter",
                "db91c2574bc6a986f4a806d874b66c63c912b6116fdec3d9916a559a7bba73f0",
            ),
            (
                "arena_symmetric",
                "610d74031122e77e2c7e760973aeffaf644ac22af7419af1be80355c66476caf",
            ),
            (
                "canyon_river",
                "2a565d74ccb9e8e6035c8f1d856a24ba00143b47e5a37521b261c1cd51794bea",
            ),
            (
                "koth_tower",
                "25e9c229a45f38ffe771a818a57ca3d7e15ddccd2e05b9076a78ac0743d0e25f",
            ),
            (
                "piece",
                "8cdea36c22fb6b0481261fefa63d38e617d89deac961aa5b8168cc726499eff0",
            ),
            (
                "piece composed",
                "91a3643115f72e8c5a9b0d324ca8537de64fc1b936df308f34b14857ebb5b516",
            ),
        ];
        let want: Vec<(String, String)> = want
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        // The digests were recorded on 64-bit Windows. The example generators place things with `math.sin` and
        // `math.cos`, whose last bits belong to the platform's C library (koth_tower's world differs on 32-bit
        // Windows): the exact bytes are compared where they were recorded, every other target builds every
        // project and checks the list.
        if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
            assert_eq!(got, want);
        } else {
            let names =
                |v: &[(String, String)]| v.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>();
            assert_eq!(names(&got), names(&want));
            assert!(got.iter().all(|(_, d)| d.len() == 64), "{got:?}");
        }
    }

    fn input(p: &Project) -> BakeInput<'_> {
        BakeInput {
            settings: &p.settings,
            bake: &p.build.bake,
            terrain: None,
            occluders: &[],
        }
    }

    fn slab(id: &str, x0: f32, x1: f32, light: Option<SolidLight>) -> crate::project::Solid {
        crate::project::Solid {
            id: id.into(),
            pos: [(x0 + x1) * 0.5, -8.0, 0.0],
            size: [x1 - x0, 16.0, 128.0],
            material: "ground".into(),
            light,
            ..Default::default()
        }
    }

    fn polys_of(s: &crate::project::Solid) -> Vec<Poly> {
        crate::geom::solid_polys(s, &|_| crate::geom::Surface::default()).unwrap()
    }

    /// MAP-127: a value lights every corner of the solid with it (and nothing else changes); the field is written only
    /// when given, `"bake"` through `solid.set` clears it, and a value past 2 is refused.
    #[test]
    fn a_value_lights_every_corner_and_the_field_is_written_only_when_given() {
        let made = template::make(Template::Flat, "Light", "tests", 1);
        let mut p = made.project.clone();
        let s = slab("solid_900", 0.0, 256.0, Some(SolidLight::Value(0.75)));
        p.solids.push(s.clone());
        let polys = polys_of(&s);
        let lit = light_polys(
            &polys,
            &vec!["solid_900"; polys.len()],
            &p,
            &input(&p),
            None,
        );
        assert_eq!(lit.polys.len(), polys.len());
        assert!(
            lit.colours.iter().flatten().all(|c| *c == 0xFF60_6060),
            "{:x?}",
            lit.colours
        );
        let rgb = slab(
            "solid_901",
            0.0,
            256.0,
            Some(SolidLight::Rgb([1.0, 0.5, 0.25])),
        );
        p.solids.push(rgb.clone());
        let lit = light_polys(&polys_of(&rgb), &["solid_901"; 6], &p, &input(&p), None);
        assert!(lit.colours.iter().flatten().all(|c| *c == 0xFF80_4020));
        // other sources keep the bake
        let plain = slab("solid_902", 0.0, 256.0, None);
        let lit = light_polys(&polys_of(&plain), &["solid_902"; 6], &p, &input(&p), None);
        assert_eq!(lit.colours, bake::bake_polys(&input(&p), &polys_of(&plain)));
        // the JSON
        let text = serde_json::to_string(&plain).unwrap();
        assert!(!text.contains("light"), "{text}");
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["light"], serde_json::json!(0.75));
        let back: crate::project::Solid =
            serde_json::from_value(serde_json::json!({"id": "solid_1", "light": "match"})).unwrap();
        assert_eq!(back.light, Some(SolidLight::Mode(LightMode::Match)));
        let back: crate::project::Solid =
            serde_json::from_value(serde_json::json!({"id": "solid_1", "light": [0.5, 0.6, 0.7]}))
                .unwrap();
        assert_eq!(back.light, Some(SolidLight::Rgb([0.5, 0.6, 0.7])));
        // ops
        let mut h = made.heights.clone();
        let mut q = made.project.clone();
        let add: crate::ops::Op = serde_json::from_value(serde_json::json!({
            "op": "solid.add", "kind": "box", "pos": [0, 8, 0], "size": [64, 16, 64], "material": "ground",
            "light": "match"
        }))
        .unwrap();
        crate::ops::apply(&mut q, &mut h, &[add]).unwrap();
        let id = q.solids.last().unwrap().id.clone();
        assert_eq!(
            q.solids.last().unwrap().light,
            Some(SolidLight::Mode(LightMode::Match))
        );
        let clear: crate::ops::Op = serde_json::from_value(
            serde_json::json!({"op": "solid.set", "id": id, "light": "bake"}),
        )
        .unwrap();
        crate::ops::apply(&mut q, &mut h, &[clear]).unwrap();
        assert_eq!(q.solids.last().unwrap().light, None);
        let bad: crate::ops::Op =
            serde_json::from_value(serde_json::json!({"op": "solid.set", "id": id, "light": 2.5}))
                .unwrap();
        let e = crate::ops::apply(&mut q, &mut h, &[bad]).unwrap_err();
        assert!(
            e.items
                .iter()
                .any(|d| d.code == crate::diag::Code::SolidLight),
            "{:?}",
            e.items
        );
        // validate refuses one written by hand, and warns in a lightmapped map
        let mut r = made.project.clone();
        r.solids
            .push(slab("solid_903", 0.0, 64.0, Some(SolidLight::Value(-1.0))));
        let dir = scratch("validate");
        crate::cli::write_project(&dir, &made, Template::Flat).unwrap();
        let d = crate::validate::validate(&dir, &r, &made.heights);
        assert!(d
            .items
            .iter()
            .any(|x| x.code == crate::diag::Code::SolidLight));
        r.solids.last_mut().unwrap().light = Some(SolidLight::Value(1.0));
        r.build.bake.lightmap = 10.0;
        let d = crate::validate::validate(&dir, &r, &made.heights);
        assert!(d
            .items
            .iter()
            .any(|x| x.code == crate::diag::Code::LightIgnored));
    }

    /// MAP-128 on the composer's fixture piece (its floor at y 0, every vertex colour 0x80, the region ending at
    /// x 600): a slab from x 600 to 1,000 beside it is cut into cells; its corners on the region's edge take the
    /// piece's 0x80, those 256 units and more away keep the bake, the ones between blend; a slab far away keeps the
    /// bake everywhere and is reported. The build counts the matched corners and warns for the far one.
    #[test]
    fn a_matched_slab_takes_the_piece_floor_light_at_its_edge_and_fades_into_the_bake() {
        let (dir, mut p, h) = piece_project("match");
        let near = slab(
            "solid_900",
            600.0,
            1_000.0,
            Some(SolidLight::Mode(LightMode::Match)),
        );
        let far = slab(
            "solid_901",
            3_000.0,
            3_200.0,
            Some(SolidLight::Mode(LightMode::Match)),
        );
        p.solids.push(near.clone());
        p.solids.push(far.clone());
        p.next_id = 1_000;
        let mut read = dc_world::compose::fixture::reader();
        let pl = PieceLight::load(&p.pieces, &mut read, &match_boxes(&p)).unwrap();
        assert!(pl.triangles() > 0);
        let s = pl
            .sample(V3::new(600.0, 0.0, 10.0), V3::new(0.0, 1.0, 0.0))
            .unwrap();
        assert!(s.dist < 1.0 && !s.lightmap, "{s:?}");
        assert_eq!(s.rgb, [1.0; 3]);
        // a wall-facing normal finds no floor
        assert!(pl
            .sample(V3::new(600.0, 0.0, 10.0), V3::new(1.0, 0.0, 0.0))
            .is_none_or(|s| s.dist > 50.0));
        let polys = polys_of(&near);
        let lit = light_polys(
            &polys,
            &vec!["solid_900"; polys.len()],
            &p,
            &input(&p),
            Some(&pl),
        );
        assert!(
            lit.polys.len() > polys.len() * 4,
            "cut into cells: {}",
            lit.polys.len()
        );
        let bake_top = bake::colour_at(&input(&p), V3::new(0.0, 1.0, 0.0), V3::ZERO);
        assert_ne!(bake_top, 0xFF80_8080);
        let mut edge = 0;
        for (q, cs) in lit.polys.iter().zip(&lit.colours) {
            if q.plane.n.y < 0.9 {
                continue;
            }
            for (c, col) in q.corners.iter().zip(cs) {
                if c.x <= 600.5 {
                    assert_eq!(*col, 0xFF80_8080, "{c:?}");
                    edge += 1;
                } else if c.x >= 600.0 + MATCH_FAR {
                    assert_eq!(*col, bake_top, "{c:?}");
                } else {
                    let w = match_weight(c.x - 599.5);
                    let want =
                        argb([0, 1, 2].map(|ch| 1.0 * w + light_of_argb(bake_top)[ch] * (1.0 - w)));
                    assert_eq!(*col, want, "{c:?}");
                }
            }
        }
        assert!(edge >= 2);
        assert!(lit.unmatched.is_empty());
        let lit = light_polys(
            &polys_of(&far),
            &["solid_901"; 6],
            &p,
            &input(&p),
            Some(&pl),
        );
        assert_eq!(lit.unmatched, vec!["solid_901".to_string()]);
        // the build
        let mut read = dc_world::compose::fixture::reader();
        let b = build_with_reader(
            &p,
            &h,
            &Assets::new(&dir),
            &p.build,
            Some(&mut read as &mut dc_world::compose::RomRead<'_>),
        )
        .unwrap();
        assert!(b.stats.light_matched > 0);
        let unmatched: Vec<_> = b
            .diagnostics
            .items
            .iter()
            .filter(|d| d.code == crate::diag::Code::LightUnmatched)
            .map(|d| d.path.clone())
            .collect();
        assert_eq!(unmatched, vec!["solids.solid_901".to_string()]);
        assert!(b.composed.is_some());
    }

    /// MAP-128 reads a lightmap texel bilinearly at the nearest kept point; a point in a cut moves across the cut's
    /// nearest side, and a point past the region's side onto it.
    #[test]
    fn a_lightmapped_floor_is_read_at_the_nearest_point_the_composer_keeps() {
        // a 4 x 1 page: 0x40, 0x80, 0xC0, 0xFF along u
        let rgb: Vec<u8> = [0x40u8, 0x80, 0xC0, 0xFF]
            .iter()
            .flat_map(|v| [*v; 3])
            .collect();
        let mut pl = PieceLight {
            pages: vec![Page { w: 4, h: 1, rgb }],
            areas: vec![Area {
                region: BoxF {
                    min: [0.0, -100.0, 0.0],
                    max: [400.0, 100.0, 400.0],
                },
                cuts: vec![BoxF {
                    min: [100.0, -10.0, -10.0],
                    max: [200.0, 50.0, 410.0],
                }],
                min_light: 0,
            }],
            ..PieceLight::default()
        };
        // a floor from x 0 to 400 whose u runs 0..1 along x
        let p = [
            V3::new(0.0, 0.0, 0.0),
            V3::new(0.0, 0.0, 400.0),
            V3::new(400.0, 0.0, 400.0),
        ];
        let q = [
            V3::new(0.0, 0.0, 0.0),
            V3::new(400.0, 0.0, 400.0),
            V3::new(400.0, 0.0, 0.0),
        ];
        for t in [p, q] {
            pl.tris.push(LitTri {
                p: t,
                n: V3::new(0.0, 1.0, 0.0),
                light: TriLight::Map {
                    page: 0,
                    uv: t.map(|v| [v.x / 400.0, 0.5]),
                },
                piece: 0,
            });
        }
        pl.index();
        let up = V3::new(0.0, 1.0, 0.0);
        // texel centres at x 50, 150, 250, 350
        let s = pl.sample(V3::new(250.0, 0.0, 200.0), up).unwrap();
        assert!(s.lightmap && s.dist < 1.0e-3);
        assert!((s.rgb[0] - 0xC0 as f32 / 128.0).abs() < 1.0e-4, "{s:?}");
        let s = pl.sample(V3::new(300.0, 0.0, 200.0), up).unwrap();
        assert!(
            (s.rgb[0] - (0xC0 + 0xFF) as f32 / 2.0 / 128.0).abs() < 1.0e-4,
            "{s:?}"
        );
        // in the cut (x 100 .. 200): moved to its nearer side, x 99.5
        let s = pl.sample(V3::new(120.0, 0.0, 200.0), up).unwrap();
        assert!((s.dist - 20.5).abs() < 1.0e-3, "{s:?}");
        // past the floor and the region (x > 400): its edge at x 400, the last texel
        let s = pl.sample(V3::new(450.0, 5.0, 200.0), up).unwrap();
        assert!(
            (s.dist - (50.0f32 * 50.0 + 25.0).sqrt()).abs() < 1.0e-2,
            "{s:?}"
        );
        assert!((s.rgb[0] - 0xFF as f32 / 128.0).abs() < 1.0e-4);
        // min_light lifts it
        pl.areas[0].min_light = 0x90;
        let s = pl.sample(V3::new(10.0, 0.0, 200.0), up).unwrap();
        assert_eq!(s.rgb, [0x90 as f32 / 128.0; 3]);
        // nothing within reach
        assert!(pl.sample(V3::new(2_000.0, 0.0, 200.0), up).is_none());
    }

    /// The cells of a face share their corners on the cell lines and cover it exactly.
    #[test]
    fn a_face_is_cut_into_cells_that_cover_it() {
        let s = slab("solid_1", 10.0, 110.0, None);
        for poly in polys_of(&s) {
            let cells = cells_of(&poly);
            let total: f32 = cells.iter().map(|c| area(&c.corners)).sum();
            assert!((total - area(&poly.corners)).abs() < 1.0e-2 * area(&poly.corners).max(1.0));
            for c in &cells {
                assert_eq!(c.plane, poly.plane);
            }
            if poly.plane.n.y > 0.9 {
                // x 10..110 over the lines 32, 64, 96; z -64..64 over -32, 0, 32: 4 x 4
                assert_eq!(cells.len(), 16);
            }
        }
    }

    /// A flat project with the composer's fixture piece at the origin (as `build`'s own piece test).
    fn piece_project(tag: &str) -> (std::path::PathBuf, Project, crate::project::Heights) {
        use dc_world::compose::fixture;
        let dir = scratch(tag);
        let made = template::make(Template::Flat, "Piece", "tests", 1);
        crate::cli::write_project(&dir, &made, Template::Flat).unwrap();
        let (mut p, mut h) = Project::open(&dir).unwrap();
        let op: crate::ops::Op = serde_json::from_value(serde_json::json!({
            "op": "piece.add", "world": fixture::WORLD, "pos": [0.0, 0.0, 0.0],
            "region": {"min": [-900.0, -600.0, -900.0], "max": [600.0, 1100.0, 900.0]}
        }))
        .unwrap();
        crate::ops::apply(&mut p, &mut h, &[op]).unwrap();
        (dir, p, h)
    }
}
