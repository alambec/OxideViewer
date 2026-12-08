//! Aperture of a beam at a control point: the exact union of the open leaf
//! pairs of its MLC cut by its jaws, else the rectangle of its jaws, as
//! counter-clockwise rectilinear outlines in the isocentre plane (mm, axes
//! X_b and Y_b of the beam limiting device system). A dual-layer MLC
//! (`MLCX1` and `MLCX2`) lets through, in each sub-band of the merged
//! boundaries of its two layers, the intersection of the intervals of the
//! pairs of each layer covering it, cut by the jaws. Never a guess: a
//! device of a type the viewer does not handle, devices given in the
//! enhanced sequence only, a beam other than photons, two MLCs, positions
//! that cannot be read or a field open on one axis give no aperture
//! (`ApertureRefusal`), never the rectangle of the jaws in its stead.
//!
//! The field of an electron beam (`electron_field`) is made by its
//! applicator and its blocks, never by its jaws nor its MLC (opened beyond
//! the applicator): the applicator's opening (drawn in the isocentre plane,
//! the standard fixing no plane for it; a circle as a polygon of
//! `CIRCLE_SIDES` sides) ∩ the union of its APERTURE blocks (the insert, an
//! editor's practice; PS3.3 C.8.8.14.4 for the union) − the union of its
//! SHIELDING blocks, by polygon operations (`crate::zone`, `i_overlay`).
//! `field` gives the one or the other by the beam's radiation; a photon
//! beam with an applicator (a stereotactic cone, a `PHOTON_*` applicator)
//! gets its aperture cut by the applicator's opening the same way
//! (`ApplicatorField`), never its jaws alone, and no field when that opening
//! cannot be read.

use super::accessories::{BlockType, CIRCLE_SIDES};
use super::{Beam, BeamIssue, ControlPoint, DeviceType, LimitingDevice};
use crate::zone::{self, MultiPolygon, Polygon};

/// Leaf pairs whose leaves are this close or closer (mm) are closed: the
/// slit of parked leaves is not an opening. With two layers, the
/// intersection of the pairs covering a sub-band: open layers overlapping
/// by no more than this leave no opening either.
pub const CLOSED_GAP_MM: f64 = 0.5;

/// The MLC, or one layer of the dual-layer MLC, of an aperture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MlcSummary {
    pub kind: DeviceType,
    /// Its layer (`DeviceType::layer`: 1 for `MLCX1`, 2 for `MLCX2`);
    /// `None` for a single-layer MLC.
    pub layer: Option<u8>,
    /// Number of leaf pairs.
    pub pairs: usize,
    /// Pairs that shape the field: leaves more than `CLOSED_GAP_MM` apart
    /// and not wholly hidden by the jaws (with two layers: pairs covering a
    /// part of the aperture).
    pub open: usize,
}

/// The outlines one layer of a dual-layer MLC would let through alone, cut
/// by the jaws (drawn thin, under the aperture).
#[derive(Debug, Clone, PartialEq)]
pub struct LayerOutlines {
    pub layer: u8,
    /// As `Aperture::outlines`.
    pub outlines: Vec<Vec<[f64; 2]>>,
}

/// What a beam lets through at a control point, in the isocentre plane (mm,
/// beam limiting device axes X_b and Y_b).
#[derive(Debug, Clone, PartialEq)]
pub struct Aperture {
    /// `[x1, x2, y1, y2]`: the jaws when both axes have some (`jaws`), else
    /// the bounding box of the outlines (all zero without outline).
    pub rect: [f64; 4],
    /// Whether `rect` is the jaws'.
    pub jaws: bool,
    /// Closed counter-clockwise outlines of `[x, y]` vertices (the first
    /// one not repeated), one per connected part, bottom first along the
    /// axis across the leaves; empty: the field is closed.
    pub outlines: Vec<Vec<[f64; 2]>>,
    /// Area of the opening (mm²): the sum of the rectangles of the open
    /// pairs (sub-bands with two layers), which is the area of the outlines.
    pub area_mm2: f64,
    /// The MLC (one summary), or the two layers of a dual-layer MLC (layer
    /// 1 first); empty for jaws only.
    pub mlc: Vec<MlcSummary>,
    /// With two layers, each layer's own outlines (layer 1 first); empty
    /// otherwise.
    pub layers: Vec<LayerOutlines>,
}

/// Why a beam has no aperture at a control point, in the order the rules
/// apply: `UnknownDevice`, `NoRadiation` or `NotPhoton`, `EnhancedDevices`,
/// `NoDevice`, `TwoMlcs`, `Unreadable`, `Open`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApertureRefusal {
    /// A device of a type the viewer does not handle (the first one noted
    /// in `Beam::issues`), whatever the other devices: jaws alone are not
    /// the field of a beam that has other devices.
    UnknownDevice(String),
    /// No beam limiting device declared, the devices being given by the
    /// Enhanced RT Beam Limiting Device Sequence, not read
    /// (`BeamIssue::EnhancedDevices`).
    EnhancedDevices,
    /// No beam limiting device declared.
    NoDevice,
    /// The field is not bounded along this axis (`'X'` or `'Y'`): jaws of
    /// the other axis only, without MLC.
    Open(char),
    /// More than one MLC declared, other than the two layers `MLCX1` and
    /// `MLCX2` of a dual-layer MLC (an `MLCX` or an `MLCY` with a layer, a
    /// layer declared twice…).
    TwoMlcs,
    /// The positions of this device cannot be read at the control point
    /// (none, a wrong count, a value that is not finite, a type not
    /// declared), or its leaf boundaries cannot be used.
    Unreadable(DeviceType),
    /// Not a photon beam: electrons (their field is `electron_field`), ions.
    NotPhoton,
    /// A beam without Radiation Type (type 2 in RT Beams): not taken for
    /// photons, nor for electrons.
    NoRadiation,
}

/// The aperture of `beam` at control point `point` (positions inherited,
/// `Beam::points`; the last point beyond them).
pub fn aperture(beam: &Beam, point: usize) -> Result<Aperture, ApertureRefusal> {
    let unknown = beam.issues.iter().find_map(|issue| match issue {
        BeamIssue::UnknownDevice(kind) => Some(kind),
        _ => None,
    });
    if let Some(kind) = unknown {
        return Err(ApertureRefusal::UnknownDevice(kind.clone()));
    }
    if !beam.ion && beam.radiation.trim().is_empty() {
        return Err(ApertureRefusal::NoRadiation);
    }
    if beam.ion || !beam.radiation.trim().eq_ignore_ascii_case("PHOTON") {
        return Err(ApertureRefusal::NotPhoton);
    }
    if beam.devices.is_empty() {
        return Err(match beam.issues.contains(&BeamIssue::EnhancedDevices) {
            true => ApertureRefusal::EnhancedDevices,
            false => ApertureRefusal::NoDevice,
        });
    }
    let mlcs: Vec<DeviceType> = beam
        .devices
        .iter()
        .filter(|d| d.kind.is_mlc())
        .map(|d| d.kind)
        .collect();
    let dual =
        matches!(mlcs.as_slice(), [a, b] if a.layer().is_some() && b.layer().is_some() && a != b);
    if mlcs.len() > 1 && !dual {
        return Err(ApertureRefusal::TwoMlcs);
    }
    let cp = beam.points.get(point).or(beam.points.last());
    // The jaws of an axis all block: the intersection of their intervals.
    let (mut x, mut y): (Option<[f64; 2]>, Option<[f64; 2]>) = (None, None);
    let mut leaves = Vec::new();
    for device in &beam.devices {
        let p = readable(cp, device).ok_or(ApertureRefusal::Unreadable(device.kind))?;
        if device.kind.is_mlc() {
            leaves.push((device, p));
            continue;
        }
        let axis = if device.kind.along_x() {
            &mut x
        } else {
            &mut y
        };
        *axis = Some(match *axis {
            None => [p[0], p[1]],
            Some([lo, hi]) => [lo.max(p[0]), hi.min(p[1])],
        });
    }
    // Positions the point gives for a type it does not declare.
    if let Some(d) = cp.and_then(|cp| cp.devices.iter().find(|d| d.positions.is_none())) {
        return Err(ApertureRefusal::Unreadable(d.kind));
    }
    // Layer 1 first.
    leaves.sort_by_key(|(device, _)| device.kind.layer());
    match leaves.as_slice() {
        [(device, p)] => Ok(mlc_aperture(device, p, x, y)),
        [first, second] => Ok(layers_aperture(*first, *second, x, y)),
        _ => match (x, y) {
            (Some(x), Some(y)) => Ok(jaws_aperture(x, y)),
            (None, _) => Err(ApertureRefusal::Open('X')),
            (_, None) => Err(ApertureRefusal::Open('Y')),
        },
    }
}
/// The positions of `device` at the control point: two for jaws, `2N` for
/// an MLC whose boundaries can be used, all finite; else `None`.
fn readable<'a>(cp: Option<&'a ControlPoint>, device: &LimitingDevice) -> Option<&'a [f64]> {
    let p = cp?.device(device.kind)?.positions.as_deref()?;
    let count = match device.kind.is_mlc() {
        true => device
            .boundaries_valid()
            .then(|| device.pairs.checked_mul(2))??,
        false => 2,
    };
    (p.len() == count && p.iter().all(|v| v.is_finite())).then_some(p)
}

/// The rectangle of the jaws `x` and `y` (closed when they meet).
fn jaws_aperture(x: [f64; 2], y: [f64; 2]) -> Aperture {
    let open = x[1] > x[0] && y[1] > y[0];
    Aperture {
        rect: [x[0], x[1], y[0], y[1]],
        jaws: true,
        outlines: match open {
            true => vec![vec![[x[0], y[0]], [x[1], y[0]], [x[1], y[1]], [x[0], y[1]]]],
            false => Vec::new(),
        },
        area_mm2: if open {
            (x[1] - x[0]) * (y[1] - y[0])
        } else {
            0.0
        },
        mlc: Vec::new(),
        layers: Vec::new(),
    }
}

/// What one open leaf pair lets through, in (along the leaves, across):
/// `[a, b]` on the band `[lo, hi]`.
struct Band {
    lo: f64,
    hi: f64,
    a: f64,
    b: f64,
}

/// The union of the open pairs of `device` (positions `p`) cut by the jaws
/// `x` and `y` (when the beam has some).
fn mlc_aperture(
    device: &LimitingDevice,
    p: &[f64],
    x: Option<[f64; 2]>,
    y: Option<[f64; 2]>,
) -> Aperture {
    let n = device.pairs;
    let transposed = device.kind == DeviceType::MlcY;
    let (along, across) = if transposed { (y, x) } else { (x, y) };
    let cut = |lo: f64, hi: f64, jaws: Option<[f64; 2]>| match jaws {
        Some([j1, j2]) => (lo.max(j1), hi.min(j2)),
        None => (lo, hi),
    };
    let mut bands: Vec<Band> = (0..n)
        .filter_map(|i| {
            if p[n + i] - p[i] <= CLOSED_GAP_MM {
                return None;
            }
            let (a, b) = cut(p[i], p[n + i], along);
            let (b1, b2) = (device.boundaries[i], device.boundaries[i + 1]);
            let (lo, hi) = cut(b1.min(b2), b1.max(b2), across);
            (b > a && hi > lo).then_some(Band { lo, hi, a, b })
        })
        .collect();
    bands.sort_by(|u, v| u.lo.total_cmp(&v.lo));
    let summary = MlcSummary {
        kind: device.kind,
        layer: device.kind.layer(),
        pairs: n,
        open: bands.len(),
    };
    assemble(bands, transposed, x, y, vec![summary], Vec::new())
}

