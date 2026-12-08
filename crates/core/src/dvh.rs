//! Dose-volume histograms: those an RT Dose carries (DVH Sequence), and
//! those computed from a dose grid and a structure of an RT Structure Set.
//!
//! Every DVH is kept as a cumulative curve in % of the structure's volume
//! (`Dvh`: the share of the structure receiving at least each dose), with
//! its absolute volume when known and its usual statistics (`DvhStats`).
//!
//! A computed DVH samples each contoured plane of the structure on a
//! regular grid (scanlines of its even-odd region), each sample standing
//! for `step² × slab thickness` — the slab the plane stands for, as when it
//! is drawn — and reads the dose there (trilinear in the viewer, analytic
//! in the seed); a point outside the dose grid receives no dose.

use dicom_dictionary_std::tags;

use crate::geometry::Vec3;
use crate::json::DicomJson;
use crate::rtdose::DoseUnits;
use crate::rtstruct::{ContourPlane, RoiGeometry};
use crate::scanline::scan_rings;
use crate::zone::Point;

pub mod objective;

/// Samples of a computed DVH, at most (the grid step grows with the area).
pub const MAX_SAMPLES: f64 = 1_000_000.0;
/// Finest and coarsest sampling steps, in mm.
pub const MIN_STEP_MM: f64 = 0.25;
pub const MAX_STEP_MM: f64 = 3.0;
/// Points of the cumulative curve of a computed DVH.
const CURVE_POINTS: usize = 400;
/// Scanlines, and samples per scanline, of one contoured plane at most.
/// `sampling_step` keeps real structures far below; this guards
/// `plane_samples` (and `scanline::scan_rings`, which scans no more rows)
/// against a region of absurd extent or a tiny step, which would otherwise
/// loop for hours.
pub const MAX_SCANLINES: usize = 1 << 20;

/// Usual statistics of a DVH, doses in the dose unit of the DVH.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DvhStats {
    /// Volume of the structure (cm³), when known.
    pub volume_cm3: Option<f64>,
    pub min: f64,
    pub mean: f64,
    pub max: f64,
    /// Dose received by at least 98 %, 95 %, 50 % and 2 % of the volume.
    pub d98: f64,
    pub d95: f64,
    pub d50: f64,
    pub d2: f64,
}

/// A cumulative DVH.
#[derive(Debug, Clone, PartialEq)]
pub struct Dvh {
    /// Doses, ascending from 0.
    pub dose: Vec<f64>,
    /// Share of the volume receiving at least `dose[i]`, in %, from 100 down.
    pub percent: Vec<f64>,
    pub stats: DvhStats,
}

impl Dvh {
    /// Share of the volume (%) receiving at least `dose`.
    pub fn percent_at(&self, dose: f64) -> f64 {
        let (d, p) = (&self.dose, &self.percent);
        if d.is_empty() {
            return 0.0;
        }
        if dose <= d[0] {
            return p[0];
        }
        match d.iter().position(|&x| x >= dose) {
            None => 0.0,
            Some(i) => {
                let t = (dose - d[i - 1]) / (d[i] - d[i - 1]).max(f64::MIN_POSITIVE);
                p[i - 1] + (p[i] - p[i - 1]) * t
            }
        }
    }

    /// Dose received by at least `percent` % of the volume, read on the
    /// curve (linear between its points).
    pub fn dose_covering(&self, percent: f64) -> f64 {
        dose_covering(&self.dose, &self.percent, percent)
    }
}

fn dose_covering(dose: &[f64], cumulative: &[f64], percent: f64) -> f64 {
    let Some(i) = cumulative.iter().position(|&p| p < percent) else {
        return dose.last().copied().unwrap_or(0.0);
    };
    if i == 0 {
        return dose[0];
    }
    let (p0, p1) = (cumulative[i - 1], cumulative[i]);
    let t = if p0 > p1 {
        (p0 - percent) / (p0 - p1)
    } else {
        0.0
    };
    dose[i - 1] + (dose[i] - dose[i - 1]) * t
}

/// Mean dose of a cumulative curve: the area under it.
fn curve_mean(dose: &[f64], percent: &[f64]) -> f64 {
    dose.windows(2)
        .zip(percent.windows(2))
        .map(|(d, p)| (d[1] - d[0]) * (p[0] + p[1]) / 200.0)
        .sum()
}

