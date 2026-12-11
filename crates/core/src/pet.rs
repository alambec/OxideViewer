//! PET series: units, corrections and body-weight SUV (vendor-neutral
//! algorithm of the QIBA FDG-PET profile), with DICOM date and time parsing.

use dicom_core::Tag;
use dicom_dictionary_std::tags;

use crate::json::DicomJson;
use crate::study::InstanceMeta;

/// Days from 1970-01-01 to a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn digits(s: &str) -> Option<i64> {
    (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}

/// A `DA` value (`YYYYMMDD`) as days since 1970-01-01.
pub fn parse_da(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.len() != 8 {
        return None;
    }
    let (y, m, d) = (digits(&s[..4])?, digits(&s[4..6])?, digits(&s[6..])?);
    ((1..=12).contains(&m) && (1..=31).contains(&d)).then(|| days_from_civil(y, m, d))
}

/// A `TM` value (`HH`, `HHMM`, `HHMMSS`, optional `.FFFFFF`; the old
/// `HH:MM:SS` form is accepted) as seconds since midnight.
pub fn parse_tm(s: &str) -> Option<f64> {
    let s = s.trim().replace(':', "");
    let (whole, fraction) = match s.split_once('.') {
        Some((w, f)) => (w.to_owned(), Some(f.to_owned())),
        None => (s.clone(), None),
    };
    if !matches!(whole.len(), 2 | 4 | 6) {
        return None;
    }
    let part = |i: usize| -> Option<i64> {
        if whole.len() > i {
            digits(&whole[i..i + 2])
        } else {
            Some(0)
        }
    };
    let (h, m, sec) = (part(0)?, part(2)?, part(4)?);
    if h > 23 || m > 59 || sec > 60 {
        return None;
    }
    let fraction = match fraction {
        Some(f) if f.is_empty() => 0.0,
        Some(f) => digits(&f)? as f64 / 10f64.powi(f.len() as i32),
        None => 0.0,
    };
    Some((h * 3600 + m * 60 + sec) as f64 + fraction)
}

/// A `DA` and a `TM` as seconds since 1970-01-01.
pub fn date_time(da: &str, tm: &str) -> Option<f64> {
    Some(parse_da(da)? as f64 * 86_400.0 + parse_tm(tm)?)
}

/// A `DT` value (`YYYYMMDDHHMMSS.FFFFFF&ZZXX`; the time and the offset are
/// optional) as seconds since 1970-01-01. The UTC offset is ignored: all
/// times of one series are compared with each other.
pub fn parse_dt(s: &str) -> Option<f64> {
    let s = s.trim();
    let s = s.find(['+', '-']).map_or(s, |i| &s[..i]);
    if s.len() < 8 {
        return None;
    }
    let (da, tm) = s.split_at(8);
    let tm = if tm.is_empty() { "00" } else { tm };
    date_time(da, tm)
}

/// Unit of the pixel values (`Units`, 0054,1001).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PetUnits {
    BqMl,
    Counts,
    /// Already SUV body weight (g/ml).
    Gml,
    Other(String),
}

/// Time the images are decay corrected to (`DecayCorrection`, 0054,1102).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecayCorrection {
    /// Start of the acquisition.
    Start,
    /// Administration of the radiopharmaceutical.
    Admin,
    None,
    Other(String),
}

/// Which time the injected dose is decayed to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanReference {
    /// Series date and time.
    Series,
    /// GE private scan date and time (series re-processed after the scan).
    GePrivate,
    /// Earliest acquisition of the series (re-processed series without the
    /// GE private time).
    EarliestAcquisition,
}

/// What the metadata of a PET series says about its values.
#[derive(Debug, Clone, PartialEq)]
pub struct PetInfo {
    pub units: PetUnits,
    pub attenuation_corrected: bool,
    pub decay_corrected: bool,
    pub decay_correction: DecayCorrection,
    pub weight_kg: Option<f64>,
    pub dose_bq: Option<f64>,
    pub half_life_s: Option<f64>,
    /// Injection, in seconds since 1970-01-01.
    pub injection: Option<f64>,
    /// The injection had a time but no date: the series date was used.
    pub injection_time_only: bool,
    pub series_time: Option<f64>,
    pub earliest_acquisition: Option<f64>,
    pub ge_scan_time: Option<f64>,
    pub philips_suv_factor: Option<f64>,
    /// Philips « Activity Concentration Scale Factor » (7053,1009): Bq/ml
    /// per count of a `CNTS` series.
    pub philips_activity_factor: Option<f64>,
    pub radiopharmaceutical: String,
}