/// The aperture of the two layers `first` and `second` of a dual-layer MLC
/// along X (layer 1 first; `(device, positions)` each) cut by the jaws `x`
/// and `y`: the boundaries of both merged into sub-bands; in each one, the
/// intersection of the intervals of the pairs covering it (one layer when
/// the other does not reach it, nothing when neither does), closed when no
/// wider than `CLOSED_GAP_MM`, then cut by the jaws. Linear in the pairs
/// after sorting: a crafted file of many pairs costs no more.
fn layers_aperture(
    first: (&LimitingDevice, &[f64]),
    second: (&LimitingDevice, &[f64]),
    x: Option<[f64; 2]>,
    y: Option<[f64; 2]>,
) -> Aperture {
    let cut = |lo: f64, hi: f64, jaws: Option<[f64; 2]>| match jaws {
        Some([j1, j2]) => (lo.max(j1), hi.min(j2)),
        None => (lo, hi),
    };
    let layers = [first, second].map(|(device, p)| {
        let n = device.pairs;
        // Its pairs across the leaves, lowest band first: (lo, hi, a, b).
        let mut pairs: Vec<(f64, f64, f64, f64)> = (0..n)
            .map(|i| {
                let (b1, b2) = (device.boundaries[i], device.boundaries[i + 1]);
                (b1.min(b2), b1.max(b2), p[i], p[n + i])
            })
            .collect();
        pairs.sort_by(|u, v| u.0.total_cmp(&v.0));
        pairs
    });
    let mut cuts: Vec<f64> = layers
        .iter()
        .flatten()
        .flat_map(|&(lo, hi, _, _)| [lo, hi])
        .collect();
    cuts.sort_by(f64::total_cmp);
    cuts.dedup();
    let mut bands = Vec::new();
    // The pair of each layer under the sub-band, and the last pair of each
    // that shaped the field (counted once).
    let mut at = [0usize; 2];
    let mut counted: [Option<usize>; 2] = [None; 2];
    let mut open = [0usize; 2];
    for w in cuts.windows(2) {
        let (lo, hi) = (w[0], w[1]);
        let mut interval: Option<(f64, f64)> = None;
        let mut covering = [None; 2];
        for (k, pairs) in layers.iter().enumerate() {
            while at[k] < pairs.len() && pairs[at[k]].1 <= lo {
                at[k] += 1;
            }
            if let Some(&(plo, phi, a, b)) = pairs.get(at[k])
                && plo <= lo
                && phi >= hi
            {
                covering[k] = Some(at[k]);
                interval = Some(match interval {
                    None => (a, b),
                    Some((ia, ib)) => (ia.max(a), ib.min(b)),
                });
            }
        }
        let Some((a, b)) = interval.filter(|(a, b)| b - a > CLOSED_GAP_MM) else {
            continue;
        };
        let (a, b) = cut(a, b, x);
        let (lo, hi) = cut(lo, hi, y);
        if b > a && hi > lo {
            bands.push(Band { lo, hi, a, b });
            for ((pair, last), n) in covering.iter().zip(&mut counted).zip(&mut open) {
                if pair.is_some() && pair != last {
                    *last = *pair;
                    *n += 1;
                }
            }
        }
    }
    let summaries = [first, second]
        .iter()
        .zip(open)
        .map(|((device, _), open)| MlcSummary {
            kind: device.kind,
            layer: device.kind.layer(),
            pairs: device.pairs,
            open,
        })
        .collect();
    let outlines = [first, second]
        .iter()
        .map(|&(device, p)| LayerOutlines {
            layer: device.kind.layer().unwrap_or(0),
            outlines: mlc_aperture(device, p, x, y).outlines,
        })
        .collect();
    assemble(bands, false, x, y, summaries, outlines)
}

/// The aperture of open `bands` (sorted across) cut by the jaws `x` and `y`.
fn assemble(
    bands: Vec<Band>,
    transposed: bool,
    x: Option<[f64; 2]>,
    y: Option<[f64; 2]>,
    mlc: Vec<MlcSummary>,
    layers: Vec<LayerOutlines>,
) -> Aperture {
    // Consecutive bands are one part when contiguous and overlapping by a
    // positive length (a contact at a point makes two).
    let mut outlines = Vec::new();
    let mut start = 0;
    for k in 1..=bands.len() {
        let joined = bands.get(k).is_some_and(|above| {
            let below = &bands[k - 1];
            above.lo == below.hi && above.b.min(below.b) - above.a.max(below.a) > 0.0
        });
        if !joined {
            outlines.push(outline(&bands[start..k], transposed));
            start = k;
        }
    }
    let jaws = x.zip(y);
    let rect = match jaws {
        Some((x, y)) => [x[0], x[1], y[0], y[1]],
        None if outlines.is_empty() => [0.0; 4],
        None => outlines.iter().flatten().fold(
            [
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
            ],
            |[x1, x2, y1, y2], &[x, y]| [x1.min(x), x2.max(x), y1.min(y), y2.max(y)],
        ),
    };
    Aperture {
        rect,
        jaws: jaws.is_some(),
        area_mm2: bands.iter().map(|k| (k.b - k.a) * (k.hi - k.lo)).sum(),
        mlc,
        layers,
        outlines,
    }
}

/// The outline of contiguous bands (sorted across, each overlapping the
/// next): the right chain going up, then the left chain going down —
/// counter-clockwise in (along, across) — transposed and reversed for an
/// MLCY so that it stays counter-clockwise in (X, Y).
fn outline(bands: &[Band], transposed: bool) -> Vec<[f64; 2]> {
    let right = bands.iter().flat_map(|k| [[k.b, k.lo], [k.b, k.hi]]);
    let left = bands.iter().rev().flat_map(|k| [[k.a, k.hi], [k.a, k.lo]]);
    let ring = simplify(right.chain(left));
    match transposed {
        true => ring.iter().rev().map(|&[u, v]| [v, u]).collect(),
        false => ring,
    }
}

/// The ring without repeated vertices nor vertices on a straight run: the
/// outline is rectilinear, so those share x or y with both neighbours (a
/// repeated vertex too). The vertices are input values, never computed, so
/// they compare exactly. The closure of the ring needs nothing: it starts
/// at the lower right corner of the lowest band and ends at its lower left
/// one, both turns.
fn simplify(points: impl IntoIterator<Item = [f64; 2]>) -> Vec<[f64; 2]> {
    let mut ring: Vec<[f64; 2]> = Vec::new();
    for p in points {
        while ring.len() >= 2 && aligned(ring[ring.len() - 2], ring[ring.len() - 1], p) {
            ring.pop();
        }
        ring.push(p);
    }
    ring
}

/// Whether `b` lies on the straight run from `a` to `c` (a rectilinear
/// outline turns only by right angles).
fn aligned(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> bool {
    (a[0] == b[0] && b[0] == c[0]) || (a[1] == b[1] && b[1] == c[1])
}

/// The field of an electron beam, in the isocentre plane (mm, X_b and Y_b).
#[derive(Debug, Clone, PartialEq)]
pub struct ElectronField {
    /// The field as an aperture: its outlines (outer rings counter-clockwise,
    /// holes clockwise, the first vertex not repeated; empty when nothing
    /// passes), their area, `rect` the bounding box of the applicator's
    /// opening; neither jaws nor MLC.
    pub aperture: Aperture,
    /// The applicator's opening (`ApplicatorShape::polygon`, counter-clockwise).
    pub applicator: Vec<[f64; 2]>,
    /// Whether the applicator is circular, drawn and cut as a polygon of
    /// `CIRCLE_SIDES` sides (its area 0.16 % short of the disc's).
    pub circle: bool,
    /// The outlines of its APERTURE blocks (the insert), as written.
    pub inserts: Vec<Vec<[f64; 2]>>,
    /// The outlines of its SHIELDING blocks, as written.
    pub shielding: Vec<Vec<[f64; 2]>>,
}

/// Why a beam has no electron field, in the order the rules apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElectronRefusal {
    /// No Radiation Type: not taken for electrons.
    NoRadiation,
    /// Not an electron beam (photons, ions…).
    NotElectron,
    /// No applicator, or its opening cannot be read (« applicateur absent ou
    /// illisible »): the axis alone, never the jaws.
    NoApplicator,
    /// A block (its Block Number) whose outline cannot be read or whose type
    /// is neither APERTURE nor SHIELDING: what it cuts is unknown.
    Block(Option<i32>),
}

/// Counter-clockwise (positive) area of a ring, shoelace.
fn signed_area(ring: &[[f64; 2]]) -> f64 {
    let n = ring.len();
    (0..n)
        .map(|i| {
            let (a, b) = (ring[i], ring[(i + 1) % n]);
            a[0] * b[1] - b[0] * a[1]
        })
        .sum::<f64>()
        / 2.0
}

/// The region a closed polygon of `[x, y]` vertices encloses (even-odd, so
/// that its orientation and a self-crossing do not matter).
fn region(ring: &[[f64; 2]]) -> MultiPolygon {
    zone::even_odd(&[ring.iter().map(|p| (p[0], p[1])).collect()])
}

/// `ring` as `[x, y]` vertices, counter-clockwise when `outer`, clockwise
/// otherwise.
fn oriented(ring: &zone::Ring, outer: bool) -> Vec<[f64; 2]> {
    let mut out: Vec<[f64; 2]> = ring.iter().map(|&(x, y)| [x, y]).collect();
    if (signed_area(&out) > 0.0) != outer {
        out.reverse();
    }
    out
}

/// The electron field of `beam` (the same at every control point: the
/// applicator and the blocks belong to the beam): its applicator's opening ∩
/// the union of its APERTURE blocks when it has some − the union of its
/// SHIELDING blocks. Its jaws and its MLC never shape it.
pub fn electron_field(beam: &Beam) -> Result<ElectronField, ElectronRefusal> {
    let radiation = beam.radiation.trim();
    if !beam.ion && radiation.is_empty() {
        return Err(ElectronRefusal::NoRadiation);
    }
    if beam.ion || !radiation.eq_ignore_ascii_case("ELECTRON") {
        return Err(ElectronRefusal::NotElectron);
    }
    let shape = beam
        .accessories
        .applicator
        .as_ref()
        .and_then(|a| a.shape)
        .ok_or(ElectronRefusal::NoApplicator)?;
    let (mut inserts, mut shielding) = (Vec::new(), Vec::new());
    for block in &beam.accessories.blocks {
        let list = match block.kind {
            BlockType::Aperture => &mut inserts,
            BlockType::Shielding => &mut shielding,
            BlockType::Other(_) => return Err(ElectronRefusal::Block(block.number)),
        };
        if block.outline.len() < 3 {
            return Err(ElectronRefusal::Block(block.number));
        }
        list.push(block.outline.clone());
    }
    let applicator = shape.polygon();
    let opening = Polygon {
        exterior: applicator.iter().map(|p| (p[0], p[1])).collect(),
        holes: Vec::new(),
    };
    let mut field = if inserts.is_empty() {
        region(&applicator)
    } else {
        let insert = zone::union_all(inserts.iter().flat_map(|r| region(r).0).collect());
        zone::intersection(&insert, &opening)
    };
    for ring in &shielding {
        for part in region(ring).0 {
            field = zone::difference(&field, &part);
        }
    }
    let outlines = field
        .0
        .iter()
        .flat_map(|p| {
            std::iter::once(oriented(&p.exterior, true))
                .chain(p.holes.iter().map(|h| oriented(h, false)))
        })
        .collect();
    let rect = applicator.iter().fold(
        [
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ],
        |[x1, x2, y1, y2], &[x, y]| [x1.min(x), x2.max(x), y1.min(y), y2.max(y)],
    );
    Ok(ElectronField {
        aperture: Aperture {
            rect,
            jaws: false,
            outlines,
            area_mm2: field.area(),
            mlc: Vec::new(),
            layers: Vec::new(),
        },
        applicator,
        circle: shape.is_circle(),
        inserts,
        shielding,
    })
}

/// The field of a photon beam with an applicator (a stereotactic cone, a
/// `PHOTON_*` applicator…), in the isocentre plane (mm, X_b and Y_b).
#[derive(Debug, Clone, PartialEq)]
pub struct ApplicatorField {
    /// The aperture of its jaws and MLC (`aperture`) whose outlines and area
    /// are cut by the applicator's opening (drawn in the isocentre plane, as
    /// for electrons); its jaws (`rect`, `jaws`), MLC and layers as they are
    /// (`rect` the bounding box of the cut outlines without jaws on both
    /// axes).
    pub aperture: Aperture,
    /// The applicator's opening (`ApplicatorShape::polygon`, counter-clockwise).
    pub applicator: Vec<[f64; 2]>,
    /// Whether the applicator is circular (a polygon of `CIRCLE_SIDES` sides).
    pub circle: bool,
}

/// What shapes the field of a beam at a control point (`field`).
#[derive(Debug, Clone, PartialEq)]
pub enum Field {
    /// Jaws and MLC (`aperture`).
    Aperture(Aperture),
    /// Applicator and blocks of an electron beam (`electron_field`).
    Electron(ElectronField),
    /// Jaws and MLC of a photon beam cut by its applicator
    /// (`applicator_field`).
    Applicator(ApplicatorField),
}