// ---------------------------------------------------------------------------
// Computed DVH
// ---------------------------------------------------------------------------

/// Grid step (mm) to sample a structure of contoured area `area_mm2` (all
/// planes together) with at most `MAX_SAMPLES` points.
pub fn sampling_step(area_mm2: f64) -> f64 {
    (area_mm2.max(0.0) / MAX_SAMPLES)
        .sqrt()
        .clamp(MIN_STEP_MM, MAX_STEP_MM)
}

/// Calls `f` with the centre of every grid cell (step `step`, in plane
/// coordinates) inside the even-odd region of `plane`.
pub fn plane_samples(plane: &ContourPlane, step: f64, mut f: impl FnMut(Vec3)) {
    let rings: Vec<&[Point]> = plane
        .region
        .0
        .iter()
        .flat_map(|p| std::iter::once(&p.exterior).chain(p.holes.iter()))
        .filter(|r| r.len() >= 3)
        .map(Vec::as_slice)
        .collect();
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for &(x, y) in rings.iter().flat_map(|r| r.iter()) {
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y);
    }
    if !(x0 < x1 && y0 < y1) || step <= 0.0 {
        return;
    }
    let (rows, cols) = (((y1 - y0) / step).ceil(), ((x1 - x0) / step).ceil());
    if !(rows <= MAX_SCANLINES as f64 && cols <= MAX_SCANLINES as f64) {
        return;
    }
    scan_rings(&rings, y0, step, rows as usize, |j, crossings| {
        // The ordinate `scan_rings` gave row `j`.
        let y = y0 + (j as f64 + 0.5) * step;
        for span in crossings.as_chunks::<2>().0 {
            let first = ((span[0] - x0) / step - 0.5).ceil().max(0.0) as usize;
            let last = (span[1] - x0) / step - 0.5;
            if last < 0.0 {
                continue;
            }
            for i in first..=(last.floor() as usize) {
                let x = x0 + (i as f64 + 0.5) * step;
                f(plane.to_world((x, y)));
            }
        }
    });
}

/// DVH of the closed contours of `roi` for the dose `dose` (Gy, or the
/// dose grid's unit; `None` outside the grid: no dose there). `None` for a
/// structure without closed contour.
pub fn compute(roi: &RoiGeometry, dose: impl Fn(Vec3) -> Option<f64>) -> Option<Dvh> {
    let area: f64 = roi.planes.iter().map(ContourPlane::area_mm2).sum();
    if roi.planes.is_empty() || area <= 0.0 {
        return None;
    }
    let step = sampling_step(area);
    // (dose, volume mm³) of every sample.
    let mut samples: Vec<(f64, f64)> = Vec::new();
    for plane in &roi.planes {
        let weight = step * step * 2.0 * plane.half_thickness.max(0.0);
        if weight <= 0.0 {
            continue;
        }
        plane_samples(plane, step, |p| {
            let d = dose(p).filter(|d| d.is_finite()).unwrap_or(0.0).max(0.0);
            samples.push((d, weight));
        });
    }
    from_samples(samples)
}

/// DVH of weighted dose samples `(dose, volume mm³)`.
pub fn from_samples(mut samples: Vec<(f64, f64)>) -> Option<Dvh> {
    let total: f64 = samples.iter().map(|s| s.1).sum();
    if samples.is_empty() || total <= 0.0 {
        return None;
    }
    samples.sort_by(|a, b| a.0.total_cmp(&b.0));
    let min = samples[0].0;
    let max = samples[samples.len() - 1].0;
    let mean = samples.iter().map(|(d, w)| d * w).sum::<f64>() / total;
    // Volume receiving at least each sample's dose: suffix sums.
    let mut above = vec![0.0; samples.len() + 1];
    for i in (0..samples.len()).rev() {
        above[i] = above[i + 1] + samples[i].1;
    }
    let share_from = |dose: f64| {
        let i = samples.partition_point(|s| s.0 < dose);
        100.0 * above[i] / total
    };
    // Exact Dx: the highest dose whose share is at least x.
    let dx = |x: f64| {
        let i = above.partition_point(|&a| 100.0 * a / total >= x);
        samples[i.saturating_sub(1).min(samples.len() - 1)].0
    };
    let top = if max > 0.0 { max } else { 1.0 };
    let dose: Vec<f64> = (0..=CURVE_POINTS)
        .map(|k| top * k as f64 / CURVE_POINTS as f64)
        .collect();
    let percent: Vec<f64> = dose.iter().map(|&d| share_from(d)).collect();
    Some(Dvh {
        dose,
        percent,
        stats: DvhStats {
            volume_cm3: Some(total / 1000.0),
            min,
            mean,
            max,
            d98: dx(98.0),
            d95: dx(95.0),
            d50: dx(50.0),
            d2: dx(2.0),
        },
    })
}

