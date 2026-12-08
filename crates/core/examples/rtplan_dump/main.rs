//! Prints what the core reads and computes of RT Plans' beams, as JSON, for the independent
//! check (`scripts/highdicom/check_rtplan.py`, `scripts/check-highdicom.sh --rtplan`):
//! `cargo run -p oxideviewer-core --example rtplan_dump -- <file.dcm>...` (RTPLANs — RT Plan,
//! Varian's Halcyon RT Plan, RT Ion Plan — and, optionally, the CT images of their frame of
//! reference; other files are skipped). The JSON format, its units and frames are documented
//! in `dump.rs`: with one plan, `{ plan, ct, beams }`; with several, `{ plans: [...] }`.
//!
//! For every beam: its devices and issues, every control point resolved by inheritance
//! (`Beam::points`), its IEC 61217 frame (`beam_frame`, table top pitch and roll included),
//! its aperture (`aperture`: jaws ∩ MLC, both layers of a dual-layer MLC), an electron beam's
//! applicator, blocks and field (`electron_field`), an ion beam's layers, spots, metersets,
//! virtual source-axis distances and accessories; the four corners of the field's rectangle
//! in the isocentre plane and 2000 mm from the source, the point of the field's edge through
//! the corner (X2, Y2) 900 mm from the source, its beam's-eye camera on a 512 × 512 canvas
//! (`Camera3D::beam_eye` with `bev_half_mm`, or `ion_bev_half_mm`; rows right, up, toward the
//! source; `orientation_labels` at the top, right, bottom and left edges) with the device pixel
//! positions (`Camera3D::project`, unfloored) of the seed table's points (spec
//! `2026-11-13-vrt-rtplan-design.md`, « Valeurs attendues du seed »): the isocentre, the centre
//! (50, −30, 90) of the 1000 HU sphere, the four corners, that point of the edge, and an ion
//! layer's spots (`project_spots`); and, with the CT, where the axis crosses the CT's whole box
//! (`vrt::beams::box_interval` from the source toward the isocentre) and the reach of the 3D
//! lines (`field_drawing`). A photon plan of one MLC layer prints exactly what it printed
//! before BF-16 (`seed_plan_dump_is_unchanged`).
//!
//! `rtplan_dump --conformity [--target <name>]… <plan> [<rtstruct>] [<ct>…] [<rtdose>…]`
//! prints instead how each static field of the plan covers each target of the structure set
//! (or the structures named), and the high-dose region of its own RT Dose, seen from its
//! source, with the core's beam directions and with the gantry, the collimator, then the
//! table turned the other way (and, for the doses, under the other patient positions):
//! `conformity.rs` (fields, targets, projection, criteria and thresholds).

mod conformity;
mod dump;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let check = args.first().is_some_and(|a| a == "--conformity");
    let mut named = Vec::new();
    if check {
        args.remove(0);
        while args.first().is_some_and(|a| a == "--target") && args.len() > 1 {
            args.remove(0);
            named.push(args.remove(0));
        }
    }
    let files = args
        .iter()
        .map(std::fs::read)
        .collect::<Result<Vec<_>, _>>()?;
    let out = if check {
        conformity::run(&files, (!named.is_empty()).then_some(named.as_slice()))?.to_json()
    } else {
        dump::dump(&files)?
    };
    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(())
}