impl Field {
    /// The field as an aperture (outlines, area, rectangle).
    pub fn aperture(&self) -> &Aperture {
        match self {
            Field::Aperture(a) => a,
            Field::Electron(e) => &e.aperture,
            Field::Applicator(f) => &f.aperture,
        }
    }

    /// The electron field, for an electron beam.
    pub fn electron(&self) -> Option<&ElectronField> {
        match self {
            Field::Electron(e) => Some(e),
            _ => None,
        }
    }

    /// The applicator's opening that shapes the field (an electron beam's, or
    /// a photon beam's with an applicator).
    pub fn applicator(&self) -> Option<&[[f64; 2]]> {
        match self {
            Field::Aperture(_) => None,
            Field::Electron(e) => Some(&e.applicator),
            Field::Applicator(f) => Some(&f.applicator),
        }
    }

    /// Whether its applicator is circular, drawn as a polygon.
    pub fn circle(&self) -> bool {
        match self {
            Field::Aperture(_) => false,
            Field::Electron(e) => e.circle,
            Field::Applicator(f) => f.circle,
        }
    }
}

/// Why a beam has no field at a control point (`field`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldRefusal {
    Aperture(ApertureRefusal),
    Electron(ElectronRefusal),
    /// A photon beam whose applicator cannot be read (its opening unknown,
    /// or more than one Applicator Sequence item): what it cuts is unknown,
    /// never the jaws for its field.
    Applicator,
}

/// `devices` (the aperture of a photon beam's jaws and MLC) cut by the
/// opening of the beam's applicator, by polygon operations (`crate::zone`,
/// as for electrons).
fn applicator_field(
    devices: Aperture,
    shape: super::accessories::ApplicatorShape,
) -> ApplicatorField {
    let applicator = shape.polygon();
    let opening = Polygon {
        exterior: applicator.iter().map(|p| (p[0], p[1])).collect(),
        holes: Vec::new(),
    };
    let passing = zone::union_all(
        devices
            .outlines
            .iter()
            .flat_map(|ring| region(ring).0)
            .collect(),
    );
    let cut = zone::intersection(&passing, &opening);
    let outlines: Vec<Vec<[f64; 2]>> = cut
        .0
        .iter()
        .flat_map(|p| {
            std::iter::once(oriented(&p.exterior, true))
                .chain(p.holes.iter().map(|h| oriented(h, false)))
        })
        .collect();
    let rect = match devices.jaws {
        true => devices.rect,
        false if outlines.is_empty() => [0.0; 4],
        false => outlines.iter().flatten().fold(
            [
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
            ],
            |[x1, x2, y1, y2], &[x, y]| [x1.min(x), x2.max(x), y1.min(y), y2.max(y)],
        ),
    };
    ApplicatorField {
        aperture: Aperture {
            rect,
            outlines,
            area_mm2: cut.area(),
            ..devices
        },
        applicator,
        circle: shape.is_circle(),
    }
}

/// The field of `beam` at control point `point`: the electron field of an
/// electron beam (`electron_field`), the aperture of any other (`aperture`:
/// a photon beam's, refused for ions and without radiation type), cut by the
/// opening of a photon beam's applicator when it has one (`ApplicatorField`;
/// `FieldRefusal::Applicator` when it cannot be read).
pub fn field(beam: &Beam, point: usize) -> Result<Field, FieldRefusal> {
    if !beam.ion && beam.radiation.trim().eq_ignore_ascii_case("ELECTRON") {
        return electron_field(beam)
            .map(Field::Electron)
            .map_err(FieldRefusal::Electron);
    }
    let devices = aperture(beam, point).map_err(FieldRefusal::Aperture)?;
    let accessories = &beam.accessories;
    if accessories.applicator_items == 0 && accessories.applicator.is_none() {
        return Ok(Field::Aperture(devices));
    }
    let shape = accessories
        .applicator
        .as_ref()
        .and_then(|a| a.shape)
        .ok_or(FieldRefusal::Applicator)?;
    Ok(Field::Applicator(applicator_field(devices, shape)))
}