/// Body-weight SUV of the modality values: `SUV = value × factor`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SuvFactor {
    pub factor: f64,
    /// From the injection to the reference time, in seconds.
    pub decay_s: f64,
    pub decayed_dose_bq: f64,
    pub reference: ScanReference,
}

/// Why no SUV is shown.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum SuvUnavailable {
    #[error("images non corrigées de l'atténuation")]
    NotCorrected,
    #[error("images non corrigées de la décroissance")]
    NotDecayCorrected,
    #[error("unités {0} non convertibles en SUV")]
    Units(String),
    #[error("poids du patient absent")]
    MissingWeight,
    #[error("poids du patient invraisemblable ({0} kg)")]
    ImplausibleWeight(f64),
    #[error("dose injectée absente")]
    MissingDose,
    #[error("dose injectée invraisemblable ({0} Bq)")]
    ImplausibleDose(f64),
    #[error("demi-vie du radionucléide absente")]
    MissingHalfLife,
    #[error("heure d'injection absente")]
    MissingInjectionTime,
    #[error("heure d'acquisition absente")]
    MissingScanTime,
    #[error("injection postérieure à l'acquisition")]
    InjectionAfterScan,
    #[error("acquisition plus de 24 h après l'injection ({0:.0} h)")]
    TooLate(f64),
}

/// Private elements `PetInfo` reads: (group, creator, element (low byte),
/// VR), the VR their text is given back with once fetched.
const PRIVATE_ELEMENTS: [(u16, &str, u16, &str); 3] = [
    (0x0009, "GEMS_PETD_01", 0x0D, "DT"),
    (0x7053, "Philips PET Private Group", 0x00, "DS"),
    (0x7053, "Philips PET Private Group", 0x09, "DS"),
];

/// Tags of the private element `element` (low byte) in every block that
/// `creator` reserved in `group`, as in `0009,0010 = GEMS_PETD_01` →
/// `0009,10xx`.
fn private_tags(raw: &DicomJson, group: u16, creator: &str, element: u16) -> Vec<Tag> {
    (0x10u16..=0xFF)
        .filter(|&block| {
            raw.str(Tag(group, block))
                .is_some_and(|reserved| reserved.trim() == creator)
        })
        .map(|block| Tag(group, (block << 8) | element))
        .collect()
}

/// Text of a value sent as bytes (a private element of unknown VR comes as
/// `UN`): trailing spaces and NULs removed; `None` when it is not text.
pub fn bytes_text(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    let text = text.trim_matches(|c: char| c.is_whitespace() || c == '\0');
    (!text.is_empty() && !text.chars().any(char::is_control)).then(|| text.to_owned())
}

/// Value of a private element: its `Value`, else the text of its
/// `InlineBinary` (`UN`: a server that does not know the private VR).
fn private_str(raw: &DicomJson, group: u16, creator: &str, element: u16) -> Option<String> {
    private_tags(raw, group, creator, element)
        .into_iter()
        .find_map(|tag| {
            raw.str(tag)
                .or_else(|| raw.inline_binary(tag).as_deref().and_then(bytes_text))
        })
}

/// The private elements `PetInfo` reads that `raw` gives only by reference
/// (`BulkDataURI`, as Orthanc sends a private element of unknown VR):
/// `(tag, VR, URI)`, to fetch and put back with `set_private_text`.
pub fn private_bulk_elements(raw: &DicomJson) -> Vec<(Tag, &'static str, String)> {
    PRIVATE_ELEMENTS
        .iter()
        .flat_map(|&(group, creator, element, vr)| {
            private_tags(raw, group, creator, element)
                .into_iter()
                .filter(|&tag| raw.str(tag).is_none())
                .filter_map(move |tag| Some((tag, vr, raw.bulk_data_uri(tag)?.to_owned())))
        })
        .collect()
}

/// Puts the fetched bytes of private element `tag` into `raw` as text of
/// `vr`; `false` when they are not text.
pub fn set_private_text(raw: &mut DicomJson, tag: Tag, vr: &str, bytes: &[u8]) -> bool {
    match bytes_text(bytes) {
        Some(text) => {
            raw.set_text(tag, vr, &text);
            true
        }
        None => false,
    }
}

fn private_f64(raw: &DicomJson, group: u16, creator: &str, element: u16) -> Option<f64> {
    private_str(raw, group, creator, element)?
        .trim()
        .parse()
        .ok()
}