// ---------------------------------------------------------------------------
// DVH of an RT Dose
// ---------------------------------------------------------------------------

/// DVH Type (3004,0001).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DvhKind {
    Cumulative,
    Differential,
    Natural,
    Other(String),
}

impl DvhKind {
    fn parse(value: &str) -> DvhKind {
        match value.trim().to_ascii_uppercase().as_str() {
            "CUMULATIVE" => DvhKind::Cumulative,
            "DIFFERENTIAL" => DvhKind::Differential,
            "NATURAL" => DvhKind::Natural,
            other => DvhKind::Other(other.to_owned()),
        }
    }
}

/// Why a DVH of an RT Dose cannot be shown.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DvhError {
    #[error("HDV sans données")]
    NoData,
    #[error("HDV de type non pris en charge")]
    UnsupportedType,
    #[error("HDV incohérent")]
    Inconsistent,
}

impl DvhError {
    /// French message (translated by the viewer).
    pub fn message(&self) -> &'static str {
        match self {
            DvhError::NoData => "HDV sans données",
            DvhError::UnsupportedType => "HDV de type non pris en charge",
            DvhError::Inconsistent => "HDV incohérent",
        }
    }
}

/// One item of the DVH Sequence of an RT Dose.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredDvh {
    /// ROI numbers of the referenced structure set it covers (INCLUDED).
    pub rois: Vec<i32>,
    pub kind: DvhKind,
    pub dose_units: DoseUnits,
    /// The curve, or why it cannot be read.
    pub dvh: Result<Dvh, DvhError>,
}

/// The DVHs an RT Dose instance carries (empty without DVH Sequence).
pub fn stored_dvhs(ds: &DicomJson) -> Vec<StoredDvh> {
    ds.sequence(tags::DVH_SEQUENCE)
        .iter()
        .map(|item| {
            let rois = item
                .sequence(tags::DVH_REFERENCED_ROI_SEQUENCE)
                .iter()
                .filter(|r| {
                    r.str(tags::DVHROI_CONTRIBUTION_TYPE)
                        .is_none_or(|t| !t.trim().eq_ignore_ascii_case("EXCLUDED"))
                })
                .filter_map(|r| r.i32(tags::REFERENCED_ROI_NUMBER))
                .collect();
            let kind = DvhKind::parse(&item.str(tags::DVH_TYPE).unwrap_or_default());
            let dose_units = DoseUnits::parse(&item.str(tags::DOSE_UNITS).unwrap_or_default());
            let dvh = read_curve(item, &kind);
            StoredDvh {
                rois,
                kind,
                dose_units,
                dvh,
            }
        })
        .collect()
}

/// Whether an RT Dose instance carries at least one DVH.
pub fn has_dvh(ds: &DicomJson) -> bool {
    !ds.sequence(tags::DVH_SEQUENCE).is_empty()
}