/// `CIRCLE_SIDES` as the area error bound of a circular applicator:
/// `1 − sin(2π/n) / (2π/n)`.
pub fn circle_area_error() -> f64 {
    let t = std::f64::consts::TAU / CIRCLE_SIDES as f64;
    1.0 - t.sin() / t
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtplan::devices::tests::{
        angle, at, beam_of, boundaries_40, ds, jaw, mlc, positions, seed_ap_beam,
    };
    use crate::rtplan::{DevicePositions, RtPlan, RtPlanContext, decode_rtplan, encode_rtplan};
    use DeviceType::*;
    use dicom_dictionary_std::tags;

    /// A photon beam declaring `devices`, with the `given` positions at its
    /// only control point.
    fn beam(devices: Vec<LimitingDevice>, given: Vec<(DeviceType, Vec<f64>)>) -> Beam {
        Beam {
            radiation: "PHOTON".into(),
            devices,
            points: vec![ControlPoint {
                devices: given
                    .into_iter()
                    .map(|(kind, p)| DevicePositions {
                        kind,
                        positions: Some(p.into()),
                    })
                    .collect(),
                ..ControlPoint::default()
            }],
            ..Beam::default()
        }
    }

    fn jaws(kind: DeviceType) -> LimitingDevice {
        LimitingDevice {
            kind,
            pairs: 1,
            boundaries: Vec::new(),
            source_distance: None,
        }
    }

    fn leaves(kind: DeviceType, boundaries: Vec<f64>) -> LimitingDevice {
        LimitingDevice {
            kind,
            pairs: boundaries.len() - 1,
            boundaries,
            source_distance: None,
        }
    }

    /// Leaf/Jaw Positions of `pairs` (`[bank 1, bank 2]` each): bank 1 then
    /// bank 2.
    fn banks(pairs: &[[f64; 2]]) -> Vec<f64> {
        pairs
            .iter()
            .map(|p| p[0])
            .chain(pairs.iter().map(|p| p[1]))
            .collect()
    }

    /// An MLCX alone, pair `i` on the band from 5i to 5i + 5 mm.
    fn mlcx(pairs: &[[f64; 2]]) -> Beam {
        let boundaries = (0..=pairs.len()).map(|k| 5.0 * k as f64).collect();
        beam(vec![leaves(MlcX, boundaries)], vec![(MlcX, banks(pairs))])
    }

    /// Signed area of a ring (positive counter-clockwise).
    fn shoelace(ring: &[[f64; 2]]) -> f64 {
        let n = ring.len();
        (0..n)
            .map(|i| {
                let (a, b) = (ring[i], ring[(i + 1) % n]);
                a[0] * b[1] - b[0] * a[1]
            })
            .sum::<f64>()
            / 2.0
    }

    /// `[x1, x2, y1, y2]` of the vertices of `outlines`.
    fn bbox(outlines: &[Vec<[f64; 2]>]) -> [f64; 4] {
        outlines.iter().flatten().fold(
            [f64::MAX, f64::MIN, f64::MAX, f64::MIN],
            |[x1, x2, y1, y2], &[x, y]| [x1.min(x), x2.max(x), y1.min(y), y2.max(y)],
        )
    }

    /// Whether two rings are the same up to their first vertex.
    fn same_ring(a: &[[f64; 2]], b: &[[f64; 2]]) -> bool {
        let n = a.len();
        n == b.len() && (0..n).any(|s| (0..n).all(|i| a[(s + i) % n] == b[i]))
    }

    #[track_caller]
    fn assert_rings(outlines: &[Vec<[f64; 2]>], expected: &[&[[f64; 2]]]) {
        assert_eq!(outlines.len(), expected.len(), "{outlines:?}");
        for (ring, e) in outlines.iter().zip(expected) {
            assert!(same_ring(ring, e), "{ring:?} ≠ {e:?}");
        }
    }

    #[test]
    fn jaws_only_is_a_rectangle() {
        // « LAT G » of the seed.
        let b = beam(
            vec![jaws(AsymX), jaws(AsymY)],
            vec![(AsymX, vec![-50.0, 50.0]), (AsymY, vec![-30.0, 70.0])],
        );
        let a = aperture(&b, 0).unwrap();
        assert_eq!(a.rect, [-50.0, 50.0, -30.0, 70.0]);
        assert!(a.jaws);
        assert!(a.mlc.is_empty());
        assert_rings(
            &a.outlines,
            &[&[[-50.0, -30.0], [50.0, -30.0], [50.0, 70.0], [-50.0, 70.0]]],
        );
        assert_eq!(a.area_mm2, 10_000.0);
        assert_eq!(shoelace(&a.outlines[0]), 10_000.0);
        // Symmetric and asymmetric jaws of one axis all block.
        let b = beam(
            vec![jaws(X), jaws(Y), jaws(AsymX)],
            vec![
                (X, vec![-40.0, 40.0]),
                (Y, vec![-40.0, 40.0]),
                (AsymX, vec![-10.0, 60.0]),
            ],
        );
        let a = aperture(&b, 0).unwrap();
        assert_eq!((a.rect, a.area_mm2), ([-10.0, 40.0, -40.0, 40.0], 4000.0));
        // Jaws that meet: a closed field, the rectangle still said.
        let b = beam(
            vec![jaws(AsymX), jaws(AsymY)],
            vec![(AsymX, vec![5.0, 5.0]), (AsymY, vec![-30.0, 70.0])],
        );
        let a = aperture(&b, 0).unwrap();
        assert_eq!((a.rect, a.jaws), ([5.0, 5.0, -30.0, 70.0], true));
        assert!(a.outlines.is_empty());
        assert_eq!(a.area_mm2, 0.0);
    }

    #[test]
    fn seed_mlc_aperture() {
        let ap = seed_ap_beam();
        let a = aperture(&ap, 0).unwrap();
        assert_eq!(a.rect, [-40.0, 40.0, -40.0, 32.5]);
        assert!(a.jaws);
        assert_eq!(
            a.mlc,
            [MlcSummary {
                kind: MlcX,
                layer: None,
                pairs: 40,
                open: 14
            }]
        );
        assert_eq!(a.outlines.len(), 1);
        let ring = &a.outlines[0];
        assert_eq!(ring.len(), 44);
        assert!((a.area_mm2 - 4067.5).abs() < 1e-9, "{}", a.area_mm2);
        assert!(
            (shoelace(ring) - 4067.5).abs() < 1e-9,
            "counter-clockwise, of the area of the rectangles"
        );
        assert_eq!(bbox(&a.outlines), [-35.0, 35.0, -35.0, 32.5]);
        // The bottom pair, the four pairs of 35 mm, the top one cut by Y2.
        for v in [
            [18.5, -35.0],
            [-18.5, -35.0],
            [35.0, -10.0],
            [35.0, 10.0],
            [-35.0, 10.0],
            [18.5, 32.5],
            [-18.5, 32.5],
        ] {
            assert!(ring.contains(&v), "{v:?}");
        }
        // Read back from its file: the same aperture at both control points
        // (the second inherits the first's), and beyond the last one.
        let plan = RtPlan {
            sop_uid: "1.2.9.4".into(),
            beams: vec![ap],
            ..RtPlan::default()
        };
        let back =
            decode_rtplan(&encode_rtplan(&plan, &RtPlanContext::default()).unwrap()).unwrap();
        let b = &back.beams[0];
        assert_eq!(b.points.len(), 2);
        for k in [0, 1, 7] {
            assert_eq!(aperture(b, k), Ok(a.clone()), "point {k}");
        }
    }

    #[test]
    fn mlcy_is_the_transpose() {
        let ap = seed_ap_beam();
        let x = aperture(&ap, 0).unwrap();
        // The same leaves moving along Y, the jaws exchanged.
        let mut b = ap.clone();
        b.devices = vec![
            jaws(AsymY),
            jaws(AsymX),
            LimitingDevice {
                kind: MlcY,
                ..ap.devices[2].clone()
            },
        ];
        let leaves = ap.points[0].device(MlcX).unwrap().positions.clone();
        b.points[0].devices = vec![
            DevicePositions {
                kind: AsymY,
                positions: Some(vec![-40.0, 40.0].into()),
            },
            DevicePositions {
                kind: AsymX,
                positions: Some(vec![-40.0, 32.5].into()),
            },
            DevicePositions {
                kind: MlcY,
                positions: leaves,
            },
        ];
        let y = aperture(&b, 0).unwrap();
        assert_eq!(y.rect, [-40.0, 32.5, -40.0, 40.0]);
        assert_eq!(
            y.mlc,
            [MlcSummary {
                kind: MlcY,
                layer: None,
                pairs: 40,
                open: 14
            }]
        );
        assert_eq!(y.area_mm2, x.area_mm2);
        let transposed: Vec<[f64; 2]> = x.outlines[0].iter().rev().map(|&[u, v]| [v, u]).collect();
        assert_rings(&y.outlines, &[&transposed]);
        assert!(shoelace(&y.outlines[0]) > 0.0, "still counter-clockwise");
        assert_eq!(bbox(&y.outlines), [-35.0, 32.5, -35.0, 35.0]);
    }

    #[test]
    fn closed_pairs() {
        // Gaps of 0, 0.5 and 0.6 mm, then leaves that cross.
        let a = aperture(
            &mlcx(&[[1.0, 1.0], [-0.25, 0.25], [0.0, 0.6], [3.0, -3.0]]),
            0,
        )
        .unwrap();
        assert_eq!(a.mlc.first().map(|m| (m.pairs, m.open)), Some((4, 1)));
        assert_rings(
            &a.outlines,
            &[&[[0.0, 10.0], [0.6, 10.0], [0.6, 15.0], [0.0, 15.0]]],
        );
        assert!((a.area_mm2 - 3.0).abs() < 1e-12);
        let a = aperture(&mlcx(&[[2.0, 2.0 + CLOSED_GAP_MM]]), 0).unwrap();
        assert!(a.outlines.is_empty() && a.mlc[0].open == 0);
    }

    #[test]
    fn jaws_clip_the_leaves() {
        // Bands 0–5 … 15–20 mm; X jaws [−5, 8], Y jaws [2.5, 12]: the first
        // band cut to 2.5–5, the third cut to 10–12 but its leaves hidden
        // by X1, the fourth beyond Y2.
        let pairs = [[-20.0, 20.0], [0.0, 30.0], [-30.0, -6.0], [-20.0, 20.0]];
        let mut b = mlcx(&pairs);
        b.devices.insert(0, jaws(AsymY));
        b.devices.insert(0, jaws(AsymX));
        b.points[0].devices.extend([
            DevicePositions {
                kind: AsymX,
                positions: Some(vec![-5.0, 8.0].into()),
            },
            DevicePositions {
                kind: AsymY,
                positions: Some(vec![2.5, 12.0].into()),
            },
        ]);
        let a = aperture(&b, 0).unwrap();
        assert_eq!((a.rect, a.jaws), ([-5.0, 8.0, 2.5, 12.0], true));
        assert_eq!(a.mlc.first().map(|m| m.open), Some(2));
        assert_rings(
            &a.outlines,
            &[&[
                [8.0, 2.5],
                [8.0, 10.0],
                [0.0, 10.0],
                [0.0, 5.0],
                [-5.0, 5.0],
                [-5.0, 2.5],
            ]],
        );
        assert!((a.area_mm2 - 72.5).abs() < 1e-12);
    }

    #[test]
    fn two_components_and_a_corner_contact() {
        // Pairs closed in the middle: two outlines, bottom first.
        let a = aperture(
            &mlcx(&[
                [-10.0, 10.0],
                [-10.0, 10.0],
                [0.0, 0.0],
                [-5.0, 5.0],
                [-5.0, 5.0],
            ]),
            0,
        )
        .unwrap();
        assert_rings(
            &a.outlines,
            &[
                &[[-10.0, 0.0], [10.0, 0.0], [10.0, 10.0], [-10.0, 10.0]],
                &[[-5.0, 15.0], [5.0, 15.0], [5.0, 25.0], [-5.0, 25.0]],
            ],
        );
        assert_eq!(a.area_mm2, 300.0);
        // Two bands touching at a corner, on either side: two outlines that
        // share a vertex.
        let a = aperture(&mlcx(&[[0.0, 10.0], [10.0, 20.0]]), 0).unwrap();
        assert_rings(
            &a.outlines,
            &[
                &[[0.0, 0.0], [10.0, 0.0], [10.0, 5.0], [0.0, 5.0]],
                &[[10.0, 5.0], [20.0, 5.0], [20.0, 10.0], [10.0, 10.0]],
            ],
        );
        let a = aperture(&mlcx(&[[10.0, 20.0], [0.0, 10.0]]), 0).unwrap();
        assert_rings(
            &a.outlines,
            &[
                &[[10.0, 0.0], [20.0, 0.0], [20.0, 5.0], [10.0, 5.0]],
                &[[0.0, 5.0], [10.0, 5.0], [10.0, 10.0], [0.0, 10.0]],
            ],
        );
        // Overlapping by 1 mm: one outline.
        let a = aperture(&mlcx(&[[0.0, 10.0], [9.0, 20.0]]), 0).unwrap();
        assert_rings(
            &a.outlines,
            &[&[
                [0.0, 0.0],
                [10.0, 0.0],
                [10.0, 5.0],
                [20.0, 5.0],
                [20.0, 10.0],
                [9.0, 10.0],
                [9.0, 5.0],
                [0.0, 5.0],
            ]],
        );
        assert_eq!(a.area_mm2, 105.0);
    }

    #[test]
    fn all_closed_has_no_outline() {
        let mut b = seed_ap_beam();
        b.points[0].devices[2].positions = Some(vec![0.0; 80].into());
        let a = aperture(&b, 0).unwrap();
        assert!(a.outlines.is_empty());
        assert_eq!(a.area_mm2, 0.0);
        assert_eq!(a.mlc.first().map(|m| m.open), Some(0));
        assert_eq!((a.rect, a.jaws), ([-40.0, 40.0, -40.0, 32.5], true));
        // Without jaws, no rectangle either.
        let a = aperture(&mlcx(&[[0.0, 0.0]; 3]), 0).unwrap();
        assert!(a.outlines.is_empty());
        assert_eq!((a.rect, a.jaws), ([0.0; 4], false));
    }

    #[test]
    fn mlc_without_y_jaws_is_bounded_by_its_boundaries() {
        // No jaw: across the leaves from 0 to 20 mm, the boundaries.
        let a = aperture(&mlcx(&[[-3.0, 3.0]; 4]), 0).unwrap();
        assert_rings(
            &a.outlines,
            &[&[[-3.0, 0.0], [3.0, 0.0], [3.0, 20.0], [-3.0, 20.0]]],
        );
        assert_eq!(
            (a.rect, a.jaws, a.area_mm2),
            ([-3.0, 3.0, 0.0, 20.0], false, 120.0)
        );
        // X jaws only: X cut by them, Y by the boundaries.
        let mut b = mlcx(&[[-3.0, 3.0]; 4]);
        b.devices.insert(0, jaws(AsymX));
        b.points[0].devices.push(DevicePositions {
            kind: AsymX,
            positions: Some(vec![-2.0, 40.0].into()),
        });
        let a = aperture(&b, 0).unwrap();
        assert_eq!(
            (a.rect, a.jaws, a.area_mm2),
            ([-2.0, 3.0, 0.0, 20.0], false, 100.0)
        );
        // An MLCY without X jaws: X by its boundaries.
        let b = beam(
            vec![jaws(AsymY), leaves(MlcY, vec![-5.0, 0.0, 5.0])],
            vec![
                (AsymY, vec![-10.0, 10.0]),
                (MlcY, banks(&[[-20.0, 4.0], [-20.0, 4.0]])),
            ],
        );
        let a = aperture(&b, 0).unwrap();
        assert_rings(
            &a.outlines,
            &[&[[-5.0, -10.0], [5.0, -10.0], [5.0, 4.0], [-5.0, 4.0]]],
        );
        assert_eq!((a.rect, a.jaws), ([-5.0, 5.0, -10.0, 4.0], false));
    }

    #[test]
    fn decreasing_boundaries() {
        // Boundaries from 20 down to 0: pair 1 is the top band.
        let pairs = [[-1.0, 1.0], [-2.0, 2.0], [0.0, 0.0], [-4.0, 4.0]];
        let b = beam(
            vec![leaves(MlcX, vec![20.0, 15.0, 10.0, 5.0, 0.0])],
            vec![(MlcX, banks(&pairs))],
        );
        let a = aperture(&b, 0).unwrap();
        assert_rings(
            &a.outlines,
            &[
                &[[-4.0, 0.0], [4.0, 0.0], [4.0, 5.0], [-4.0, 5.0]],
                &[
                    [-2.0, 10.0],
                    [2.0, 10.0],
                    [2.0, 15.0],
                    [1.0, 15.0],
                    [1.0, 20.0],
                    [-1.0, 20.0],
                    [-1.0, 15.0],
                    [-2.0, 15.0],
                ],
            ],
        );
        assert_eq!(a.area_mm2, 70.0);
        // The same as increasing boundaries with the pairs reversed.
        let mut reversed = pairs;
        reversed.reverse();
        assert_eq!(aperture(&mlcx(&reversed), 0), Ok(a));
    }

    #[test]
    fn x_jaws_only_is_open_in_y() {
        let b = beam(vec![jaws(AsymX)], vec![(AsymX, vec![-40.0, 40.0])]);
        assert_eq!(aperture(&b, 0), Err(ApertureRefusal::Open('Y')));
        let b = beam(
            vec![jaws(X), jaws(AsymX)],
            vec![(X, vec![-40.0, 40.0]), (AsymX, vec![-40.0, 40.0])],
        );
        assert_eq!(aperture(&b, 0), Err(ApertureRefusal::Open('Y')));
        let b = beam(vec![jaws(Y)], vec![(Y, vec![-40.0, 40.0])]);
        assert_eq!(aperture(&b, 0), Err(ApertureRefusal::Open('X')));
    }

    #[test]
    fn two_mlcs_are_refused() {
        let mut b = seed_ap_beam();
        b.devices.push(leaves(MlcY, vec![-5.0, 0.0, 5.0]));
        b.points[0].devices.push(DevicePositions {
            kind: MlcY,
            positions: Some(vec![-5.0, -5.0, 5.0, 5.0].into()),
        });
        assert_eq!(aperture(&b, 0), Err(ApertureRefusal::TwoMlcs));
        // Twice an MLCX too.
        let mut b = seed_ap_beam();
        b.devices.push(b.devices[2].clone());
        assert_eq!(aperture(&b, 0), Err(ApertureRefusal::TwoMlcs));
    }

    #[test]
    fn unreadable_positions() {
        let open = ds(&[[-10.0; 40], [10.0; 40]].concat());
        let short = ds(&[&[-10.0; 40][..], &[10.0; 39]].concat());
        let declared = || {
            vec![
                jaw("ASYMX"),
                jaw("ASYMY"),
                mlc("MLCX", "40", &boundaries_40()),
            ]
        };
        let b = beam_of(
            declared(),
            vec![
                vec![
                    angle(tags::GANTRY_ANGLE, "0"),
                    positions(vec![
                        at("ASYMX", "-40\\40"),
                        at("ASYMY", "-40\\40"),
                        at("MLCX", &open),
                    ]),
                ],
                // 79 values for 40 pairs.
                vec![positions(vec![at("MLCX", &short)])],
                // Nothing given: still unreadable, never point 0's leaves.
                vec![angle(tags::CUMULATIVE_METERSET_WEIGHT, "0.5")],
                // Given again.
                vec![positions(vec![at("MLCX", &open)])],
                // A jaw value that is not finite.
                vec![positions(vec![at("ASYMY", "-40\\NaN")])],
                // Positions of an MLCY that is not declared.
                vec![positions(vec![at("ASYMY", "-40\\40"), at("MLCY", &open)])],
            ],
        );
        let area = |k| aperture(&b, k).map(|a| a.area_mm2);
        assert_eq!(area(0), Ok(1600.0));
        assert_eq!(area(1), Err(ApertureRefusal::Unreadable(MlcX)));
        assert_eq!(area(2), Err(ApertureRefusal::Unreadable(MlcX)));
        assert_eq!(area(3), Ok(1600.0));
        assert_eq!(area(4), Err(ApertureRefusal::Unreadable(AsymY)));
        assert_eq!(area(5), Err(ApertureRefusal::Unreadable(MlcY)));
        // A declared device the first point does not give.
        let b = beam_of(
            declared(),
            vec![vec![positions(vec![
                at("ASYMX", "-40\\40"),
                at("MLCX", &open),
            ])]],
        );
        assert_eq!(aperture(&b, 0), Err(ApertureRefusal::Unreadable(AsymY)));
        // MLC boundaries that cannot be used.
        let b = beam_of(
            vec![jaw("ASYMX"), jaw("ASYMY"), mlc("MLCX", "40", "-100\\100")],
            vec![vec![positions(vec![
                at("ASYMX", "-40\\40"),
                at("ASYMY", "-40\\40"),
                at("MLCX", &open),
            ])]],
        );
        assert!(b.issues.contains(&BeamIssue::Boundaries(MlcX)));
        assert_eq!(aperture(&b, 0), Err(ApertureRefusal::Unreadable(MlcX)));
        // A beam built without control points: nothing to read.
        let mut b = seed_ap_beam();
        b.points.clear();
        assert_eq!(aperture(&b, 0), Err(ApertureRefusal::Unreadable(AsymX)));
        // Jaws of two pairs, or a value that is not finite in a hand-made
        // beam.
        let mut b = seed_ap_beam();
        b.devices[0].pairs = 2;
        b.points[0].devices[0].positions = Some(vec![-40.0, -40.0, 40.0, 40.0].into());
        assert_eq!(aperture(&b, 0), Err(ApertureRefusal::Unreadable(AsymX)));
        let mut b = seed_ap_beam();
        let mut leaves = b.points[0].devices[2]
            .positions
            .as_deref()
            .unwrap()
            .to_vec();
        leaves[20] = f64::NAN;
        b.points[0].devices[2].positions = Some(leaves.into());
        assert_eq!(aperture(&b, 0), Err(ApertureRefusal::Unreadable(MlcX)));
    }

    #[test]
    fn electrons_have_no_field() {
        let mut b = seed_ap_beam();
        b.radiation = "ELECTRON".into();
        assert_eq!(aperture(&b, 0), Err(ApertureRefusal::NotPhoton));
        b.radiation = "PROTON".into();
        b.ion = true;
        assert_eq!(aperture(&b, 0), Err(ApertureRefusal::NotPhoton));
        // No radiation type: not taken for photons, nor refused as another radiation.
        let mut b = seed_ap_beam();
        b.radiation.clear();
        assert_eq!(aperture(&b, 0), Err(ApertureRefusal::NoRadiation));
        b.radiation = " photon ".into();
        assert!(aperture(&b, 0).is_ok());
    }

    #[test]
    fn unhandled_types_have_no_field() {
        // A type given at a control point only, whatever the other devices.
        let b = beam_of(
            vec![jaw("ASYMX"), jaw("ASYMY")],
            vec![vec![positions(vec![
                at("ASYMX", "-40\\40"),
                at("ASYMY", "-40\\40"),
                at("MLCZ", "0\\0"),
            ])]],
        );
        assert_eq!(
            aperture(&b, 0),
            Err(ApertureRefusal::UnknownDevice("MLCZ".into()))
        );
        // MLCY1 / MLCY2 exist nowhere: never the jaws' rectangle in their stead.
        let b = beam_of(
            vec![jaw("ASYMX"), jaw("ASYMY"), mlc("MLCY1", "2", "-5\\0\\5")],
            vec![vec![positions(vec![
                at("ASYMX", "-40\\40"),
                at("ASYMY", "-40\\40"),
                at("MLCY1", "0\\0\\0\\0"),
            ])]],
        );
        assert_eq!(
            aperture(&b, 0),
            Err(ApertureRefusal::UnknownDevice("MLCY1".into()))
        );
    }

    /// A photon beam of the two layers `(kind, boundaries, pairs)` and the
    /// `jaws` (`[x1, x2, y1, y2]`, ASYMX and ASYMY) when given.
    /// A layer of `layered`: its type, boundaries and pairs.
    type Layer<'a> = (DeviceType, Vec<f64>, &'a [[f64; 2]]);

    fn layered(layers: &[Layer], jaws_at: Option<[f64; 4]>) -> Beam {
        let mut devices = Vec::new();
        let mut given = Vec::new();
        if let Some([x1, x2, y1, y2]) = jaws_at {
            devices.extend([jaws(AsymX), jaws(AsymY)]);
            given.extend([(AsymX, vec![x1, x2]), (AsymY, vec![y1, y2])]);
        }
        for (kind, boundaries, pairs) in layers {
            devices.push(leaves(*kind, boundaries.clone()));
            given.push((*kind, banks(pairs)));
        }
        beam(devices, given)
    }

    /// Boundaries `start + 5k`, `pairs + 1` of them.
    fn fives(start: f64, pairs: usize) -> Vec<f64> {
        (0..=pairs).map(|k| start + 5.0 * k as f64).collect()
    }

    /// Layer 1: three pairs of 10 mm from 0 to 30 mm; layer 2: four pairs of
    /// 10 mm from −5 to 35 mm, offset by half a leaf.
    const LAYER_1: [[f64; 2]; 3] = [[-10.0, 10.0], [-20.0, 5.0], [-5.0, 20.0]];
    const LAYER_2: [[f64; 2]; 4] = [[-15.0, 15.0], [-8.0, 8.0], [-30.0, 30.0], [0.0, 25.0]];

    fn tens(start: f64, pairs: usize) -> Vec<f64> {
        (0..=pairs).map(|k| start + 10.0 * k as f64).collect()
    }

    #[test]
    fn aperture_is_the_intersection_of_both_layers() {
        let b = layered(
            &[
                (MlcX1, tens(0.0, 3), &LAYER_1),
                (MlcX2, tens(-5.0, 4), &LAYER_2),
            ],
            Some([-50.0, 50.0, -50.0, 50.0]),
        );
        let a = aperture(&b, 0).unwrap();
        // Sub-bands of 5 mm from −5 to 35 mm: [−15, 15] (layer 2 alone),
        // [−10, 10], [−8, 8], [−8, 5], [−20, 5], [−5, 20], [0, 20], [0, 25]
        // (layer 2 alone): 870 mm².
        assert_eq!(a.area_mm2, 870.0);
        assert_rings(
            &a.outlines,
            &[&[
                [15.0, -5.0],
                [15.0, 0.0],
                [10.0, 0.0],
                [10.0, 5.0],
                [8.0, 5.0],
                [8.0, 10.0],
                [5.0, 10.0],
                [5.0, 20.0],
                [20.0, 20.0],
                [20.0, 30.0],
                [25.0, 30.0],
                [25.0, 35.0],
                [0.0, 35.0],
                [0.0, 25.0],
                [-5.0, 25.0],
                [-5.0, 20.0],
                [-20.0, 20.0],
                [-20.0, 15.0],
                [-8.0, 15.0],
                [-8.0, 5.0],
                [-10.0, 5.0],
                [-10.0, 0.0],
                [-15.0, 0.0],
                [-15.0, -5.0],
            ]],
        );
        assert_eq!(shoelace(&a.outlines[0]), 870.0);
        assert_eq!((a.rect, a.jaws), ([-50.0, 50.0, -50.0, 50.0], true));
        assert_eq!(
            a.mlc,
            [
                MlcSummary {
                    kind: MlcX1,
                    layer: Some(1),
                    pairs: 3,
                    open: 3
                },
                MlcSummary {
                    kind: MlcX2,
                    layer: Some(2),
                    pairs: 4,
                    open: 4
                },
            ]
        );
        // Each layer's own opening, for its thin outline.
        let layers: Vec<(u8, f64)> = a
            .layers
            .iter()
            .map(|l| (l.layer, l.outlines.iter().map(|o| shoelace(o)).sum()))
            .collect();
        assert_eq!(layers, [(1, 700.0), (2, 1310.0)]);
        // The jaws cut the intersection: X [−6, 50], Y [2, 50].
        let cut = layered(
            &[
                (MlcX1, tens(0.0, 3), &LAYER_1),
                (MlcX2, tens(-5.0, 4), &LAYER_2),
            ],
            Some([-6.0, 50.0, 2.0, 50.0]),
        );
        let c = aperture(&cut, 0).unwrap();
        // [2, 5]: [−6, 10]; [5, 10]: [−6, 8]; [10, 15]: [−6, 5];
        // [15, 20]: [−6, 5]; [20, 25]: [−5, 20]; [25, 30]: [0, 20];
        // [30, 35]: [0, 25].
        let expected = 3.0 * 16.0 + 5.0 * (14.0 + 11.0 + 11.0 + 25.0 + 20.0 + 25.0);
        assert_eq!(c.area_mm2, expected);
        assert_eq!(c.outlines.len(), 1);
        assert_eq!(shoelace(&c.outlines[0]), expected);
        // The layers in either order of declaration: the same aperture.
        let swapped = layered(
            &[
                (MlcX2, tens(-5.0, 4), &LAYER_2),
                (MlcX1, tens(0.0, 3), &LAYER_1),
            ],
            Some([-50.0, 50.0, -50.0, 50.0]),
        );
        assert_eq!(aperture(&swapped, 0), Ok(a.clone()));
        // Decreasing boundaries in one layer: the same bands.
        let mut reversed = LAYER_2;
        reversed.reverse();
        let down = layered(
            &[
                (MlcX1, tens(0.0, 3), &LAYER_1),
                (MlcX2, tens(-5.0, 4).into_iter().rev().collect(), &reversed),
            ],
            Some([-50.0, 50.0, -50.0, 50.0]),
        );
        assert_eq!(aperture(&down, 0).map(|d| d.outlines), Ok(a.outlines));
    }

    #[test]
    fn one_open_layer_does_not_open_the_field() {
        let closed: [[f64; 2]; 4] = [[0.0, 0.0]; 4];
        let b = layered(
            &[
                (MlcX1, tens(0.0, 3), &LAYER_1),
                (MlcX2, tens(-5.0, 4), &closed),
            ],
            Some([-50.0, 50.0, -50.0, 50.0]),
        );
        let a = aperture(&b, 0).unwrap();
        assert!(a.outlines.is_empty());
        assert_eq!(a.area_mm2, 0.0);
        assert_eq!((a.rect, a.jaws), ([-50.0, 50.0, -50.0, 50.0], true));
        let open: Vec<usize> = a.mlc.iter().map(|m| m.open).collect();
        assert_eq!(open, [0, 0]);
        // Layer 1 open alone: its outline is still drawn, layer 2 has none.
        let outlines: Vec<usize> = a.layers.iter().map(|l| l.outlines.len()).collect();
        assert_eq!(outlines, [1, 0]);
        // Layer 2 parked at the closed gap: closed too.
        let parked: [[f64; 2]; 4] = [[-0.25, 0.25]; 4];
        let b = layered(
            &[
                (MlcX1, tens(0.0, 3), &LAYER_1),
                (MlcX2, tens(-5.0, 4), &parked),
            ],
            None,
        );
        let a = aperture(&b, 0).unwrap();
        assert!(a.outlines.is_empty());
        assert_eq!((a.rect, a.jaws), ([0.0; 4], false));
        // Both open, but overlapping by no more than the closed gap: closed.
        let b = layered(
            &[
                (MlcX1, fives(0.0, 1), &[[-10.0, 0.5]]),
                (MlcX2, fives(0.0, 1), &[[0.0, 10.0]]),
            ],
            None,
        );
        assert!(aperture(&b, 0).unwrap().outlines.is_empty());
        let b = layered(
            &[
                (MlcX1, fives(0.0, 1), &[[-10.0, 0.6]]),
                (MlcX2, fives(0.0, 1), &[[0.0, 10.0]]),
            ],
            None,
        );
        let a = aperture(&b, 0).unwrap();
        assert!((a.area_mm2 - 3.0).abs() < 1e-12, "{}", a.area_mm2);
    }

    #[test]
    fn a_single_layer_is_its_own_aperture() {
        let seed = seed_ap_beam();
        let reference = aperture(&seed, 0).unwrap();
        for (kind, layer) in [(MlcX1, 1), (MlcX2, 2)] {
            let mut b = seed.clone();
            b.devices[2].kind = kind;
            b.points[0].devices[2].kind = kind;
            let a = aperture(&b, 0).unwrap();
            assert_eq!(a.outlines, reference.outlines);
            assert_eq!(
                (a.rect, a.jaws, a.area_mm2),
                (reference.rect, reference.jaws, reference.area_mm2)
            );
            assert_eq!(
                a.mlc,
                [MlcSummary {
                    kind,
                    layer: Some(layer),
                    pairs: 40,
                    open: 14
                }]
            );
            // Its outline is the aperture's: no thin outline of its own.
            assert!(a.layers.is_empty());
        }
    }

    #[test]
    fn mlcx_with_a_layer_is_two_mlcs() {
        let one = tens(0.0, 3);
        let mut b = layered(
            &[
                (MlcX, one.clone(), &LAYER_1),
                (MlcX1, one.clone(), &LAYER_1),
            ],
            Some([-50.0, 50.0, -50.0, 50.0]),
        );
        assert_eq!(aperture(&b, 0), Err(ApertureRefusal::TwoMlcs));
        b.devices[2].kind = MlcY;
        b.points[0].devices[2].kind = MlcY;
        b.devices[3].kind = MlcX2;
        b.points[0].devices[3].kind = MlcX2;
        assert_eq!(aperture(&b, 0), Err(ApertureRefusal::TwoMlcs));
        // A layer declared twice, or three MLCs.
        let twice = layered(
            &[
                (MlcX1, one.clone(), &LAYER_1),
                (MlcX1, one.clone(), &LAYER_1),
            ],
            None,
        );
        assert_eq!(aperture(&twice, 0), Err(ApertureRefusal::TwoMlcs));
        let three = layered(
            &[
                (MlcX1, one.clone(), &LAYER_1),
                (MlcX2, one.clone(), &LAYER_1),
                (MlcX, one, &LAYER_1),
            ],
            None,
        );
        assert_eq!(aperture(&three, 0), Err(ApertureRefusal::TwoMlcs));
    }

    #[test]
    fn single_layer_plans_keep_their_aperture() {
        // The seed's « AP »: one summary without layer, no thin outline.
        let a = aperture(&seed_ap_beam(), 0).unwrap();
        assert_eq!(a.mlc.len(), 1);
        assert_eq!(a.mlc[0].layer, None);
        assert!(a.layers.is_empty());
        // Jaws only: no summary.
        let b = beam(
            vec![jaws(AsymX), jaws(AsymY)],
            vec![(AsymX, vec![-50.0, 50.0]), (AsymY, vec![-30.0, 70.0])],
        );
        let a = aperture(&b, 0).unwrap();
        assert!(a.mlc.is_empty() && a.layers.is_empty());
    }

    #[test]
    fn halcyon_is_read_from_its_file() {
        // Fixed jaws at ±140 mm, 28 pairs of 10 mm in layer 1, 29 pairs
        // offset by half a leaf in layer 2; a 40 × 20 mm opening of layer 1
        // on pairs 13 and 14 (−10 … 10 mm), layer 2 open wider on pairs 13
        // to 15 (−15 … 15 mm): the field is layer 1's.
        let mut layer1 = [[0.0, 0.0]; 28];
        layer1[13] = [-20.0, 20.0];
        layer1[14] = [-20.0, 20.0];
        let mut layer2 = [[0.0, 0.0]; 29];
        for pair in &mut layer2[13..16] {
            *pair = [-30.0, 30.0];
        }
        let b = beam_of(
            vec![
                jaw("X"),
                jaw("Y"),
                mlc("MLCX1", "28", &ds(&tens(-140.0, 28))),
                mlc("MLCX2", "29", &ds(&tens(-145.0, 29))),
            ],
            vec![vec![positions(vec![
                at("X", "-140\\140"),
                at("Y", "-140\\140"),
                at("MLCX1", &ds(&banks(&layer1))),
                at("MLCX2", &ds(&banks(&layer2))),
            ])]],
        );
        assert_eq!(b.issues, []);
        let a = aperture(&b, 0).unwrap();
        assert_eq!(a.area_mm2, 800.0);
        assert_rings(
            &a.outlines,
            &[&[[-20.0, -10.0], [20.0, -10.0], [20.0, 10.0], [-20.0, 10.0]]],
        );
        let summaries: Vec<(DeviceType, Option<u8>, usize, usize)> = a
            .mlc
            .iter()
            .map(|m| (m.kind, m.layer, m.pairs, m.open))
            .collect();
        // Layer 2's pairs 13 and 15 each cover one half of the opening.
        assert_eq!(
            summaries,
            [(MlcX1, Some(1), 28, 2), (MlcX2, Some(2), 29, 3)]
        );
    }

    #[test]
    fn refusals_come_in_order() {
        let base = seed_ap_beam();
        // An unhandled type before the radiation.
        let mut b = base.clone();
        b.radiation = "ELECTRON".into();
        b.issues = vec![
            BeamIssue::Positions {
                kind: MlcX,
                point: 0,
            },
            BeamIssue::UnknownDevice("MLCY1".into()),
            BeamIssue::UnknownDevice("MLCY2".into()),
        ];
        assert_eq!(
            aperture(&b, 0),
            Err(ApertureRefusal::UnknownDevice("MLCY1".into()))
        );
        // The radiation before the devices.
        let mut b = base.clone();
        b.radiation = "ELECTRON".into();
        b.devices.clear();
        assert_eq!(aperture(&b, 0), Err(ApertureRefusal::NotPhoton));
        // No device.
        let b = beam_of(Vec::new(), vec![vec![angle(tags::GANTRY_ANGLE, "0")]]);
        assert_eq!(aperture(&b, 0), Err(ApertureRefusal::NoDevice));
        // Two MLCs before unreadable positions.
        let mut b = base.clone();
        b.devices.push(leaves(MlcY, vec![-5.0, 0.0, 5.0]));
        b.points[0].devices[0].positions = None;
        assert_eq!(aperture(&b, 0), Err(ApertureRefusal::TwoMlcs));
        // Unreadable positions before an open axis.
        let b = beam(vec![jaws(AsymX)], Vec::new());
        assert_eq!(aperture(&b, 0), Err(ApertureRefusal::Unreadable(AsymX)));
    }

    /// Uniform draws in [0, 1) (the generator of the frame tests).
    fn draws(seed: u64) -> impl FnMut() -> f64 {
        let mut s = seed;
        move || {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (s >> 33) as f64 / (1u64 << 31) as f64
        }
    }

    /// A value of the 0.5 mm grid from `lo` to `hi` for a draw `r`: the
    /// edges of the random apertures lie on it (or on the 0.25 mm grid after
    /// a closed pair), so that edges meet exactly.
    fn grid(r: f64, lo: f64, hi: f64) -> f64 {
        lo + (r * ((hi - lo) * 2.0 + 1.0)).floor() * 0.5
    }

    /// Jaws of one axis (lower, upper), or none.
    fn draw_jaws(rnd: &mut impl FnMut() -> f64) -> Option<[f64; 2]> {
        (rnd() < 0.6).then(|| {
            let lo = grid(rnd(), -12.0, 2.0);
            [lo, lo + grid(rnd(), 0.0, 16.0)]
        })
    }

    fn overlap(a0: f64, a1: f64, b0: f64, b1: f64) -> f64 {
        a1.min(b1) - a0.max(b0)
    }

    /// Whether two rectangles `[x1, x2, y1, y2]` share an edge of positive
    /// length.
    fn share_edge(r: &[f64; 4], s: &[f64; 4]) -> bool {
        ((r[1] == s[0] || s[1] == r[0]) && overlap(r[2], r[3], s[2], s[3]) > 0.0)
            || ((r[3] == s[2] || s[3] == r[2]) && overlap(r[0], r[1], s[0], s[1]) > 0.0)
    }

    /// Whether two rectangles touch at a corner only.
    fn touch_at_a_corner(r: &[f64; 4], s: &[f64; 4]) -> bool {
        (r[1] == s[0] || s[1] == r[0]) && (r[3] == s[2] || s[3] == r[2])
    }

    /// Number of groups of rectangles joined by shared edges.
    fn components(rects: &[[f64; 4]]) -> usize {
        fn root(parent: &[usize], mut i: usize) -> usize {
            while parent[i] != i {
                i = parent[i];
            }
            i
        }
        let mut parent: Vec<usize> = (0..rects.len()).collect();
        for i in 0..rects.len() {
            for j in i + 1..rects.len() {
                if share_edge(&rects[i], &rects[j]) {
                    let (a, b) = (root(&parent, i), root(&parent, j));
                    parent[a] = b;
                }
            }
        }
        (0..rects.len()).filter(|&i| root(&parent, i) == i).count()
    }

    /// Even-odd test of a point (never on an edge) against a ring.
    fn inside(ring: &[[f64; 2]], p: [f64; 2]) -> bool {
        let mut crossings = false;
        for i in 0..ring.len() {
            let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
            if (a[1] > p[1]) != (b[1] > p[1])
                && p[0] < a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0])
            {
                crossings = !crossings;
            }
        }
        crossings
    }

    #[test]
    fn outline_is_the_union() {
        let mut rnd = draws(0x0A9E_47E5);
        // How often each configuration came up: it must be met.
        let (mut corners, mut split, mut joined, mut merged) = (0, 0, 0, 0);
        let (mut transposed, mut decreasing, mut closed) = (0, 0, 0);
        for case in 0..200 {
            let kind = if rnd() < 0.5 { MlcX } else { MlcY };
            let n = 1 + (rnd() * 12.0) as usize;
            let mut boundaries = vec![grid(rnd(), -15.0, -5.0)];
            for _ in 0..n {
                let last = boundaries[boundaries.len() - 1];
                boundaries.push(last + 1.0 + (rnd() * 3.0).floor());
            }
            if rnd() < 0.3 {
                boundaries.reverse();
                decreasing += 1;
            }
            // Leaf pairs, often set against the previous one.
            let mut pairs: Vec<[f64; 2]> = Vec::with_capacity(n);
            for i in 0..n {
                let previous = match i {
                    0 => [grid(rnd(), -8.0, 0.0), grid(rnd(), 0.0, 8.0)],
                    _ => pairs[i - 1],
                };
                let width = 0.5 + grid(rnd(), 0.0, 6.0);
                pairs.push(match (rnd() * 8.0) as usize {
                    // The same leaves: straight edges across the bands.
                    0 => previous,
                    // At a corner of the previous pair, on its right, its left.
                    1 => [previous[1], previous[1] + width],
                    2 => [previous[0] - width, previous[0]],
                    // The same left edge, the same right edge.
                    3 => [previous[0], previous[0] + width],
                    4 => [previous[1] - width, previous[1]],
                    // Closed.
                    5 => {
                        let at = grid(rnd(), -8.0, 8.0);
                        [at, at + [0.0, 0.25, CLOSED_GAP_MM][(rnd() * 3.0) as usize]]
                    }
                    // Anything, crossed leaves included.
                    6 => [grid(rnd(), -10.0, 10.0), grid(rnd(), -10.0, 10.0)],
                    _ => [grid(rnd(), -10.0, 0.0), grid(rnd(), 0.0, 10.0)],
                });
            }
            let (x_jaws, y_jaws) = (draw_jaws(&mut rnd), draw_jaws(&mut rnd));
            // The rectangles of the open pairs cut by the jaws, in (X, Y).
            let (along_jaws, across_jaws) = match kind {
                MlcX => (x_jaws, y_jaws),
                _ => (y_jaws, x_jaws),
            };
            let cut = |lo: f64, hi: f64, jaws: Option<[f64; 2]>| match jaws {
                Some([j1, j2]) => (lo.max(j1), hi.min(j2)),
                None => (lo, hi),
            };
            let mut rects: Vec<[f64; 4]> = Vec::new();
            for (i, &[a, b]) in pairs.iter().enumerate() {
                if b - a <= CLOSED_GAP_MM {
                    continue;
                }
                let (u1, u2) = cut(a, b, along_jaws);
                let (b1, b2) = (boundaries[i], boundaries[i + 1]);
                let (v1, v2) = cut(b1.min(b2), b1.max(b2), across_jaws);
                if u2 > u1 && v2 > v1 {
                    rects.push(match kind {
                        MlcX => [u1, u2, v1, v2],
                        _ => [v1, v2, u1, u2],
                    });
                }
            }
            let mut devices = Vec::new();
            let mut given = Vec::new();
            for (kind, j) in [(AsymX, x_jaws), (AsymY, y_jaws)] {
                if let Some(j) = j {
                    devices.push(jaws(kind));
                    given.push((kind, j.to_vec()));
                }
            }
            devices.push(leaves(kind, boundaries.clone()));
            given.push((kind, banks(&pairs)));
            let a =
                aperture(&beam(devices, given), 0).unwrap_or_else(|e| panic!("case {case}: {e:?}"));

            let area: f64 = rects.iter().map(|r| (r[1] - r[0]) * (r[3] - r[2])).sum();
            assert!((a.area_mm2 - area).abs() < 1e-9, "case {case}");
            let polygons: f64 = a.outlines.iter().map(|o| shoelace(o)).sum();
            assert!(
                (polygons - area).abs() < 1e-9,
                "case {case}: shoelace {polygons} ≠ {area}"
            );
            assert_eq!(a.mlc.first().map(|m| m.open), Some(rects.len()));
            assert_eq!(
                a.outlines.len(),
                components(&rects),
                "case {case}: one outline per part, {:?}",
                a.outlines
            );
            for ring in &a.outlines {
                assert!(shoelace(ring) > 0.0, "case {case}: counter-clockwise");
                let m = ring.len();
                for i in 0..m {
                    let (p, q, r) = (ring[i], ring[(i + 1) % m], ring[(i + 2) % m]);
                    let flat = |p: [f64; 2], q: [f64; 2]| p[1] == q[1] && p[0] != q[0];
                    let upright = |p: [f64; 2], q: [f64; 2]| p[0] == q[0] && p[1] != q[1];
                    assert!(
                        (flat(p, q) && upright(q, r)) || (upright(p, q) && flat(q, r)),
                        "case {case}: rectilinear, no repeated or aligned vertex: {ring:?}"
                    );
                }
            }
            match (x_jaws, y_jaws) {
                (Some(x), Some(y)) => {
                    assert!(a.jaws);
                    assert_eq!(a.rect, [x[0], x[1], y[0], y[1]]);
                }
                _ if rects.is_empty() => assert_eq!((a.rect, a.jaws), ([0.0; 4], false)),
                _ => {
                    let rings: Vec<Vec<[f64; 2]>> = rects
                        .iter()
                        .map(|r| vec![[r[0], r[2]], [r[1], r[3]]])
                        .collect();
                    assert_eq!((a.rect, a.jaws), (bbox(&rings), false), "case {case}");
                }
            }
            // Points: inside an outline (one at most) ⇔ inside a rectangle;
            // random ones, and close to every corner of every rectangle.
            let [x1, x2, y1, y2] = match rects.is_empty() {
                true => [-1.0, 1.0, -1.0, 1.0],
                false => {
                    let rings: Vec<Vec<[f64; 2]>> = rects
                        .iter()
                        .map(|r| vec![[r[0], r[2]], [r[1], r[3]]])
                        .collect();
                    let [x1, x2, y1, y2] = bbox(&rings);
                    [x1 - 1.0, x2 + 1.0, y1 - 1.0, y2 + 1.0]
                }
            };
            let mut points: Vec<[f64; 2]> = (0..1000)
                .map(|_| [x1 + (x2 - x1) * rnd(), y1 + (y2 - y1) * rnd()])
                .filter(|p| p.iter().all(|v| ((v * 4.0).round() - v * 4.0).abs() > 1e-6))
                .collect();
            for r in &rects {
                for (x, y) in [(r[0], r[2]), (r[1], r[2]), (r[1], r[3]), (r[0], r[3])] {
                    for (dx, dy) in [(0.1, 0.1), (-0.1, 0.1), (-0.1, -0.1), (0.1, -0.1)] {
                        points.push([x + dx, y + dy]);
                    }
                }
            }
            for p in points {
                let in_rects = rects
                    .iter()
                    .any(|r| r[0] < p[0] && p[0] < r[1] && r[2] < p[1] && p[1] < r[3]);
                let in_outlines = a.outlines.iter().filter(|o| inside(o, p)).count();
                assert!(in_outlines <= 1, "case {case}: outlines overlap at {p:?}");
                assert_eq!(in_outlines == 1, in_rects, "case {case}, point {p:?}");
            }

            for i in 0..rects.len() {
                for j in i + 1..rects.len() {
                    corners += usize::from(
                        touch_at_a_corner(&rects[i], &rects[j])
                            && !share_edge(&rects[i], &rects[j]),
                    );
                }
            }
            let parts = components(&rects);
            split += usize::from(parts > 1);
            joined += usize::from(parts < rects.len());
            merged += usize::from(a.outlines.iter().map(Vec::len).sum::<usize>() < 4 * rects.len());
            transposed += usize::from(kind == MlcY);
            closed += usize::from(rects.is_empty());
        }
        let met = [
            corners, split, joined, merged, transposed, decreasing, closed,
        ];
        assert!(
            met.iter().all(|&k| k >= 5),
            "corners, split, joined, merged, MLCY, decreasing, closed: {met:?}"
        );
    }

    use crate::rtplan::accessories::{
        Accessories, Applicator, ApplicatorShape, ApplicatorType, Block, BlockType,
    };

    /// An electron beam with the seed's AP devices (jaws, MLC), applicator `shape` (« A10 »)
    /// and `blocks` (`(kind, outline)`).
    fn electron(shape: Option<ApplicatorShape>, blocks: Vec<(BlockType, Vec<[f64; 2]>)>) -> Beam {
        Beam {
            radiation: "ELECTRON".into(),
            energy: Some(9.0),
            accessories: Accessories {
                applicator: Some(Applicator {
                    id: "A10".into(),
                    kind: ApplicatorType::ElectronSquare,
                    description: String::new(),
                    shape,
                    mounting_distance: Some(950.0),
                }),
                applicator_items: 1,
                blocks: blocks
                    .into_iter()
                    .enumerate()
                    .map(|(k, (kind, outline))| Block {
                        number: Some(k as i32 + 1),
                        name: String::new(),
                        kind,
                        divergence: None,
                        tray_distance: None,
                        outline,
                    })
                    .collect(),
            },
            ..seed_ap_beam()
        }
    }

    /// A regular polygon of `n` vertices on the circle of `radius` about `centre`.
    fn ngon(n: usize, radius: f64, centre: [f64; 2]) -> Vec<[f64; 2]> {
        (0..n)
            .map(|k| {
                let t = std::f64::consts::TAU * k as f64 / n as f64;
                [centre[0] + radius * t.cos(), centre[1] + radius * t.sin()]
            })
            .collect()
    }

    fn square(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<[f64; 2]> {
        vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]]
    }

    #[track_caller]
    fn assert_area(field: &ElectronField, expected: f64) {
        let a = &field.aperture;
        assert!(
            (a.area_mm2 - expected).abs() < 1e-6,
            "{} ≠ {expected}",
            a.area_mm2
        );
        let rings: f64 = a.outlines.iter().map(|r| shoelace(r)).sum();
        assert!(
            (rings - expected).abs() < 1e-6,
            "outlines {rings} ≠ {expected}"
        );
    }

    /// A photon beam with jaws `[x1, x2, y1, y2]` only, or the seed's AP devices (jaws and MLC
    /// on a disc of 35 mm) without them, and an applicator of `kind` and `shape`.
    fn coned(
        jaws_at: Option<[f64; 4]>,
        kind: ApplicatorType,
        shape: Option<ApplicatorShape>,
    ) -> Beam {
        let devices = match jaws_at {
            Some([x1, x2, y1, y2]) => beam(
                vec![jaws(AsymX), jaws(AsymY)],
                vec![(AsymX, vec![x1, x2]), (AsymY, vec![y1, y2])],
            ),
            None => seed_ap_beam(),
        };
        Beam {
            accessories: Accessories {
                applicator: Some(Applicator {
                    id: "CONE".into(),
                    kind,
                    description: String::new(),
                    shape,
                    mounting_distance: None,
                }),
                applicator_items: 1,
                blocks: Vec::new(),
            },
            ..devices
        }
    }

    #[test]
    fn photon_applicator_cuts_the_field() {
        let polygon_area =
            |n: usize, r: f64| 0.5 * n as f64 * r * r * (std::f64::consts::TAU / n as f64).sin();
        // A stereotactic cone of 20 mm in the seed's MLC disc: the cone (64-gon), the jaws and
        // the MLC kept beside it.
        let b = coned(
            None,
            ApplicatorType::Stereotactic,
            Some(ApplicatorShape::Circle(20.0)),
        );
        let devices = aperture(&b, 0).unwrap();
        let Ok(Field::Applicator(f)) = field(&b, 0) else {
            panic!("{:?}", field(&b, 0))
        };
        let a = &f.aperture;
        assert!(
            (a.area_mm2 - polygon_area(CIRCLE_SIDES, 10.0)).abs() < 1e-6,
            "{}",
            a.area_mm2
        );
        assert_eq!(a.outlines.len(), 1);
        assert!((shoelace(&a.outlines[0]) - a.area_mm2).abs() < 1e-6);
        assert!(
            a.outlines[0]
                .iter()
                .all(|p| (p[0].hypot(p[1]) - 10.0).abs() < 1e-6),
            "{:?}",
            a.outlines[0]
        );
        assert_eq!((a.rect, a.jaws), (devices.rect, true));
        assert_eq!(a.mlc, devices.mlc);
        assert!(f.circle);
        assert_eq!(f.applicator, ApplicatorShape::Circle(20.0).polygon());
        assert_eq!(field(&b, 0).unwrap().applicator(), Some(&f.applicator[..]));
        assert_eq!(field(&b, 0).unwrap().electron(), None);
        // An opening wider than the MLC: the MLC's field.
        let b = coned(
            None,
            ApplicatorType::PhotonSquare,
            Some(ApplicatorShape::Square(200.0)),
        );
        let f = field(&b, 0).unwrap();
        assert!((f.aperture().area_mm2 - devices.area_mm2).abs() < 1e-6);
        assert_eq!(f.aperture().area_mm2, 4067.5);
        // Jaws only, 40 × 40 mm: a rectangle of 10 × 60 mm leaves 10 × 40; a square of 30 mm
        // the square.
        let jaws_at = Some([-20.0, 20.0, -20.0, 20.0]);
        let b = coned(
            jaws_at,
            ApplicatorType::PhotonRect,
            Some(ApplicatorShape::Rectangle(10.0, 60.0)),
        );
        let f = field(&b, 0).unwrap();
        assert_eq!(f.aperture().area_mm2, 400.0);
        assert_rings(&f.aperture().outlines, &[&square(-5.0, -20.0, 5.0, 20.0)]);
        assert_eq!(f.aperture().rect, [-20.0, 20.0, -20.0, 20.0]);
        let b = coned(
            jaws_at,
            ApplicatorType::PhotonCirc,
            Some(ApplicatorShape::Square(30.0)),
        );
        assert_eq!(field(&b, 0).unwrap().aperture().area_mm2, 900.0);
        // An applicator whose opening cannot be read, or two of them: no field, never the jaws.
        let b = coned(jaws_at, ApplicatorType::PhotonSquare, None);
        assert_eq!(field(&b, 0), Err(FieldRefusal::Applicator));
        let mut b = coned(
            jaws_at,
            ApplicatorType::PhotonSquare,
            Some(ApplicatorShape::Square(30.0)),
        );
        b.accessories.applicator = None;
        b.accessories.applicator_items = 2;
        assert_eq!(field(&b, 0), Err(FieldRefusal::Applicator));
        // The devices' refusal first; `aperture` stays the jaws and MLC.
        let mut b = coned(jaws_at, ApplicatorType::PhotonSquare, None);
        b.devices.clear();
        assert_eq!(
            field(&b, 0),
            Err(FieldRefusal::Aperture(ApertureRefusal::NoDevice))
        );
        let b = coned(
            jaws_at,
            ApplicatorType::PhotonSquare,
            Some(ApplicatorShape::Square(30.0)),
        );
        assert_eq!(aperture(&b, 0).unwrap().area_mm2, 1600.0);
        // Without applicator: the aperture, as before.
        let mut b = coned(jaws_at, ApplicatorType::PhotonSquare, None);
        b.accessories = Accessories::default();
        assert_eq!(field(&b, 0), Ok(Field::Aperture(aperture(&b, 0).unwrap())));
    }

    #[test]
    fn photon_applicators_are_read_from_their_file() {
        let mut plan = decode_rtplan(
            &encode_rtplan(
                &RtPlan {
                    sop_uid: "1.2.3".into(),
                    beams: vec![coned(
                        Some([-20.0, 20.0, -20.0, 20.0]),
                        ApplicatorType::Stereotactic,
                        Some(ApplicatorShape::Circle(12.5)),
                    )],
                    ..RtPlan::default()
                },
                &RtPlanContext::default(),
            )
            .unwrap(),
        )
        .unwrap();
        let b = plan.beams.remove(0);
        assert_eq!(b.accessories.applicator_items, 1);
        let Ok(Field::Applicator(f)) = field(&b, 0) else {
            panic!("{:?}", field(&b, 0))
        };
        assert!(f.circle);
        assert!(
            f.aperture.outlines[0]
                .iter()
                .all(|p| (p[0].hypot(p[1]) - 6.25).abs() < 1e-6)
        );
    }

    #[test]
    fn electron_field_is_the_applicator() {
        let b = electron(Some(ApplicatorShape::Square(100.0)), Vec::new());
        let f = electron_field(&b).unwrap();
        assert_area(&f, 10_000.0);
        assert_rings(&f.aperture.outlines, &[&square(-50.0, -50.0, 50.0, 50.0)]);
        assert_eq!(f.applicator, square(-50.0, -50.0, 50.0, 50.0));
        assert_eq!(f.aperture.rect, [-50.0, 50.0, -50.0, 50.0]);
        assert!(!f.aperture.jaws && f.aperture.mlc.is_empty() && f.aperture.layers.is_empty());
        assert!(!f.circle && f.inserts.is_empty() && f.shielding.is_empty());
        // A rectangle; the same at every point.
        let b = electron(Some(ApplicatorShape::Rectangle(100.0, 60.0)), Vec::new());
        let f = electron_field(&b).unwrap();
        assert_area(&f, 6000.0);
        assert_eq!(f.aperture.rect, [-50.0, 50.0, -30.0, 30.0]);
        assert_eq!(field(&b, 0), field(&b, 5));
        assert_eq!(field(&b, 0), Ok(Field::Electron(f.clone())));
        assert_eq!(field(&b, 0).unwrap().aperture(), &f.aperture);
        assert_eq!(field(&b, 0).unwrap().electron(), Some(&f));
    }

    #[test]
    fn an_insert_cuts_the_applicator() {
        // The seed's insert: a disc of 60 mm in 32 points inside the 100 mm square.
        let disc = ngon(32, 30.0, [0.0, 0.0]);
        let b = electron(
            Some(ApplicatorShape::Square(100.0)),
            vec![(BlockType::Aperture, disc.clone())],
        );
        let f = electron_field(&b).unwrap();
        let expected = 0.5 * 32.0 * 900.0 * (std::f64::consts::TAU / 32.0).sin();
        assert_area(&f, expected);
        assert_eq!(f.aperture.outlines.len(), 1);
        assert_eq!(f.aperture.outlines[0].len(), 32);
        assert_eq!(f.inserts, vec![disc]);
        // The rectangle stays the applicator's.
        assert_eq!(f.aperture.rect, [-50.0, 50.0, -50.0, 50.0]);
        // An insert wider than the applicator: cut by it (clockwise as written).
        let mut wide = square(-80.0, -20.0, 80.0, 20.0);
        wide.reverse();
        let b = electron(
            Some(ApplicatorShape::Square(100.0)),
            vec![(BlockType::Aperture, wide)],
        );
        let f = electron_field(&b).unwrap();
        assert_area(&f, 100.0 * 40.0);
        assert_rings(&f.aperture.outlines, &[&square(-50.0, -20.0, 50.0, 20.0)]);
        // Two inserts: their union (C.8.8.14.4), overlapping by 10 × 20.
        let b = electron(
            Some(ApplicatorShape::Square(100.0)),
            vec![
                (BlockType::Aperture, square(-30.0, -10.0, 10.0, 10.0)),
                (BlockType::Aperture, square(0.0, -10.0, 40.0, 10.0)),
            ],
        );
        assert_area(&electron_field(&b).unwrap(), 70.0 * 20.0);
        // An insert outside the applicator: nothing passes.
        let b = electron(
            Some(ApplicatorShape::Square(100.0)),
            vec![(BlockType::Aperture, square(60.0, 60.0, 80.0, 80.0))],
        );
        let f = electron_field(&b).unwrap();
        assert!(f.aperture.outlines.is_empty());
        assert_eq!(f.aperture.area_mm2, 0.0);
    }

    #[test]
    fn shielding_is_removed() {
        // A shielding inside the field: a hole, clockwise.
        let b = electron(
            Some(ApplicatorShape::Square(100.0)),
            vec![(BlockType::Shielding, square(-10.0, -10.0, 10.0, 10.0))],
        );
        let f = electron_field(&b).unwrap();
        assert_area(&f, 10_000.0 - 400.0);
        assert_eq!(f.aperture.outlines.len(), 2);
        assert!(shoelace(&f.aperture.outlines[0]) > 0.0);
        assert!(shoelace(&f.aperture.outlines[1]) < 0.0);
        assert_eq!(f.shielding.len(), 1);
        // After the insert: a shielding across it cuts it in two.
        let b = electron(
            Some(ApplicatorShape::Square(100.0)),
            vec![
                (BlockType::Shielding, square(-5.0, -60.0, 5.0, 60.0)),
                (BlockType::Aperture, square(-30.0, -10.0, 30.0, 10.0)),
            ],
        );
        let f = electron_field(&b).unwrap();
        assert_area(&f, 2.0 * 25.0 * 20.0);
        assert_eq!(f.aperture.outlines.len(), 2);
    }

    #[test]
    fn jaws_never_make_an_electron_field() {
        // The seed's jaws and MLC (X −40 … 40, Y −40 … 32.5, a disc of 35 mm): not the field.
        let b = electron(Some(ApplicatorShape::Square(100.0)), Vec::new());
        assert!(aperture(&b, 0).is_err());
        assert_area(&electron_field(&b).unwrap(), 10_000.0);
        // Without applicator, the jaws are no field either.
        let mut b = electron(None, Vec::new());
        b.accessories.applicator = None;
        assert_eq!(electron_field(&b), Err(ElectronRefusal::NoApplicator));
        assert_eq!(
            field(&b, 0),
            Err(FieldRefusal::Electron(ElectronRefusal::NoApplicator))
        );
        // Devices of a type the viewer does not handle do not matter to an electron field.
        let mut b = electron(Some(ApplicatorShape::Square(60.0)), Vec::new());
        b.issues = vec![BeamIssue::UnknownDevice("MLCY1".into())];
        assert_area(&electron_field(&b).unwrap(), 3600.0);
        // Photons keep their aperture.
        let p = seed_ap_beam();
        assert_eq!(
            field(&p, 0),
            aperture(&p, 0)
                .map(Field::Aperture)
                .map_err(FieldRefusal::Aperture)
        );
        assert_eq!(electron_field(&p), Err(ElectronRefusal::NotElectron));
    }

    #[test]
    fn no_applicator_no_field() {
        // An applicator without a readable opening.
        let b = electron(
            None,
            vec![(BlockType::Aperture, square(-5.0, -5.0, 5.0, 5.0))],
        );
        assert_eq!(electron_field(&b), Err(ElectronRefusal::NoApplicator));
        // A block whose outline cannot be read, or of another type: what it cuts is unknown.
        let b = electron(
            Some(ApplicatorShape::Square(100.0)),
            vec![(BlockType::Aperture, vec![[0.0, 0.0], [1.0, 0.0]])],
        );
        assert_eq!(electron_field(&b), Err(ElectronRefusal::Block(Some(1))));
        let b = electron(
            Some(ApplicatorShape::Square(100.0)),
            vec![
                (BlockType::Aperture, square(-5.0, -5.0, 5.0, 5.0)),
                (
                    BlockType::Other("WEDGE".into()),
                    square(-5.0, -5.0, 5.0, 5.0),
                ),
            ],
        );
        assert_eq!(electron_field(&b), Err(ElectronRefusal::Block(Some(2))));
        // Ions and protons are not electrons.
        let mut b = electron(Some(ApplicatorShape::Square(100.0)), Vec::new());
        b.ion = true;
        assert_eq!(electron_field(&b), Err(ElectronRefusal::NotElectron));
        assert_eq!(
            field(&b, 0),
            Err(FieldRefusal::Aperture(ApertureRefusal::NotPhoton))
        );
    }

    #[test]
    fn no_radiation_type_is_said() {
        // Neither an electron field nor a guessed « not photons ».
        let mut b = electron(Some(ApplicatorShape::Square(100.0)), Vec::new());
        b.radiation = " ".into();
        assert_eq!(electron_field(&b), Err(ElectronRefusal::NoRadiation));
        assert_eq!(aperture(&b, 0), Err(ApertureRefusal::NoRadiation));
        assert_eq!(
            field(&b, 0),
            Err(FieldRefusal::Aperture(ApertureRefusal::NoRadiation))
        );
        // An unhandled device still comes first for the aperture.
        b.issues = vec![BeamIssue::UnknownDevice("MLCZ".into())];
        assert_eq!(
            aperture(&b, 0),
            Err(ApertureRefusal::UnknownDevice("MLCZ".into()))
        );
    }

    #[test]
    fn circular_applicator_area_is_within_its_bound() {
        let b = electron(Some(ApplicatorShape::Circle(60.0)), Vec::new());
        let f = electron_field(&b).unwrap();
        assert!(f.circle);
        assert_eq!(f.applicator.len(), 64);
        assert_eq!(f.aperture.outlines[0].len(), 64);
        let disc = std::f64::consts::PI * 900.0;
        let error = 1.0 - f.aperture.area_mm2 / disc;
        assert!(error > 0.0 && error < 0.002, "{error}");
        assert!((error - circle_area_error()).abs() < 1e-9, "{error}");
        assert!((circle_area_error() - 0.0016).abs() < 1e-4);
        assert_eq!(f.aperture.rect, [-30.0, 30.0, -30.0, 30.0]);
        // An insert across the circle.
        let b = electron(
            Some(ApplicatorShape::Circle(60.0)),
            vec![(BlockType::Aperture, square(0.0, -40.0, 40.0, 40.0))],
        );
        let half = electron_field(&b).unwrap().aperture.area_mm2;
        assert!((half - f.aperture.area_mm2 / 2.0).abs() < 1e-6, "{half}");
    }

    #[test]
    fn photon_blocks_are_listed_not_drawn() {
        // A photon beam's blocks are read, its aperture stays its jaws ∩ MLC.
        let mut b = seed_ap_beam();
        let before = aperture(&b, 0);
        b.accessories.blocks = vec![Block {
            number: Some(1),
            name: "Cache".into(),
            kind: BlockType::Aperture,
            divergence: Some(true),
            tray_distance: Some(650.0),
            outline: square(-10.0, -10.0, 10.0, 10.0),
        }];
        b.blocks = 1;
        assert_eq!(aperture(&b, 0), before);
        assert_eq!(
            field(&b, 0),
            before.map(Field::Aperture).map_err(FieldRefusal::Aperture)
        );
    }

    #[test]
    fn electron_beams_are_read_from_their_file() {
        let beam = electron(
            Some(ApplicatorShape::Square(100.0)),
            vec![(BlockType::Aperture, ngon(32, 30.0, [0.0, 0.0]))],
        );
        let plan = RtPlan {
            sop_uid: "1.2.3".into(),
            beams: vec![beam],
            ..RtPlan::default()
        };
        let back =
            decode_rtplan(&encode_rtplan(&plan, &RtPlanContext::default()).unwrap()).unwrap();
        let b = &back.beams[0];
        assert_eq!(b.blocks, 1);
        let applicator = b.accessories.applicator.as_ref().unwrap();
        assert_eq!(applicator.id, "A10");
        assert_eq!(applicator.shape, Some(ApplicatorShape::Square(100.0)));
        assert_eq!(b.accessories.blocks[0].outline.len(), 32);
        let f = electron_field(b).unwrap();
        let expected = 0.5 * 32.0 * 900.0 * (std::f64::consts::TAU / 32.0).sin();
        assert!(
            (f.aperture.area_mm2 - expected).abs() < 1e-3,
            "{}",
            f.aperture.area_mm2
        );
    }
}