impl PetInfo {
    /// Reads the series attributes from its first instance and the earliest
    /// acquisition time from all of them.
    pub fn from_instances(instances: &[InstanceMeta]) -> PetInfo {
        let Some(first) = instances.first().map(|m| &m.raw) else {
            return PetInfo::from_dataset(&DicomJson::default(), &[]);
        };
        let raws: Vec<&DicomJson> = instances.iter().map(|m| &m.raw).collect();
        PetInfo::from_dataset(first, &raws)
    }

    fn from_dataset(raw: &DicomJson, all: &[&DicomJson]) -> PetInfo {
        let units = match raw.str(tags::UNITS).unwrap_or_default().trim() {
            "BQML" => PetUnits::BqMl,
            "CNTS" => PetUnits::Counts,
            "GML" => PetUnits::Gml,
            other => PetUnits::Other(other.to_owned()),
        };
        let corrected: Vec<String> = raw
            .strings(tags::CORRECTED_IMAGE)
            .iter()
            .map(|s| s.trim().to_owned())
            .collect();
        let decay_correction = match raw.str(tags::DECAY_CORRECTION).unwrap_or_default().trim() {
            "START" => DecayCorrection::Start,
            "ADMIN" => DecayCorrection::Admin,
            "NONE" => DecayCorrection::None,
            other => DecayCorrection::Other(other.to_owned()),
        };
        let series_date = raw.str(tags::SERIES_DATE).unwrap_or_default();
        let series_time = raw
            .str(tags::SERIES_TIME)
            .and_then(|tm| date_time(&series_date, &tm));
        let pharma = raw
            .sequence(tags::RADIOPHARMACEUTICAL_INFORMATION_SEQUENCE)
            .into_iter()
            .next()
            .unwrap_or_default();
        let (injection, injection_time_only) = match pharma
            .str(tags::RADIOPHARMACEUTICAL_START_DATE_TIME)
            .and_then(|dt| parse_dt(&dt))
        {
            Some(t) => (Some(t), false),
            None => {
                let t = pharma
                    .str(tags::RADIOPHARMACEUTICAL_START_TIME)
                    .and_then(|tm| date_time(&series_date, &tm));
                (t, t.is_some())
            }
        };
        let acquisition = |r: &DicomJson| {
            r.str(tags::ACQUISITION_DATE_TIME)
                .and_then(|dt| parse_dt(&dt))
                .or_else(|| {
                    let date = r
                        .str(tags::ACQUISITION_DATE)
                        .unwrap_or_else(|| series_date.clone());
                    date_time(&date, &r.str(tags::ACQUISITION_TIME)?)
                })
        };
        let earliest_acquisition = all
            .iter()
            .filter_map(|r| acquisition(r))
            .min_by(f64::total_cmp);
        PetInfo {
            units,
            attenuation_corrected: corrected.iter().any(|c| c == "ATTN"),
            decay_corrected: corrected.iter().any(|c| c == "DECY"),
            decay_correction,
            weight_kg: raw.f64(tags::PATIENT_WEIGHT),
            dose_bq: pharma.f64(tags::RADIONUCLIDE_TOTAL_DOSE),
            half_life_s: pharma.f64(tags::RADIONUCLIDE_HALF_LIFE),
            injection,
            injection_time_only,
            series_time,
            earliest_acquisition,
            ge_scan_time: private_str(raw, 0x0009, "GEMS_PETD_01", 0x0D)
                .and_then(|dt| parse_dt(&dt)),
            philips_suv_factor: private_f64(raw, 0x7053, "Philips PET Private Group", 0x00)
                .filter(|f| f.is_finite() && *f > 0.0),
            philips_activity_factor: private_f64(raw, 0x7053, "Philips PET Private Group", 0x09)
                .filter(|f| f.is_finite() && *f > 0.0),
            radiopharmaceutical: pharma
                .str(tags::RADIOPHARMACEUTICAL)
                .unwrap_or_default()
                .trim()
                .to_owned(),
        }
    }

    /// Time the dose is decayed to, and where it comes from.
    fn scan_reference(&self) -> Option<(f64, ScanReference)> {
        let fallback = || {
            self.ge_scan_time
                .map(|t| (t, ScanReference::GePrivate))
                .or_else(|| {
                    self.earliest_acquisition
                        .map(|t| (t, ScanReference::EarliestAcquisition))
                })
        };
        match (self.series_time, self.earliest_acquisition) {
            // The series time follows the acquisitions: re-processed series.
            (Some(series), Some(first)) if series > first + 1e-3 => fallback(),
            (Some(series), _) => Some((series, ScanReference::Series)),
            (None, _) => fallback(),
        }
    }

