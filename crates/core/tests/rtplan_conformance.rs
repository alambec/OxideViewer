//! The core on public clinical RT plans (`scripts/rtplan-conformance.sh`, into
//! `target/conformance/rtplan/`): `OXIDEVIEWER_CONFORMANCE=target/conformance cargo test -p
//! oxideviewer-core -- --ignored rtplan_conformance` (skipped, said, without that folder).
//!
//! 1. Every plan reads with the `BeamIssue`s this file expects of it (none so far), every
//!    control point of its beams has a frame, every photon beam with devices an aperture at its
//!    first point.
//! 2. The independent check is run beside, not from here: `scripts/check-highdicom.sh --rtplan
//!    --any target/conformance/rtplan` (pydicom, numpy, shapely, written from the standard).
//! 3. The physical check of the beam directions (`examples/rtplan_dump/conformity.rs`): the
//!    static fields of ring trial centre 12 cover their targets with the core's gantry,
//!    collimator and table senses and no longer with any of them turned the other way (the
//!    proof); the beam doses of Pinnacle « orientations » fall in their apertures in the four
//!    patient positions and no longer under another position or a turned sense (the proof of
//!    the positions); OnkoDICOM n° 2 and dicompyler-core cover their targets (non-regression:
//!    their fields do not tell the senses apart).

#[path = "../examples/rtplan_dump/conformity.rs"]
mod conformity;

use std::path::{Path, PathBuf};

use oxideviewer_core::rtplan::{
    ApertureRefusal, PlanClass, RtPlan, aperture, beam_frame, decode_rtplan,
};
use oxideviewer_core::rtstruct::decode_rtstruct;

/// `BeamIssue`s expected of a plan (`Debug` text), by its path in the conformance set; a plan
/// not listed has none.
const EXPECTED_ISSUES: &[(&str, &[&str])] = &[];

/// Plans of each set.
const PLANS: &[(&str, usize)] = &[
    ("ring-trial", 20),
    ("pinnacle-orientations", 4),
    ("onkodicom-02", 1),
    ("dicompyler-core", 1),
];

