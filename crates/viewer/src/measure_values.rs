//! Values of a measurement: what the image itself measures and what a fused
//! PET or an overlaid dose reads in it. One source for the label shown on
//! the image and in the « Mesures » tab, and for the numeric columns of the
//! CSV, and for the PET and dose statistics of the SR.

use oxideviewer_core::annotation::{Annotation, MeasureWords, Measurement, measurement_label};
use oxideviewer_core::fusion::VolumeStats;
use oxideviewer_core::pet::{DisplayUnit, PetScale};
use oxideviewer_core::rtdose::DoseUnits;

use crate::dose::dose_measure_suffix;
use crate::fusion::pet_measure_suffix;
use crate::reports::SourceImage;

/// What an overlay reads in a measurement: the statistics of a region, or
/// the value at a probe, in modality values of the overlay.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OverlayValue {
    Region(VolumeStats),
    Point(f64),
}

impl OverlayValue {
    fn parts(&self) -> (Option<&VolumeStats>, Option<f64>) {
        match self {
            OverlayValue::Region(s) => (Some(s), None),
            OverlayValue::Point(v) => (None, Some(*v)),
        }
    }
}

/// A PET fused over the measurement's image.
#[derive(Debug, Clone, PartialEq)]
pub struct PetReading {
    pub value: OverlayValue,
    /// From the PET's modality values to the unit shown (SUV when trusted).
    pub scale: PetScale,
    /// The PET instance whose slice holds the centre of the measurement.
    pub source: Option<SourceImage>,
}

/// A dose overlaid on the measurement's image.
#[derive(Debug, Clone, PartialEq)]
pub struct DoseReading {
    pub value: OverlayValue,
    /// Reference dose (Gy) of the percentages of a probe.
    pub reference: Option<f64>,
    pub units: DoseUnits,
    /// A dose error map (Dose Type ERROR): signed differences, not doses.
    pub error: bool,
    /// The RT Dose instance shown, with the frame nearest the measurement.
    pub source: Option<SourceImage>,
}

/// What the overlays shown with a measurement read in it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FunctionalStats {
    pub pet: Option<PetReading>,
    pub dose: Option<DoseReading>,
    /// A PET is fused in a cell showing the measurement's series but hidden
    /// or still loading: a report does not write its statistics.
    pub pet_withheld: bool,
    /// The same for an overlaid dose.
    pub dose_withheld: bool,
}

/// One overlay (PET fused, dose overlaid) of a cell showing a measurement's
/// series: whether it is shown (not hidden by `F` or its eye) and its
/// volume once loaded (`None` while loading, or before its series is).
#[derive(Debug, Clone, PartialEq)]
pub struct CellOverlay<V> {
    pub visible: bool,
    pub ready: Option<V>,
}

/// The overlay a measurement is read on, among those of the cells showing
/// its series: a visible, loaded one first, else any loaded one (the label
/// keeps the values of a hidden overlay); and whether a report withholds
/// its statistics: there are such overlays but none is visible and loaded.
/// The reading kept is the visible one whenever a report writes it.
pub fn overlay_reading<V>(cells: Vec<CellOverlay<V>>) -> (Option<V>, bool) {
    let withheld = !cells.is_empty() && !cells.iter().any(|c| c.visible && c.ready.is_some());
    let mut hidden = None;
    for c in cells {
        match c.ready {
            Some(v) if c.visible => return (Some(v), withheld),
            Some(v) if hidden.is_none() => hidden = Some(v),
            _ => {}
        }
    }
    (hidden, withheld)
}

/// What the values of the measured image are, for the CSV's `suv_max` and
/// `dose_max_gy` columns.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NativeQuantity {
    #[default]
    Other,
    /// A PET shown alone, its values scaled to SUVbw.
    Suv,
    /// An RT Dose shown alone, its values absorbed doses in Gy.
    DoseGy,
}

/// Values of a measurement on an image (not a slide, not an arrow).
#[derive(Debug, Clone, PartialEq)]
pub struct MeasureValues {
    /// Measured on the image, in the unit shown (a PET alone already scaled).
    pub measurement: Measurement,
    /// Unit of the image's values (`HU` for CT, empty when unknown).
    pub unit: String,
    /// The image has a geometry: lengths in mm, else in pixels.
    pub calibrated: bool,
    pub native: NativeQuantity,
    pub functional: FunctionalStats,
    /// Measured on the central plane of a thick image (a cell shows the series as a slab,
    /// BF-04): the values are the central frame's, and the label says so.
    pub central_plane: bool,
}