    /// What turns the modality values into Bq/ml: 1 for `BQML`, Philips'
    /// activity concentration factor for `CNTS`; `None` otherwise.
    pub fn bqml_factor(&self) -> Option<f64> {
        match self.units {
            PetUnits::BqMl => Some(1.0),
            PetUnits::Counts => self.philips_activity_factor,
            _ => None,
        }
    }

    /// Body-weight SUV factor, only when every input is present and plausible.
    pub fn suv_bw(&self) -> Result<SuvFactor, SuvUnavailable> {
        let identity = SuvFactor {
            factor: 1.0,
            decay_s: 0.0,
            decayed_dose_bq: 0.0,
            reference: ScanReference::Series,
        };
        if self.units == PetUnits::Gml {
            return Ok(identity);
        }
        if !self.attenuation_corrected {
            return Err(SuvUnavailable::NotCorrected);
        }
        if !self.decay_corrected
            || !matches!(
                self.decay_correction,
                DecayCorrection::Start | DecayCorrection::Admin
            )
        {
            return Err(SuvUnavailable::NotDecayCorrected);
        }
        // Bq/ml per modality value: 1, or Philips' activity concentration
        // factor for counts without its SUV factor.
        let bqml = match &self.units {
            PetUnits::BqMl => 1.0,
            PetUnits::Counts => {
                if let Some(factor) = self.philips_suv_factor {
                    return Ok(SuvFactor { factor, ..identity });
                }
                self.philips_activity_factor
                    .ok_or_else(|| SuvUnavailable::Units("CNTS".into()))?
            }
            PetUnits::Gml => unreachable!("handled above"),
            PetUnits::Other(u) => return Err(SuvUnavailable::Units(u.clone())),
        };
        let weight = self.weight_kg.ok_or(SuvUnavailable::MissingWeight)?;
        if !(weight > 1.0 && weight <= 400.0) {
            return Err(SuvUnavailable::ImplausibleWeight(weight));
        }
        let dose = self.dose_bq.ok_or(SuvUnavailable::MissingDose)?;
        if !(1e5..=1e11).contains(&dose) {
            return Err(SuvUnavailable::ImplausibleDose(dose));
        }
        let half_life = self
            .half_life_s
            .filter(|h| *h > 0.0)
            .ok_or(SuvUnavailable::MissingHalfLife)?;
        let injection = self.injection.ok_or(SuvUnavailable::MissingInjectionTime)?;
        let (reference_time, reference) = self
            .scan_reference()
            .ok_or(SuvUnavailable::MissingScanTime)?;
        let decay_s = reference_time - injection;
        if decay_s < 0.0 {
            return Err(SuvUnavailable::InjectionAfterScan);
        }
        if decay_s > 24.0 * 3600.0 {
            return Err(SuvUnavailable::TooLate(decay_s / 3600.0));
        }
        let decayed_dose_bq = match self.decay_correction {
            DecayCorrection::Admin => dose,
            _ => dose * (-decay_s / half_life).exp2(),
        };
        Ok(SuvFactor {
            factor: bqml * weight * 1000.0 / decayed_dose_bq,
            decay_s,
            decayed_dose_bq,
            reference,
        })
    }
}

/// Unit the values are shown in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisplayUnit {
    SuvBw,
    BqMl,
    Counts,
    Other(String),
}

impl DisplayUnit {
    pub fn label(&self) -> String {
        match self {
            DisplayUnit::SuvBw => "SUVbw".into(),
            DisplayUnit::BqMl => "Bq/ml".into(),
            DisplayUnit::Counts => "coups".into(),
            DisplayUnit::Other(u) if u.is_empty() => "?".into(),
            DisplayUnit::Other(u) => u.clone(),
        }
    }
}

/// From modality values to the unit shown: `shown = value × factor`.
#[derive(Debug, Clone, PartialEq)]
pub struct PetScale {
    pub unit: DisplayUnit,
    pub factor: f64,
}

impl PetScale {
    /// SUV when it can be trusted, else the native unit (factor 1).
    pub fn of(info: &PetInfo) -> (PetScale, Result<SuvFactor, SuvUnavailable>) {
        let suv = info.suv_bw();
        let scale = match &suv {
            Ok(f) => PetScale {
                unit: DisplayUnit::SuvBw,
                factor: f.factor,
            },
            // Counts with Philips' activity concentration factor: in Bq/ml.
            Err(_) if info.bqml_factor().is_some() => PetScale {
                unit: DisplayUnit::BqMl,
                factor: info.bqml_factor().unwrap_or(1.0),
            },
            Err(_) => PetScale {
                unit: match &info.units {
                    PetUnits::BqMl => DisplayUnit::BqMl,
                    PetUnits::Counts => DisplayUnit::Counts,
                    PetUnits::Gml => DisplayUnit::SuvBw,
                    PetUnits::Other(u) => DisplayUnit::Other(u.clone()),
                },
                factor: 1.0,
            },
        };
        (scale, suv)
    }