fn conformance_dir() -> PathBuf {
    let dir = std::env::var("OXIDEVIEWER_CONFORMANCE")
        .expect("OXIDEVIEWER_CONFORMANCE=<dir of scripts/rtplan-conformance.sh>");
    let mut dir = PathBuf::from(dir);
    if dir.is_relative() {
        // Relative to the workspace, not to this crate.
        dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(dir);
    }
    dir.join("rtplan")
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d).unwrap_or_else(|e| panic!("{}: {e}", d.display())) {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if !path.to_string_lossy().ends_with(".part") {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

fn sop_class(bytes: &[u8]) -> Option<String> {
    let obj = dicom_object::from_reader(bytes.get(128..)?).ok()?;
    let class = obj
        .element(dicom_dictionary_std::tags::SOP_CLASS_UID)
        .ok()?;
    Some(class.to_str().ok()?.trim_end_matches('\0').to_owned())
}

fn read_plan(path: &Path) -> RtPlan {
    decode_rtplan(&std::fs::read(path).unwrap())
        .unwrap_or_else(|e| panic!("{}: {e:?}", path.display()))
}

/// What the core reads of every plan of the sets, against what this file expects.
fn check_reading(root: &Path, failures: &mut Vec<String>) {
    for &(set, count) in PLANS {
        let mut plans = 0;
        for path in files_under(&root.join(set)) {
            let bytes = std::fs::read(&path).unwrap();
            if !sop_class(&bytes).is_some_and(|c| PlanClass::from_uid(&c).is_some()) {
                continue;
            }
            plans += 1;
            let name = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let plan = read_plan(&path);
            let issues: Vec<String> = plan
                .beams
                .iter()
                .flat_map(|b| b.issues.iter().map(move |i| format!("{}: {i:?}", b.name)))
                .collect();
            let expected: Vec<String> = EXPECTED_ISSUES
                .iter()
                .find(|(p, _)| *p == name)
                .map(|(_, i)| i.iter().map(|s| (*s).to_owned()).collect())
                .unwrap_or_default();
            if issues != expected {
                failures.push(format!("{name}: issues {issues:?}, expected {expected:?}"));
            }
            for beam in &plan.beams {
                for k in 0..beam.points.len() {
                    if let Err(why) = beam_frame(&plan, beam, k) {
                        failures.push(format!(
                            "{name}, {}: no frame at point {k}: {why:?}",
                            beam.name
                        ));
                        break;
                    }
                }
                if beam.radiation.trim().eq_ignore_ascii_case("PHOTON")
                    && !beam.devices.is_empty()
                    && let Err(why) = aperture(beam, 0)
                    && !matches!(why, ApertureRefusal::Open(_))
                {
                    failures.push(format!("{name}, {}: no aperture: {why:?}", beam.name));
                }
            }
        }
        if plans != count {
            failures.push(format!("{set}: {plans} plans, expected {count}"));
        }
    }
}

/// The conformity check of the plan, structure set, CT and doses among the files of `dir`.
fn check_dir(dir: &Path, targets: Option<&[&str]>) -> conformity::Conformity {
    let files: Vec<Vec<u8>> = files_under(dir)
        .iter()
        .map(|p| std::fs::read(p).unwrap())
        .collect();
    let named: Option<Vec<String>> = targets.map(|t| t.iter().map(|s| (*s).to_owned()).collect());
    let check = conformity::run(&files, named.as_deref())
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    println!("{}: {:?}", dir.display(), check.summary());
    check
}

/// Ring trial, centre 12: the proof of the gantry, collimator and table senses.
fn check_ring12(root: &Path, failures: &mut Vec<String>) {
    let dir = root.join("ring-trial/Center 12");
    let check = check_dir(&dir, None);
    let s = check.summary();
    if !s.passes() {
        failures.push(format!("ring trial 12: criterion not met: {s:?}"));
    }
    if s.fields != 16 || s.pairs != 16 * 11 {
        failures.push(format!(
            "ring trial 12: {} fields, {} pairs",
            s.fields, s.pairs
        ));
    }
    for (what, control) in [
        ("gantry", s.turned_gantry),
        ("collimator", s.turned_collimator),
        ("table", s.turned_table),
    ] {
        if conformity::Summary::discriminates(control) != Some(true) {
            failures.push(format!(
                "ring trial 12: the {what} turned is not told apart: {control:?}"
            ));
        }
    }
}

/// Pinnacle « orientations »: each beam's dose in its aperture in its patient position, not
/// under another position nor a turned sense.
fn check_pinnacle(root: &Path, failures: &mut Vec<String>) {
    for position in conformity::POSITIONS {
        let dir = root.join("pinnacle-orientations/dicom").join(position);
        let check = check_dir(&dir, None);
        if check.doses.len() != 3 {
            failures.push(format!(
                "pinnacle {position}: {} beam doses",
                check.doses.len()
            ));
        }
        for d in &check.doses {
            let what = format!("pinnacle {position}, {}", d.name);
            if d.position != position {
                failures.push(format!("{what}: position {}", d.position));
            }
            if d.share < conformity::DOSE_INSIDE {
                failures.push(format!(
                    "{what}: {:.3} of the dose in the aperture",
                    d.share
                ));
            }
            let wrong = [
                ("gantry", d.turned_gantry),
                ("collimator", d.turned_collimator),
                ("table", d.turned_table),
            ]
            .into_iter()
            .filter_map(|(w, v)| v.map(|v| (w.to_owned(), v)))
            .chain(d.other_positions.iter().cloned());
            for (w, v) in wrong {
                if v >= conformity::DOSE_NEGATIVE_BELOW {
                    failures.push(format!("{what}: {w} turned keeps {v:.3} of the dose"));
                }
            }
        }
    }
}

/// OnkoDICOM n° 2 and dicompyler-core: their targets covered (non-regression).
fn check_non_regression(root: &Path, failures: &mut Vec<String>) {
    // IMRT (sliding window): the union of a field's apertures over its control points; the
    // fields spare part of the PTV (Field 5: 0.85), the nested GTV and CTV lie far inside.
    let check = check_dir(&root.join("onkodicom-02"), None);
    let s = check.summary();
    if s.fields != 7 || s.covering_fields < 6 {
        failures.push(format!("onkodicom-02: {s:?}"));
    }
    for field in check.fields.iter().filter(|f| f.left_out.is_none()) {
        let Some(ptv) = field.pairs.iter().find(|p| p.target == "PTV4140") else {
            failures.push(format!("onkodicom-02, {}: no PTV4140", field.name));
            continue;
        };
        if ptv.coverage < 0.80 || ptv.margin_mm.abs() > conformity::MAX_MARGIN_MM {
            failures.push(format!("onkodicom-02, {}: {ptv:?}", field.name));
        }
    }
    // A boost of the tumour bed: its TARGET dose reference names « Breast », with no ROI; the
    // four fields cover « Tumor Bed Block » (and the bed) with 4 mm margins.
    let check = check_dir(
        &root.join("dicompyler-core"),
        Some(&["Tumor Bed", "Tumor Bed Block"]),
    );
    let s = check.summary();
    if !s.passes() || s.fields != 4 || s.pairs != 8 || s.covered_pairs != 8 {
        failures.push(format!("dicompyler-core: {s:?}"));
    }
}

#[test]
#[ignore = "needs the plans of scripts/rtplan-conformance.sh"]
fn rtplan_conformance() {
    let root = conformance_dir();
    if !root.is_dir() {
        // `--ignored conformance` also runs the codec conformance tests, whose streams may be
        // there alone.
        eprintln!(
            "{}: absent, run scripts/rtplan-conformance.sh; skipped",
            root.display()
        );
        return;
    }
    let mut failures = Vec::new();
    check_reading(&root, &mut failures);
    check_ring12(&root, &mut failures);
    check_pinnacle(&root, &mut failures);
    check_non_regression(&root, &mut failures);
    // The RT Structure Sets read too.
    for path in files_under(&root) {
        let bytes = std::fs::read(&path).unwrap();
        if sop_class(&bytes).as_deref() == Some("1.2.840.10008.5.1.4.1.1.481.3")
            && let Err(e) = decode_rtstruct(&bytes)
        {
            failures.push(format!("{}: {e:?}", path.display()));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