/// Whether the « Mesures » tab says a measurement on image `slice` is read on a slab's central
/// plane: a cell (`cells`: its slice and slab, for the cells showing the measurement's
/// series) shows that very image, where the measurement is drawn (`AnnotationStore::in_view`),
/// as the centre of a slab of two frames at least (`frames(slice, slab)`, the store's
/// `slab_frames` count). A slab centred on another image holding it does not count: the
/// measurement is not drawn there, and its values are not that slab's central plane's.
pub fn shown_on_slab_centre(
    cells: impl IntoIterator<Item = (Option<usize>, Option<oxideviewer_core::mpr::Slab>)>,
    slice: usize,
    frames: impl Fn(usize, oxideviewer_core::mpr::Slab) -> usize,
) -> bool {
    cells.into_iter().any(|(shown, slab)| {
        shown == Some(slice) && slab.is_some_and(|slab| frames(slice, slab) >= 2)
    })
}

/// `text`, the label of measurement `m`, on the central plane of a thick image when
/// `central` (BF-04): a region's statistics and a probe's value are the central frame's,
/// never the projection's, and say so (« … (plan central) »); a length or an angle needs no
/// note. One rule for the label on the image and in the « Mesures » tab.
pub fn on_central_plane(
    text: String,
    m: &Measurement,
    central: bool,
    words: &MeasureWords,
) -> String {
    let reads_values = matches!(m, Measurement::Roi(_) | Measurement::Probe { .. });
    if central && reads_values && !text.is_empty() {
        format!("{text} ({})", words.central_plane)
    } else {
        text
    }
}

impl MeasureValues {
    /// Text shown next to annotation `a`: the measurement, then what a fused
    /// PET and an overlaid dose read in it.
    pub fn label(&self, a: &Annotation, words: &MeasureWords) -> String {
        let text = measurement_label(a, &self.measurement, &self.unit, self.calibrated, words);
        let text = on_central_plane(text, &self.measurement, self.central_plane, words);
        let pet = self.functional.pet.as_ref().map(|p| {
            let (stats, probe) = p.value.parts();
            pet_measure_suffix(stats, probe, &p.scale)
        });
        let dose = self.functional.dose.as_ref().map(|d| {
            let (stats, probe) = d.value.parts();
            dose_measure_suffix(stats, probe, d.reference, &d.units.label(), d.error)
        });
        [Some(text), pet, dose]
            .into_iter()
            .flatten()
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join(" · ")
    }

    /// Numeric columns of the CSV.
    pub fn numbers(&self) -> MeasureNumbers {
        let mut n = MeasureNumbers::default();
        if let Measurement::Roi(s) = &self.measurement {
            // An area in px² is not one in mm².
            n.area_mm2 = self.calibrated.then_some(s.area_mm2);
            // No pixel inside: no statistics, not zeros.
            if s.pixels > 0 {
                n.unit = Some(self.unit.clone());
                n.mean = Some(s.mean);
                n.std = Some(s.std_dev);
                n.min = Some(s.min);
                n.max = Some(s.max);
                match self.native {
                    NativeQuantity::Suv => n.suv_max = Some(s.max),
                    NativeQuantity::DoseGy => n.dose_max_gy = Some(s.max),
                    NativeQuantity::Other => {}
                }
            }
        }
        if let Some(PetReading {
            value: OverlayValue::Region(s),
            scale,
            ..
        }) = &self.functional.pet
            && scale.unit == DisplayUnit::SuvBw
        {
            n.suv_max = Some(scale.to_display(s.max));
        }
        if let Some(DoseReading {
            value: OverlayValue::Region(s),
            units: DoseUnits::Gy,
            error: false,
            ..
        }) = &self.functional.dose
        {
            n.dose_max_gy = Some(s.max);
        }
        n
    }
}

/// Numeric columns of a measurement in the CSV, `None` when not applicable.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MeasureNumbers {
    /// Unit of `mean`, `std`, `min` and `max`.
    pub unit: Option<String>,
    pub mean: Option<f64>,
    pub std: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub area_mm2: Option<f64>,
    /// Largest SUVbw in the region (a PET alone or fused).
    pub suv_max: Option<f64>,
    /// Largest absorbed dose in the region, Gy (a dose alone or overlaid).
    pub dose_max_gy: Option<f64>,
}