    pub fn to_display(&self, value: f64) -> f64 {
        value * self.factor
    }

    pub fn from_display(&self, shown: f64) -> f64 {
        shown / self.factor
    }
}

/// Whether an instance is a PET image (modality `PT`).
pub fn is_pet(meta: &InstanceMeta) -> bool {
    meta.raw.str(tags::MODALITY).as_deref().map(str::trim) == Some("PT")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    /// The seed's PET series: 75 kg, 370 MBq of FDG at 10:00, series at 11:00.
    fn seed_like() -> Value {
        json!({
            "00080060": {"vr": "CS", "Value": ["PT"]},
            "00080021": {"vr": "DA", "Value": ["20261103"]},
            "00080031": {"vr": "TM", "Value": ["110000"]},
            "00080022": {"vr": "DA", "Value": ["20261103"]},
            "00080032": {"vr": "TM", "Value": ["110000"]},
            "00101030": {"vr": "DS", "Value": [75]},
            "00541001": {"vr": "CS", "Value": ["BQML"]},
            "00280051": {"vr": "CS", "Value": ["ATTN", "DECY"]},
            "00541102": {"vr": "CS", "Value": ["START"]},
            "00540016": {"vr": "SQ", "Value": [{
                "00180031": {"vr": "LO", "Value": ["Fluorodeoxyglucose"]},
                "00181072": {"vr": "TM", "Value": ["100000"]},
                "00181074": {"vr": "DS", "Value": [370000000]},
                "00181075": {"vr": "DS", "Value": [6586.2]}
            }]}
        })
    }

    fn info_of(value: Value) -> PetInfo {
        let raw = DicomJson::from_value(value).unwrap();
        PetInfo::from_dataset(&raw, &[&raw])
    }

    fn with(mut value: Value, key: &str, attribute: Value) -> Value {
        value[key] = attribute;
        value
    }

    fn without(mut value: Value, key: &str) -> Value {
        value.as_object_mut().unwrap().remove(key);
        value
    }

    fn pharma(value: Value, key: &str, attribute: Option<Value>) -> Value {
        let mut value = value;
        let item = &mut value["00540016"]["Value"][0];
        match attribute {
            Some(a) => item[key] = a,
            None => {
                item.as_object_mut().unwrap().remove(key);
            }
        }
        value
    }

    #[test]
    fn dates_and_times_are_parsed() {
        assert_eq!(
            date_time("20261103", "110000").unwrap() - date_time("20261103", "100000").unwrap(),
            3600.0
        );
        assert_eq!(parse_tm("1100"), Some(39_600.0));
        assert_eq!(parse_tm("11"), Some(39_600.0));
        assert_eq!(parse_tm("110000.5"), Some(39_600.5));
        assert_eq!(parse_tm("11:00:00"), Some(39_600.0));
        assert_eq!(
            parse_dt("20261103100000+0100"),
            date_time("20261103", "100000")
        );
        assert_eq!(parse_dt("20261103"), date_time("20261103", "000000"));
        assert_eq!(parse_da("19700102"), Some(1));
        assert_eq!(
            parse_da("20000301").unwrap() - parse_da("20000228").unwrap(),
            2
        );
        for bad in ["", "2026", "20261303", "abcdefgh"] {
            assert_eq!(parse_da(bad), None, "{bad}");
        }
        for bad in ["", "1", "250000", "11a000", "116000"] {
            assert_eq!(parse_tm(bad), None, "{bad}");
        }
    }

    #[test]
    fn suv_factor_of_the_seed_is_exact() {
        let info = info_of(seed_like());
        assert_eq!(info.radiopharmaceutical, "Fluorodeoxyglucose");
        assert!(info.injection_time_only);
        let f = info.suv_bw().unwrap();
        let expected = 75_000.0 / (370e6 * (-3600.0f64 / 6586.2).exp2());
        assert!((f.factor / expected - 1.0).abs() < 1e-12, "{}", f.factor);
        assert!((f.factor - 2.960750161e-4).abs() < 1e-12);
        assert_eq!((f.decay_s, f.reference), (3600.0, ScanReference::Series));
        let (scale, _) = PetScale::of(&info);
        assert_eq!(scale.unit, DisplayUnit::SuvBw);
        assert!((scale.to_display(3377.522403) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn injection_datetime_wins_over_time() {
        let v = with(
            seed_like(),
            "00080031",
            json!({"vr": "TM", "Value": ["003000"]}),
        );
        let v = with(v, "00080032", json!({"vr": "TM", "Value": ["003000"]}));
        let v = pharma(
            v,
            "00181078",
            Some(json!({"vr": "DT", "Value": ["20261102233000"]})),
        );
        let info = info_of(v);
        assert!(!info.injection_time_only);
        assert_eq!(info.suv_bw().unwrap().decay_s, 3600.0);
    }

    #[test]
    fn injection_time_after_scan_without_date_is_unavailable() {
        let v = with(
            seed_like(),
            "00080031",
            json!({"vr": "TM", "Value": ["003000"]}),
        );
        let v = with(v, "00080032", json!({"vr": "TM", "Value": ["003000"]}));
        let v = pharma(
            v,
            "00181072",
            Some(json!({"vr": "TM", "Value": ["233000"]})),
        );
        assert_eq!(
            info_of(v).suv_bw().unwrap_err(),
            SuvUnavailable::InjectionAfterScan
        );
    }

    #[test]
    fn admin_decay_correction_does_not_decay_the_dose() {
        let v = with(
            seed_like(),
            "00541102",
            json!({"vr": "CS", "Value": ["ADMIN"]}),
        );
        let f = info_of(v).suv_bw().unwrap();
        assert_eq!(f.decayed_dose_bq, 370e6);
        assert!((f.factor - 75_000.0 / 370e6).abs() < 1e-15);
    }

    #[test]
    fn uncorrected_images_have_no_suv() {
        let v = with(
            seed_like(),
            "00280051",
            json!({"vr": "CS", "Value": ["DECY"]}),
        );
        assert_eq!(
            info_of(v).suv_bw().unwrap_err(),
            SuvUnavailable::NotCorrected
        );
        let v = with(
            seed_like(),
            "00280051",
            json!({"vr": "CS", "Value": ["ATTN"]}),
        );
        assert_eq!(
            info_of(v).suv_bw().unwrap_err(),
            SuvUnavailable::NotDecayCorrected
        );
        let v = with(
            seed_like(),
            "00541102",
            json!({"vr": "CS", "Value": ["NONE"]}),
        );
        let info = info_of(v);
        assert_eq!(
            info.suv_bw().unwrap_err(),
            SuvUnavailable::NotDecayCorrected
        );
        let (scale, _) = PetScale::of(&info);
        assert_eq!((scale.unit, scale.factor), (DisplayUnit::BqMl, 1.0));
    }

    #[test]
    fn ge_post_processed_series_uses_the_private_scan_time() {
        let v = with(
            seed_like(),
            "00080031",
            json!({"vr": "TM", "Value": ["120000"]}),
        );
        let v = with(
            v,
            "00090010",
            json!({"vr": "LO", "Value": ["GEMS_PETD_01"]}),
        );
        let v = with(
            v,
            "0009100D",
            json!({"vr": "DT", "Value": ["20261103110000"]}),
        );
        let f = info_of(v).suv_bw().unwrap();
        assert_eq!((f.reference, f.decay_s), (ScanReference::GePrivate, 3600.0));
    }

    #[test]
    fn ge_post_processed_series_falls_back_to_the_earliest_acquisition() {
        let v = with(
            seed_like(),
            "00080031",
            json!({"vr": "TM", "Value": ["120000"]}),
        );
        let f = info_of(v.clone()).suv_bw().unwrap();
        assert_eq!(
            (f.reference, f.decay_s),
            (ScanReference::EarliestAcquisition, 3600.0)
        );
        // The private time of another creator is not GE's.
        let v = with(v, "00090010", json!({"vr": "LO", "Value": ["OTHER"]}));
        let v = with(
            v,
            "0009100D",
            json!({"vr": "DT", "Value": ["20261103103000"]}),
        );
        assert_eq!(
            info_of(v).suv_bw().unwrap().reference,
            ScanReference::EarliestAcquisition
        );
    }

    #[test]
    fn earliest_acquisition_is_taken_over_all_instances() {
        let a = DicomJson::from_value(seed_like()).unwrap();
        let b = DicomJson::from_value(with(
            seed_like(),
            "00080032",
            json!({"vr": "TM", "Value": ["105000"]}),
        ))
        .unwrap();
        let info = PetInfo::from_dataset(&a, &[&a, &b]);
        assert_eq!(info.earliest_acquisition, date_time("20261103", "105000"));
        // The series time (11:00) follows the first acquisition (10:50).
        assert_eq!(
            info.suv_bw().unwrap().reference,
            ScanReference::EarliestAcquisition
        );
    }

    #[test]
    fn philips_counts_use_the_private_factor() {
        let v = with(
            seed_like(),
            "00541001",
            json!({"vr": "CS", "Value": ["CNTS"]}),
        );
        assert_eq!(
            info_of(v.clone()).suv_bw().unwrap_err(),
            SuvUnavailable::Units("CNTS".into())
        );
        let (scale, _) = PetScale::of(&info_of(v.clone()));
        assert_eq!(scale.unit, DisplayUnit::Counts);
        let v = with(
            v,
            "70530010",
            json!({"vr": "LO", "Value": ["Philips PET Private Group"]}),
        );
        let v = with(v, "70531000", json!({"vr": "DS", "Value": [0.000296]}));
        assert_eq!(info_of(v).suv_bw().unwrap().factor, 0.000296);
    }

    #[test]
    fn private_elements_of_unknown_vr_are_read() {
        let counts = |v: Value| {
            let v = with(v, "00541001", json!({"vr": "CS", "Value": ["CNTS"]}));
            with(
                v,
                "70530010",
                json!({"vr": "LO", "Value": ["Philips PET Private Group"]}),
            )
        };
        // Inline: the bytes of the DS text.
        use base64::Engine;
        let inline = base64::engine::general_purpose::STANDARD.encode(b"0.000296");
        let v = with(
            counts(seed_like()),
            "70531000",
            json!({"vr": "UN", "InlineBinary": inline}),
        );
        assert_eq!(info_of(v).suv_bw().unwrap().factor, 0.000296);
        // By reference, as Orthanc sends them: listed, then put back.
        let uri = |e: &str| format!("http://pacs/bulk/{e}");
        let v = with(
            counts(seed_like()),
            "70531000",
            json!({"vr": "UN", "BulkDataURI": uri("70531000")}),
        );
        let v = with(
            v,
            "70531009",
            json!({"vr": "UN", "BulkDataURI": uri("70531009")}),
        );
        let mut raw = DicomJson::from_value(v).unwrap();
        assert_eq!(
            PetInfo::from_dataset(&raw, &[&raw]).suv_bw().unwrap_err(),
            SuvUnavailable::Units("CNTS".into())
        );
        let wanted = private_bulk_elements(&raw);
        assert_eq!(
            wanted,
            vec![
                (Tag(0x7053, 0x1000), "DS", uri("70531000")),
                (Tag(0x7053, 0x1009), "DS", uri("70531009")),
            ]
        );
        assert!(set_private_text(
            &mut raw,
            Tag(0x7053, 0x1009),
            "DS",
            b"3.995183 "
        ));
        assert!(!set_private_text(
            &mut raw,
            Tag(0x7053, 0x1000),
            "DS",
            &[0x00, 0xFF, 0x01]
        ));
        let info = PetInfo::from_dataset(&raw, &[&raw]);
        assert_eq!(info.philips_activity_factor, Some(3.995183));
        assert_eq!(private_bulk_elements(&raw).len(), 1);
        assert!(set_private_text(
            &mut raw,
            Tag(0x7053, 0x1000),
            "DS",
            b"0.000296\0"
        ));
        assert_eq!(
            PetInfo::from_dataset(&raw, &[&raw])
                .suv_bw()
                .unwrap()
                .factor,
            0.000296
        );
        assert!(private_bulk_elements(&raw).is_empty());
        // No creator: nothing asked.
        let v = with(
            seed_like(),
            "70531000",
            json!({"vr": "UN", "BulkDataURI": uri("70531000")}),
        );
        assert!(private_bulk_elements(&DicomJson::from_value(v).unwrap()).is_empty());
    }

    #[test]
    fn philips_counts_use_the_activity_concentration_factor() {
        let bqml = info_of(seed_like()).suv_bw().unwrap();
        let v = with(
            seed_like(),
            "00541001",
            json!({"vr": "CS", "Value": ["CNTS"]}),
        );
        let v = with(
            v,
            "70530010",
            json!({"vr": "LO", "Value": ["Philips PET Private Group"]}),
        );
        let v = with(v, "70531009", json!({"vr": "DS", "Value": [3.995183]}));
        let info = info_of(v.clone());
        assert_eq!(info.bqml_factor(), Some(3.995183));
        // A count is 3.995183 Bq/ml: the SUV of the same series in BQML times it.
        let f = info.suv_bw().unwrap();
        assert!((f.factor - 3.995183 * bqml.factor).abs() < 1e-15);
        assert_eq!(f.decayed_dose_bq, bqml.decayed_dose_bq);
        // Without weight: no SUV, the values in Bq/ml.
        let info = info_of(without(v.clone(), "00101030"));
        assert_eq!(info.suv_bw().unwrap_err(), SuvUnavailable::MissingWeight);
        let (scale, _) = PetScale::of(&info);
        assert_eq!(
            scale,
            PetScale {
                unit: DisplayUnit::BqMl,
                factor: 3.995183
            }
        );
        // The SUV factor (7053,1000) wins when both are given.
        let v = with(v, "70531000", json!({"vr": "DS", "Value": [0.000296]}));
        assert_eq!(info_of(v).suv_bw().unwrap().factor, 0.000296);
        // Another creator's 1009 is not Philips'.
        let other = with(
            with(
                seed_like(),
                "00541001",
                json!({"vr": "CS", "Value": ["CNTS"]}),
            ),
            "70531009",
            json!({"vr": "DS", "Value": [3.995183]}),
        );
        assert_eq!(info_of(other).bqml_factor(), None);
    }

    #[test]
    fn gml_is_already_suv() {
        let v = with(
            seed_like(),
            "00541001",
            json!({"vr": "CS", "Value": ["GML"]}),
        );
        let v = without(v, "00101030");
        assert_eq!(info_of(v).suv_bw().unwrap().factor, 1.0);
    }

    #[test]
    fn implausible_values_make_suv_unavailable() {
        let weight = |w: f64| {
            info_of(with(
                seed_like(),
                "00101030",
                json!({"vr": "DS", "Value": [w]}),
            ))
        };
        assert_eq!(
            weight(0.0).suv_bw().unwrap_err(),
            SuvUnavailable::ImplausibleWeight(0.0)
        );
        assert_eq!(
            weight(500.0).suv_bw().unwrap_err(),
            SuvUnavailable::ImplausibleWeight(500.0)
        );
        assert_eq!(
            info_of(without(seed_like(), "00101030"))
                .suv_bw()
                .unwrap_err(),
            SuvUnavailable::MissingWeight
        );
        let dose = pharma(
            seed_like(),
            "00181074",
            Some(json!({"vr": "DS", "Value": [370]})),
        );
        assert_eq!(
            info_of(dose).suv_bw().unwrap_err(),
            SuvUnavailable::ImplausibleDose(370.0)
        );
        let no_dose = pharma(seed_like(), "00181074", None);
        assert_eq!(
            info_of(no_dose).suv_bw().unwrap_err(),
            SuvUnavailable::MissingDose
        );
        let half = pharma(
            seed_like(),
            "00181075",
            Some(json!({"vr": "DS", "Value": [0]})),
        );
        assert_eq!(
            info_of(half).suv_bw().unwrap_err(),
            SuvUnavailable::MissingHalfLife
        );
        let no_time = pharma(seed_like(), "00181072", None);
        assert_eq!(
            info_of(no_time).suv_bw().unwrap_err(),
            SuvUnavailable::MissingInjectionTime
        );
        let late = pharma(
            seed_like(),
            "00181078",
            Some(json!({"vr": "DT", "Value": ["20261102050000"]})),
        );
        assert_eq!(
            info_of(late).suv_bw().unwrap_err(),
            SuvUnavailable::TooLate(30.0)
        );
    }

    #[test]
    fn display_scale_falls_back_to_the_native_unit() {
        let (scale, suv) = PetScale::of(&info_of(without(seed_like(), "00101030")));
        assert!(suv.is_err());
        assert_eq!(
            (scale.unit.label(), scale.factor),
            ("Bq/ml".to_owned(), 1.0)
        );
        let (scale, _) = PetScale::of(&info_of(seed_like()));
        assert!((scale.to_display(scale.from_display(5.0)) - 5.0).abs() < 1e-12);
    }

    #[test]
    fn every_reason_has_a_french_text() {
        assert_eq!(
            SuvUnavailable::MissingWeight.to_string(),
            "poids du patient absent"
        );
        assert_eq!(
            SuvUnavailable::TooLate(30.0).to_string(),
            "acquisition plus de 24 h après l'injection (30 h)"
        );
    }
}