/// SOP Instance UID of the structure set an RT Dose refers to (its DVHs'
/// ROI numbers are that set's).
pub fn referenced_structure_set(ds: &DicomJson) -> Option<String> {
    ds.sequence(tags::REFERENCED_STRUCTURE_SET_SEQUENCE)
        .first()
        .and_then(|i| i.str(tags::REFERENCED_SOP_INSTANCE_UID))
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn read_curve(item: &DicomJson, kind: &DvhKind) -> Result<Dvh, DvhError> {
    let data = item.f64s(tags::DVH_DATA);
    if data.len() < 2 {
        return Err(DvhError::NoData);
    }
    let scaling = item
        .f64(tags::DVH_DOSE_SCALING)
        .filter(|s| s.is_finite() && *s > 0.0)
        .unwrap_or(1.0);
    let units = item
        .str(tags::DVH_VOLUME_UNITS)
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    let widths: Vec<f64> = data.iter().step_by(2).map(|w| w * scaling).collect();
    let volumes: Vec<f64> = data.iter().skip(1).step_by(2).copied().collect();
    if widths.len() != volumes.len()
        || widths.iter().any(|w| !w.is_finite() || *w < 0.0)
        || volumes.iter().any(|v| !v.is_finite() || *v < 0.0)
    {
        return Err(DvhError::Inconsistent);
    }
    // Bin edges: 0, w1, w1 + w2…
    let mut edges = Vec::with_capacity(widths.len() + 1);
    edges.push(0.0);
    for w in &widths {
        edges.push(edges[edges.len() - 1] + w);
    }
    // Cumulative volume at each edge.
    let cumulative: Vec<f64> = match kind {
        DvhKind::Cumulative => {
            let mut c = volumes.clone();
            c.push(0.0);
            c
        }
        DvhKind::Differential => {
            let per_unit = units == "PER_U";
            let bins: Vec<f64> = volumes
                .iter()
                .zip(&widths)
                .map(|(v, w)| if per_unit { v * w } else { *v })
                .collect();
            let mut c = vec![0.0; bins.len() + 1];
            for i in (0..bins.len()).rev() {
                c[i] = c[i + 1] + bins[i];
            }
            c
        }
        _ => return Err(DvhError::UnsupportedType),
    };
    let total = cumulative[0];
    if total <= 0.0 {
        return Err(DvhError::NoData);
    }
    let percent: Vec<f64> = cumulative
        .iter()
        .map(|v| (100.0 * v / total).min(100.0))
        .collect();
    let volume_cm3 = (units == "CM3").then_some(total);
    let given = |tag| item.f64(tag).filter(|v: &f64| v.is_finite());
    let stats = DvhStats {
        volume_cm3,
        min: given(tags::DVH_MINIMUM_DOSE)
            .unwrap_or_else(|| dose_covering(&edges, &percent, 100.0)),
        mean: given(tags::DVH_MEAN_DOSE).unwrap_or_else(|| curve_mean(&edges, &percent)),
        max: given(tags::DVH_MAXIMUM_DOSE).unwrap_or_else(|| dose_covering(&edges, &percent, 1e-9)),
        d98: dose_covering(&edges, &percent, 98.0),
        d95: dose_covering(&edges, &percent, 95.0),
        d50: dose_covering(&edges, &percent, 50.0),
        d2: dose_covering(&edges, &percent, 2.0),
    };
    Ok(Dvh {
        dose: edges,
        percent,
        stats,
    })
}

/// A cumulative DVH resampled on bins of `width` for a DVH Sequence item:
/// `(bin width, volume at its lower edge)` pairs, the volume in cm³ when the
/// DVH knows it, else in %.
pub fn cumulative_bins(dvh: &Dvh, width: f64) -> Vec<(f64, f64)> {
    let scale = dvh.stats.volume_cm3.map_or(1.0, |v| v / 100.0);
    let bins = (dvh.stats.max / width).ceil().max(1.0) as usize + 1;
    (0..bins)
        .map(|k| (width, dvh.percent_at(k as f64 * width) * scale))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtstruct::testing::phantom_geometry;
    use serde_json::json;

    /// The seed's cone: 66 Gy at (0, 0, 64), 0.5 Gy/mm.
    fn cone(p: Vec3) -> Option<f64> {
        let r = (p - Vec3::new(0.0, 0.0, 64.0)).norm();
        Some((66.0 - 0.5 * r).max(0.0))
    }

    #[test]
    fn steps_follow_the_area() {
        assert_eq!(sampling_step(10.0), MIN_STEP_MM);
        assert!((sampling_step(4.0e6) - 2.0).abs() < 1e-9);
        assert_eq!(sampling_step(1e12), MAX_STEP_MM);
    }

    #[test]
    fn a_square_is_sampled_cell_by_cell() {
        let gtv = phantom_geometry();
        // « Anneau »: a 40 mm square with a 20 mm square hole.
        let ring = gtv.roi(3).unwrap();
        let plane = &ring.planes[0];
        let mut n = 0;
        plane_samples(plane, 1.0, |_| n += 1);
        assert_eq!(n, 40 * 40 - 20 * 20);
    }

    #[test]
    fn absurd_extents_are_not_sampled() {
        use crate::zone::{MultiPolygon, Polygon};
        // A strip of 1 000 km: 4 million scanlines (or samples per line)
        // at the finest step — nothing is sampled rather than looping.
        let strip = |width: f64, height: f64| ContourPlane {
            normal: Vec3::new(0.0, 0.0, 1.0),
            offset: 0.0,
            origin: Vec3::new(0.0, 0.0, 0.0),
            e1: Vec3::new(1.0, 0.0, 0.0),
            e2: Vec3::new(0.0, 1.0, 0.0),
            region: MultiPolygon(vec![Polygon {
                exterior: vec![(0.0, 0.0), (width, 0.0), (width, height), (0.0, height)],
                holes: Vec::new(),
            }]),
            half_thickness: 1.0,
        };
        let mut n = 0;
        plane_samples(&strip(1.0e6, 1.0), MIN_STEP_MM, |_| n += 1);
        plane_samples(&strip(1.0, 1.0e6), MIN_STEP_MM, |_| n += 1);
        assert_eq!(n, 0);
        plane_samples(&strip(4.0, 2.0), 1.0, |_| n += 1);
        assert_eq!(n, 8);
    }

    #[test]
    fn the_gtv_of_the_cone_matches_the_analytic_dvh() {
        // GTV: a sphere of radius 30 mm at the cone's centre, contoured on
        // 2 mm slices 18–46 (z 36–92). Inside, D = 66 − r/2: the share
        // receiving at least d is ((66 − d) / 15)³.
        let geometry = phantom_geometry();
        let gtv = geometry.roi(2).unwrap();
        let dvh = compute(gtv, cone).unwrap();
        let s = dvh.stats;
        let volume = 4.0 / 3.0 * std::f64::consts::PI * 27.0;
        assert!(
            (s.volume_cm3.unwrap() - volume).abs() < 0.03 * volume,
            "{s:?}"
        );
        assert!((s.max - 66.0).abs() < 0.3, "{s:?}");
        assert!((s.min - 51.0).abs() < 0.5, "{s:?}");
        // Mean of 66 − r/2 over a ball: 66 − (3/4)·15.
        assert!((s.mean - 54.75).abs() < 0.3, "{s:?}");
        let d50 = 66.0 - 15.0 * 0.5f64.cbrt();
        assert!((s.d50 - d50).abs() < 0.3, "{s:?}");
        assert!((dvh.dose_covering(50.0) - d50).abs() < 0.3);
        assert!((dvh.percent_at(60.0) - 100.0 * (6.0f64 / 15.0).powi(3)).abs() < 1.5);
        assert!((dvh.percent[0] - 100.0).abs() < 1e-9);
        assert!(dvh.percent.windows(2).all(|w| w[1] <= w[0] + 1e-9));
    }

    #[test]
    fn outside_the_grid_counts_as_no_dose() {
        let geometry = phantom_geometry();
        let gtv = geometry.roi(2).unwrap();
        let dvh = compute(gtv, |p| (p.x > 0.0).then_some(10.0)).unwrap();
        assert_eq!(dvh.stats.min, 0.0);
        assert!((dvh.stats.mean - 5.0).abs() < 0.2);
        assert!((dvh.percent_at(5.0) - 50.0).abs() < 1.0);
    }

    #[test]
    fn structures_without_closed_contours_have_no_dvh() {
        let geometry = phantom_geometry();
        assert!(compute(geometry.roi(4).unwrap(), cone).is_none());
        assert!(compute(geometry.roi(6).unwrap(), cone).is_none());
    }

    fn dose_with(items: serde_json::Value) -> DicomJson {
        DicomJson::from_value(json!({
            "300C0060": {"vr": "SQ", "Value": [{"00081155": {"vr": "UI", "Value": ["1.2.3"]}}]},
            "30040050": {"vr": "SQ", "Value": items}
        }))
        .unwrap()
    }

    #[test]
    fn stored_cumulative_dvh() {
        let ds = dose_with(json!([{
            "30040060": {"vr": "SQ", "Value": [{
                "30060084": {"vr": "IS", "Value": [2]},
                "30040062": {"vr": "CS", "Value": ["INCLUDED"]}
            }]},
            "30040001": {"vr": "CS", "Value": ["CUMULATIVE"]},
            "30040002": {"vr": "CS", "Value": ["GY"]},
            "30040052": {"vr": "DS", "Value": [0.5]},
            "30040054": {"vr": "CS", "Value": ["CM3"]},
            "30040056": {"vr": "IS", "Value": [4]},
            // Bins of 2 × 0.5 = 1 Gy: 10 cm³ ≥ 0, 10 ≥ 1, 5 ≥ 2, 0 ≥ 3.
            "30040058": {"vr": "DS", "Value": [2, 10, 2, 10, 2, 5, 2, 0]},
            "30040074": {"vr": "DS", "Value": [1.75]}
        }]));
        assert!(has_dvh(&ds));
        assert_eq!(referenced_structure_set(&ds).as_deref(), Some("1.2.3"));
        let stored = stored_dvhs(&ds);
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].rois, vec![2]);
        assert_eq!(stored[0].kind, DvhKind::Cumulative);
        assert_eq!(stored[0].dose_units, DoseUnits::Gy);
        let dvh = stored[0].dvh.as_ref().unwrap();
        assert_eq!(dvh.dose, vec![0.0, 1.0, 2.0, 3.0, 4.0]);
        assert_eq!(dvh.percent, vec![100.0, 100.0, 50.0, 0.0, 0.0]);
        assert_eq!(dvh.stats.volume_cm3, Some(10.0));
        assert_eq!(dvh.stats.mean, 1.75);
        assert!((dvh.stats.d50 - 2.0).abs() < 1e-9);
        assert!((dvh.stats.d95 - 1.1).abs() < 1e-9);
    }

    #[test]
    fn stored_differential_dvh_in_percent() {
        let ds = dose_with(json!([{
            "30040001": {"vr": "CS", "Value": ["DIFFERENTIAL"]},
            "30040002": {"vr": "CS", "Value": ["GY"]},
            "30040054": {"vr": "CS", "Value": ["PERCENT"]},
            "30040058": {"vr": "DS", "Value": [1, 0, 1, 25, 1, 75]}
        }]));
        let dvh = stored_dvhs(&ds)[0].dvh.clone().unwrap();
        assert_eq!(dvh.percent, vec![100.0, 100.0, 75.0, 0.0]);
        assert_eq!(dvh.stats.volume_cm3, None);
        // Mean = area under the cumulative curve: 1 + 0.875 + 0.375.
        assert!((dvh.stats.mean - 2.25).abs() < 1e-9);
    }

    #[test]
    fn unreadable_stored_dvhs_say_why() {
        let ds = dose_with(json!([
            {"30040001": {"vr": "CS", "Value": ["NATURAL"]}, "30040058": {"vr": "DS", "Value": [1, 1]}},
            {"30040001": {"vr": "CS", "Value": ["CUMULATIVE"]}},
            {"30040001": {"vr": "CS", "Value": ["CUMULATIVE"]}, "30040058": {"vr": "DS", "Value": [1, -1]}}
        ]));
        let errors: Vec<_> = stored_dvhs(&ds)
            .into_iter()
            .map(|s| s.dvh.unwrap_err())
            .collect();
        assert_eq!(
            errors,
            vec![
                DvhError::UnsupportedType,
                DvhError::NoData,
                DvhError::Inconsistent
            ]
        );
        assert!(!has_dvh(&DicomJson::from_value(json!({})).unwrap()));
    }

    #[test]
    fn resampled_bins_round_trip() {
        let geometry = phantom_geometry();
        let dvh = compute(geometry.roi(2).unwrap(), cone).unwrap();
        let bins = cumulative_bins(&dvh, 0.1);
        let data: Vec<f64> = bins.iter().flat_map(|&(w, v)| [w, v]).collect();
        let ds = dose_with(json!([{
            "30040001": {"vr": "CS", "Value": ["CUMULATIVE"]},
            "30040054": {"vr": "CS", "Value": ["CM3"]},
            "30040058": {"vr": "DS", "Value": data}
        }]));
        let back = stored_dvhs(&ds)[0].dvh.clone().unwrap();
        assert!((back.stats.d50 - dvh.stats.d50).abs() < 0.15);
        assert!((back.stats.mean - dvh.stats.mean).abs() < 0.15);
        assert!((back.stats.volume_cm3.unwrap() - dvh.stats.volume_cm3.unwrap()).abs() < 1e-6);
    }
}