impl MeasureNumbers {
    /// The cells, in the order of the CSV header: `unit;mean;std;min;max;
    /// area_mm2;suv_max;dose_max_gy`, numbers with a decimal point whatever
    /// the language.
    pub fn cells(&self) -> [String; 8] {
        let number = |v: Option<f64>| v.map(csv_number).unwrap_or_default();
        [
            self.unit
                .as_deref()
                .map(crate::format::csv_field)
                .unwrap_or_default(),
            number(self.mean),
            number(self.std),
            number(self.min),
            number(self.max),
            number(self.area_mm2),
            number(self.suv_max),
            number(self.dose_max_gy),
        ]
    }
}

/// A number for a spreadsheet: a decimal point, at most 4 decimals, no
/// trailing zero; empty when not finite.
pub fn csv_number(v: f64) -> String {
    if !v.is_finite() {
        return String::new();
    }
    let text = format!("{v:.4}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    match text {
        "-0" | "" => "0".to_owned(),
        t => t.to_owned(),
    }
}

/// A row of the « Mesures » tab: the text shown and the numbers of the CSV.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Measured {
    pub text: String,
    pub numbers: MeasureNumbers,
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_reading_comes_from_a_visible_loaded_overlay() {
        use super::{CellOverlay, overlay_reading};
        let cell = |visible, ready: Option<&'static str>| CellOverlay { visible, ready };
        // Review of 2026-11-20: the first loaded overlay was read, hidden
        // or not, while the report wrote it because another was shown.
        assert_eq!(
            overlay_reading(vec![cell(false, Some("hidden")), cell(true, Some("shown"))]),
            (Some("shown"), false)
        );
        // Hidden only: the label keeps its values, the report withholds them.
        assert_eq!(
            overlay_reading(vec![cell(false, Some("hidden"))]),
            (Some("hidden"), true)
        );
        // Still loading (its series' stack included): withheld.
        assert_eq!(overlay_reading(vec![cell(true, None)]), (None, true));
        assert_eq!(
            overlay_reading(vec![cell(true, None), cell(false, Some("hidden"))]),
            (Some("hidden"), true)
        );
        // No overlay: nothing withheld.
        assert_eq!(overlay_reading::<&str>(Vec::new()), (None, false));
    }

    use super::*;
    use crate::i18n::{Lang, set_lang};

    #[test]
    fn the_central_plane_is_said_only_on_the_slab_centred_on_the_measurement() {
        use oxideviewer_core::mpr::{Slab, SlabMode};
        let mip = Slab::new(SlabMode::Mip, 20.0);
        let frames = |_: usize, _: Slab| 11;
        // A cell on image 10 through a slab: said.
        assert!(shown_on_slab_centre([(Some(10), mip)], 10, frames));
        // A slab centred on image 14 (holding image 10): the measurement is not drawn there.
        assert!(!shown_on_slab_centre([(Some(14), mip)], 10, frames));
        // Thin, or a slab of one frame: not said.
        assert!(!shown_on_slab_centre([(Some(10), None)], 10, frames));
        assert!(!shown_on_slab_centre([(Some(10), mip)], 10, |_, _| 1));
        // Any cell of them.
        assert!(shown_on_slab_centre(
            [(Some(3), mip), (Some(10), mip)],
            10,
            frames
        ));
    }
    use oxideviewer_core::annotation::{AnnotationKind, RoiStats};
    use oxideviewer_core::geometry::Vec3;

    fn ellipse() -> Annotation {
        Annotation {
            id: 1,
            kind: AnnotationKind::EllipseRoi,
            series_uid: "1.2".into(),
            sop_uid: "1.2.3".into(),
            frame: 1,
            slice: 0,
            points: vec![Vec3::default(), Vec3::new(1.0, 1.0, 0.0)],
            label: String::new(),
            ..Default::default()
        }
    }

    fn roi(mean: f64, max: f64) -> Measurement {
        Measurement::Roi(RoiStats {
            area_mm2: 314.0,
            pixels: 300,
            mean,
            std_dev: 0.5,
            min: 1.0,
            max,
        })
    }

    fn region(max: f64, mean: f64) -> OverlayValue {
        OverlayValue::Region(VolumeStats {
            min: 0.0,
            max,
            mean,
            std_dev: 0.25,
            voxels: 12,
        })
    }

    #[test]
    fn numbers_of_a_ct_roi_with_pet_and_dose() {
        set_lang(Lang::Fr);
        let values = MeasureValues {
            measurement: roi(300.0, 302.5),
            unit: "HU".into(),
            calibrated: true,
            native: NativeQuantity::Other,
            central_plane: false,
            functional: FunctionalStats {
                pet: Some(PetReading {
                    value: region(10_000.0, 5_000.0),
                    scale: PetScale {
                        unit: DisplayUnit::SuvBw,
                        factor: 3e-4,
                    },
                    source: None,
                }),
                dose: Some(DoseReading {
                    value: region(64.94, 60.0),
                    reference: Some(60.0),
                    units: DoseUnits::Gy,
                    error: false,
                    source: None,
                }),
                ..FunctionalStats::default()
            },
        };
        assert_eq!(
            values.numbers().cells(),
            ["HU", "300", "0.5", "1", "302.5", "314", "3", "64.94"].map(String::from)
        );
        assert_eq!(
            values.label(&ellipse(), &MeasureWords::FRENCH),
            "A 3.1 cm² · moy 300.0 ± 0.5 HU · min 1 · max 302.5 · SUVmax 3.00 · SUVmoy 1.50 \
             · Dmax 64.94 Gy · Dmoy 60.00 Gy"
        );
    }

    #[test]
    fn no_suv_nor_dose_column_without_suv_or_gray() {
        let values = MeasureValues {
            measurement: roi(10.0, 20.0),
            unit: "Bq/ml".into(),
            calibrated: false,
            native: NativeQuantity::Other,
            central_plane: false,
            functional: FunctionalStats {
                pet: Some(PetReading {
                    value: region(10.0, 5.0),
                    scale: PetScale {
                        unit: DisplayUnit::BqMl,
                        factor: 1.0,
                    },
                    source: None,
                }),
                dose: Some(DoseReading {
                    value: region(1.5, 0.0),
                    reference: None,
                    units: DoseUnits::Gy,
                    error: true,
                    source: None,
                }),
                ..FunctionalStats::default()
            },
        };
        let n = values.numbers();
        // Not calibrated: the area is in px², not in the mm² column.
        assert_eq!((n.area_mm2, n.suv_max, n.dose_max_gy), (None, None, None));
        let alone = MeasureValues {
            native: NativeQuantity::DoseGy,
            functional: FunctionalStats::default(),
            ..values
        };
        assert_eq!(alone.numbers().dose_max_gy, Some(20.0));
    }

    #[test]
    fn probe_and_empty_roi_have_no_statistics() {
        let probe = MeasureValues {
            measurement: Measurement::Probe {
                value: 300.0,
                col: 1,
                row: 1,
            },
            unit: "HU".into(),
            calibrated: true,
            native: NativeQuantity::Other,
            functional: FunctionalStats::default(),
            central_plane: false,
        };
        assert_eq!(probe.numbers(), MeasureNumbers::default());
        let empty = MeasureValues {
            measurement: Measurement::Roi(RoiStats {
                area_mm2: 20.0,
                pixels: 0,
                mean: 0.0,
                std_dev: 0.0,
                min: 0.0,
                max: 0.0,
            }),
            ..probe
        };
        assert_eq!(
            empty.numbers().cells(),
            ["", "", "", "", "", "20", "", ""].map(String::from)
        );
    }

    #[test]
    fn roi_on_a_slab_says_central_plane() {
        let values = MeasureValues {
            measurement: roi(300.0, 302.5),
            unit: "HU".into(),
            calibrated: true,
            native: NativeQuantity::Other,
            functional: FunctionalStats::default(),
            central_plane: true,
        };
        assert_eq!(
            values.label(&ellipse(), &MeasureWords::FRENCH),
            "A 3.1 cm² · moy 300.0 ± 0.5 HU · min 1 · max 302.5 (plan central)"
        );
        // The numbers (CSV, SR) are the central frame's, as without slab.
        let thin = MeasureValues {
            central_plane: false,
            ..values.clone()
        };
        assert_eq!(values.numbers(), thin.numbers());
        // A length needs no note.
        let words = MeasureWords::FRENCH;
        assert_eq!(
            on_central_plane("12.0 mm".into(), &Measurement::Length(12.0), true, &words),
            "12.0 mm"
        );
        let probe = Measurement::Probe {
            value: 300.0,
            col: 1,
            row: 1,
        };
        assert_eq!(
            on_central_plane("300 HU".into(), &probe, true, &words),
            "300 HU (plan central)"
        );
        assert_eq!(on_central_plane(String::new(), &probe, true, &words), "");
    }

    #[test]
    fn csv_numbers_use_a_decimal_point() {
        assert_eq!(csv_number(300.0), "300");
        assert_eq!(csv_number(0.0), "0");
        assert_eq!(csv_number(-0.00001), "0");
        assert_eq!(csv_number(4.123_456), "4.1235");
        assert_eq!(csv_number(-1.5), "-1.5");
        assert_eq!(csv_number(f64::NAN), "");
    }
}
