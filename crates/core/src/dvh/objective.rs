//! Dose objectives checked on a DVH (« Moelle : Dmax < 45 Gy », « PTV :
//! D95% ≥ 57 Gy », « Poumons : V20Gy < 30 % »).
//!
//! Grammar (spaces allowed between the parts, case ignored, `,` or `.` as
//! decimal separator, nothing else accepted — an objective is never
//! guessed):
//!
//! ```text
//! objective = metric op limit
//! metric    = "Dmax" | "Dmin" | "Dmean" | "Dmoy"
//!           | "D" number ("%" | "cc" | "cm3" | "cm³")   dose received by that volume
//!           | "V" number ("Gy" | "cGy" | "%")           volume receiving that dose
//! op        = "<" | "<=" | "≤" | ">" | ">=" | "≥"
//! limit     = number unit   a dose (Gy, cGy, %) after a D metric,
//!                           a volume (%, cc, cm3, cm³) after a V metric
//! ```
//!
//! A dose in `%` is a share of the reference dose (the prescription, or the
//! dose the user typed); a volume in `%` a share of the structure's volume.
//! An objective that needs what is unknown (the reference dose, the volume
//! of the structure, an absolute dose) is not evaluable, and says why.

use std::fmt;

use super::Dvh;

/// A dose of an objective.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DoseSpec {
    /// In Gy (cGy are converted when read).
    Gy(f64),
    /// In % of the reference dose.
    Percent(f64),
}

/// A volume of an objective.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VolumeSpec {
    /// In % of the structure's volume.
    Percent(f64),
    /// In cm³.
    Cc(f64),
}

/// What an objective measures on the DVH.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Metric {
    Dmax,
    Dmin,
    Dmean,
    /// Dose received by at least that volume (`D95%`, `D2cc`).
    DoseAt(VolumeSpec),
    /// Volume receiving at least that dose (`V20Gy`, `V95%`).
    VolumeAt(DoseSpec),
}

impl Metric {
    /// Whether the metric is a dose (its limit is then a dose).
    pub fn is_dose(&self) -> bool {
        !matches!(self, Metric::VolumeAt(_))
    }
}

/// Comparison of an objective.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Lt,
    Le,
    Gt,
    Ge,
}

impl Op {
    fn holds(self, value: f64, limit: f64) -> bool {
        // Values read on a curve: a hair's breadth counts as equal.
        let eps = 1e-9 * limit.abs().max(1.0);
        match self {
            Op::Lt => value < limit - eps,
            Op::Le => value <= limit + eps,
            Op::Gt => value > limit + eps,
            Op::Ge => value >= limit - eps,
        }
    }

    /// Whether the objective is an upper bound.
    pub fn is_upper(self) -> bool {
        matches!(self, Op::Lt | Op::Le)
    }

    pub fn symbol(self) -> &'static str {
        match self {
            Op::Lt => "<",
            Op::Le => "≤",
            Op::Gt => ">",
            Op::Ge => "≥",
        }
    }
}

/// Limit of an objective: a dose after a dose metric, a volume after a
/// volume metric (`parse` guarantees it).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Limit {
    Dose(DoseSpec),
    Volume(VolumeSpec),
}

/// A dose objective.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Objective {
    pub metric: Metric,
    pub op: Op,
    pub limit: Limit,
}

/// Why a text is not an objective.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ObjectiveError {
    #[error("objectif vide")]
    Empty,
    #[error("mesure inconnue (Dmax, Dmin, Dmean, D95%, D2cc, V20Gy, V95%)")]
    UnknownMetric,
    #[error("nombre attendu")]
    Number,
    #[error("unité de volume attendue après D (%, cc)")]
    MetricVolumeUnit,
    #[error("unité de dose attendue après V (Gy, cGy, %)")]
    MetricDoseUnit,
    #[error("opérateur attendu (<, <=, >, >=)")]
    Operator,
    #[error("unité de dose attendue (Gy, cGy, %)")]
    LimitDoseUnit,
    #[error("unité de volume attendue (%, cc)")]
    LimitVolumeUnit,
    #[error("texte en trop après l'objectif")]
    Trailing,
    #[error("valeur hors limites")]
    OutOfRange,
}

impl ObjectiveError {
    /// French message (translated by the viewer).
    pub fn message(&self) -> &'static str {
        match self {
            ObjectiveError::Empty => "objectif vide",
            ObjectiveError::UnknownMetric => {
                "mesure inconnue (Dmax, Dmin, Dmean, D95%, D2cc, V20Gy, V95%)"
            }
            ObjectiveError::Number => "nombre attendu",
            ObjectiveError::MetricVolumeUnit => "unité de volume attendue après D (%, cc)",
            ObjectiveError::MetricDoseUnit => "unité de dose attendue après V (Gy, cGy, %)",
            ObjectiveError::Operator => "opérateur attendu (<, <=, >, >=)",
            ObjectiveError::LimitDoseUnit => "unité de dose attendue (Gy, cGy, %)",
            ObjectiveError::LimitVolumeUnit => "unité de volume attendue (%, cc)",
            ObjectiveError::Trailing => "texte en trop après l'objectif",
            ObjectiveError::OutOfRange => "valeur hors limites",
        }
    }
}

/// Reads a text after the grammar of the module.
pub fn parse(text: &str) -> Result<Objective, ObjectiveError> {
    let mut s = Scanner::new(text);
    if s.at_end() {
        return Err(ObjectiveError::Empty);
    }
    let metric = s.metric()?;
    s.skip_spaces();
    let op = s.op()?;
    s.skip_spaces();
    let limit = if metric.is_dose() {
        Limit::Dose(s.dose(ObjectiveError::LimitDoseUnit)?)
    } else {
        Limit::Volume(s.volume(ObjectiveError::LimitVolumeUnit)?)
    };
    s.skip_spaces();
    if !s.at_end() {
        return Err(ObjectiveError::Trailing);
    }
    let objective = Objective { metric, op, limit };
    if objective.in_range() {
        Ok(objective)
    } else {
        Err(ObjectiveError::OutOfRange)
    }
}

impl std::str::FromStr for Objective {
    type Err = ObjectiveError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        parse(s)
    }
}

impl Objective {
    /// Volumes in % within 0–100, a dose-at-volume above 0 %, every value
    /// finite and not negative.
    fn in_range(&self) -> bool {
        let dose_ok = |d: &DoseSpec| match *d {
            DoseSpec::Gy(v) | DoseSpec::Percent(v) => v.is_finite() && v >= 0.0,
        };
        let volume_ok = |v: &VolumeSpec| match *v {
            VolumeSpec::Percent(p) => p.is_finite() && (0.0..=100.0).contains(&p),
            VolumeSpec::Cc(c) => c.is_finite() && c >= 0.0,
        };
        let metric = match &self.metric {
            Metric::Dmax | Metric::Dmin | Metric::Dmean => true,
            Metric::DoseAt(v) => {
                volume_ok(v)
                    && match *v {
                        VolumeSpec::Percent(p) => p > 0.0,
                        VolumeSpec::Cc(c) => c > 0.0,
                    }
            }
            Metric::VolumeAt(d) => dose_ok(d),
        };
        let limit = match &self.limit {
            Limit::Dose(d) => dose_ok(d),
            Limit::Volume(v) => volume_ok(v),
        };
        metric && limit
    }
}

/// `value` with at most 3 decimals, trailing zeros dropped.
pub fn number_text(value: f64) -> String {
    let text = format!("{value:.3}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" {
        "0".into()
    } else {
        text.to_owned()
    }
}

impl fmt::Display for DoseSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DoseSpec::Gy(v) => write!(f, "{} Gy", number_text(*v)),
            DoseSpec::Percent(v) => write!(f, "{} %", number_text(*v)),
        }
    }
}

impl fmt::Display for VolumeSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VolumeSpec::Percent(v) => write!(f, "{} %", number_text(*v)),
            VolumeSpec::Cc(v) => write!(f, "{} cm³", number_text(*v)),
        }
    }
}

impl fmt::Display for Metric {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Metric::Dmax => f.write_str("Dmax"),
            Metric::Dmin => f.write_str("Dmin"),
            Metric::Dmean => f.write_str("Dmean"),
            Metric::DoseAt(VolumeSpec::Percent(v)) => write!(f, "D{}%", number_text(*v)),
            Metric::DoseAt(VolumeSpec::Cc(v)) => write!(f, "D{}cc", number_text(*v)),
            Metric::VolumeAt(DoseSpec::Gy(v)) => write!(f, "V{}Gy", number_text(*v)),
            Metric::VolumeAt(DoseSpec::Percent(v)) => write!(f, "V{}%", number_text(*v)),
        }
    }
}

impl fmt::Display for Objective {
    /// E.g. `D95% ≥ 57 Gy`, `V20Gy < 30 %`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} ", self.metric, self.op.symbol())?;
        match &self.limit {
            Limit::Dose(d) => write!(f, "{d}"),
            Limit::Volume(v) => write!(f, "{v}"),
        }
    }
}

struct Scanner<'a> {
    rest: &'a str,
}

impl<'a> Scanner<'a> {
    fn new(text: &'a str) -> Self {
        Scanner {
            rest: text.trim_matches(|c: char| c.is_whitespace()),
        }
    }

    fn at_end(&self) -> bool {
        self.rest.is_empty()
    }

    fn skip_spaces(&mut self) {
        self.rest = self.rest.trim_start();
    }

    /// Consumes the first of `words` the text starts with (case ignored).
    fn word(&mut self, words: &[&str]) -> Option<usize> {
        for (k, w) in words.iter().enumerate() {
            let n = w.len();
            if self.rest.len() >= n
                && self.rest.is_char_boundary(n)
                && self.rest[..n].to_lowercase() == w.to_lowercase()
            {
                self.rest = &self.rest[n..];
                return Some(k);
            }
        }
        None
    }

    fn number(&mut self) -> Result<f64, ObjectiveError> {
        let end = self
            .rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ','))
            .unwrap_or(self.rest.len());
        let digits = self.rest[..end].replace(',', ".");
        if digits.is_empty()
            || digits.starts_with('.')
            || digits.ends_with('.')
            || digits.matches('.').count() > 1
        {
            return Err(ObjectiveError::Number);
        }
        let value = digits.parse().map_err(|_| ObjectiveError::Number)?;
        self.rest = &self.rest[end..];
        Ok(value)
    }

    fn metric(&mut self) -> Result<Metric, ObjectiveError> {
        if let Some(k) = self.word(&["Dmax", "Dmin", "Dmean", "Dmoy"]) {
            return Ok([Metric::Dmax, Metric::Dmin, Metric::Dmean, Metric::Dmean][k]);
        }
        let kind = self.word(&["D", "V"]);
        if kind.is_some() && !self.rest.starts_with(|c: char| c.is_ascii_digit()) {
            return Err(ObjectiveError::UnknownMetric);
        }
        match kind {
            Some(0) => {
                let value = self.number()?;
                self.skip_spaces();
                Ok(Metric::DoseAt(
                    self.volume_unit(value, ObjectiveError::MetricVolumeUnit)?,
                ))
            }
            Some(_) => {
                let value = self.number()?;
                self.skip_spaces();
                Ok(Metric::VolumeAt(
                    self.dose_unit(value, ObjectiveError::MetricDoseUnit)?,
                ))
            }
            None => Err(ObjectiveError::UnknownMetric),
        }
    }

    fn op(&mut self) -> Result<Op, ObjectiveError> {
        match self.word(&["<=", "≤", ">=", "≥", "<", ">"]) {
            Some(0 | 1) => Ok(Op::Le),
            Some(2 | 3) => Ok(Op::Ge),
            Some(4) => Ok(Op::Lt),
            Some(_) => Ok(Op::Gt),
            None => Err(ObjectiveError::Operator),
        }
    }

    fn dose_unit(&mut self, value: f64, err: ObjectiveError) -> Result<DoseSpec, ObjectiveError> {
        match self.word(&["cGy", "Gy", "%"]) {
            Some(0) => Ok(DoseSpec::Gy(value / 100.0)),
            Some(1) => Ok(DoseSpec::Gy(value)),
            Some(_) => Ok(DoseSpec::Percent(value)),
            None => Err(err),
        }
    }

    fn volume_unit(
        &mut self,
        value: f64,
        err: ObjectiveError,
    ) -> Result<VolumeSpec, ObjectiveError> {
        match self.word(&["cc", "cm3", "cm³", "%"]) {
            Some(3) => Ok(VolumeSpec::Percent(value)),
            Some(_) => Ok(VolumeSpec::Cc(value)),
            None => Err(err),
        }
    }

    fn dose(&mut self, err: ObjectiveError) -> Result<DoseSpec, ObjectiveError> {
        let value = self.number()?;
        self.skip_spaces();
        self.dose_unit(value, err)
    }

    fn volume(&mut self, err: ObjectiveError) -> Result<VolumeSpec, ObjectiveError> {
        let value = self.number()?;
        self.skip_spaces();
        self.volume_unit(value, err)
    }
}

// ---------------------------------------------------------------------------
// Evaluation
// ---------------------------------------------------------------------------

/// What the doses of a DVH can be compared with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DoseContext {
    /// The DVH's doses are in Gy (else relative or unknown: nothing is
    /// evaluable).
    pub absolute: bool,
    /// The dose that is 100 %, in Gy: the prescription or the user's, never
    /// a maximum taken for want of a better one.
    pub reference_gy: Option<f64>,
}

/// Unit of the value and limit of an evaluation: the limit's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueUnit {
    Gy,
    /// % of the reference dose.
    DosePercent,
    /// % of the structure's volume.
    VolumePercent,
    Cc,
}

impl ValueUnit {
    pub fn symbol(self) -> &'static str {
        match self {
            ValueUnit::Gy => "Gy",
            ValueUnit::DosePercent | ValueUnit::VolumePercent => "%",
            ValueUnit::Cc => "cm³",
        }
    }
}

/// Where an objective stands on the chart (dose in Gy, volume in %).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Marker {
    /// A dose at a volume (`D95%`, `V20Gy`).
    Point { dose: f64, percent: f64 },
    /// A dose alone (`Dmax`, `Dmin`, `Dmean`).
    Dose { dose: f64 },
}

/// An evaluated objective.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Evaluation {
    /// Measured on the DVH, in `unit`.
    pub value: f64,
    /// The limit, in `unit`.
    pub limit: f64,
    pub unit: ValueUnit,
    /// How far the value is inside the limit (negative: beyond it), in
    /// `unit`.
    pub margin: f64,
    pub passed: bool,
    pub marker: Marker,
}

/// Why an objective cannot be evaluated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NotEvaluable {
    #[error("dose relative : objectif non évaluable")]
    NotAbsolute,
    #[error("pas de dose de prescription : saisir une dose de référence")]
    NoReference,
    #[error("volume de la structure inconnu")]
    NoVolume,
    #[error("structure plus petite que le volume de l'objectif")]
    VolumeTooSmall,
}

impl NotEvaluable {
    /// French message (translated by the viewer).
    pub fn message(&self) -> &'static str {
        match self {
            NotEvaluable::NotAbsolute => "dose relative : objectif non évaluable",
            NotEvaluable::NoReference => {
                "pas de dose de prescription : saisir une dose de référence"
            }
            NotEvaluable::NoVolume => "volume de la structure inconnu",
            NotEvaluable::VolumeTooSmall => "structure plus petite que le volume de l'objectif",
        }
    }
}

impl DoseContext {
    fn gy(&self, dose: DoseSpec) -> Result<f64, NotEvaluable> {
        match dose {
            DoseSpec::Gy(v) => Ok(v),
            DoseSpec::Percent(p) => self
                .reference_gy
                .filter(|r| r.is_finite() && *r > 0.0)
                .map(|r| r * p / 100.0)
                .ok_or(NotEvaluable::NoReference),
        }
    }
}

/// Volume of `dvh` in cm³, when known.
fn volume_cm3(dvh: &Dvh) -> Result<f64, NotEvaluable> {
    dvh.stats
        .volume_cm3
        .filter(|v| v.is_finite() && *v > 0.0)
        .ok_or(NotEvaluable::NoVolume)
}

/// Checks `objective` on `dvh`.
pub fn evaluate(
    objective: &Objective,
    dvh: &Dvh,
    context: &DoseContext,
) -> Result<Evaluation, NotEvaluable> {
    if !context.absolute {
        return Err(NotEvaluable::NotAbsolute);
    }
    let (value, limit, unit, marker) = match (objective.metric, objective.limit) {
        (metric, Limit::Dose(limit)) if metric.is_dose() => {
            let limit_gy = context.gy(limit)?;
            let (dose, percent) = match metric {
                Metric::Dmax => (dvh.stats.max, None),
                Metric::Dmin => (dvh.stats.min, None),
                Metric::Dmean => (dvh.stats.mean, None),
                Metric::DoseAt(volume) => {
                    let percent = match volume {
                        VolumeSpec::Percent(p) => p,
                        VolumeSpec::Cc(c) => {
                            let total = volume_cm3(dvh)?;
                            if c > total {
                                return Err(NotEvaluable::VolumeTooSmall);
                            }
                            c / total * 100.0
                        }
                    };
                    (dvh.dose_covering(percent), Some(percent))
                }
                Metric::VolumeAt(_) => unreachable!("a volume metric"),
            };
            let marker = match percent {
                Some(percent) => Marker::Point {
                    dose: limit_gy,
                    percent,
                },
                None => Marker::Dose { dose: limit_gy },
            };
            match limit {
                DoseSpec::Gy(_) => (dose, limit_gy, ValueUnit::Gy, marker),
                DoseSpec::Percent(p) => {
                    // `gy` succeeded: the reference is known.
                    let reference = limit_gy * 100.0 / p.max(f64::MIN_POSITIVE);
                    let reference = context.reference_gy.unwrap_or(reference);
                    (dose * 100.0 / reference, p, ValueUnit::DosePercent, marker)
                }
            }
        }
        (Metric::VolumeAt(dose), Limit::Volume(limit)) => {
            let dose_gy = context.gy(dose)?;
            let percent = dvh.percent_at(dose_gy);
            match limit {
                VolumeSpec::Percent(l) => (
                    percent,
                    l,
                    ValueUnit::VolumePercent,
                    Marker::Point {
                        dose: dose_gy,
                        percent: l,
                    },
                ),
                VolumeSpec::Cc(l) => {
                    let total = volume_cm3(dvh)?;
                    (
                        percent * total / 100.0,
                        l,
                        ValueUnit::Cc,
                        Marker::Point {
                            dose: dose_gy,
                            percent: l / total * 100.0,
                        },
                    )
                }
            }
        }
        // `parse` pairs dose metrics with dose limits.
        _ => return Err(NotEvaluable::NotAbsolute),
    };
    let margin = if objective.op.is_upper() {
        limit - value
    } else {
        value - limit
    };
    Ok(Evaluation {
        value,
        limit,
        unit,
        margin,
        passed: objective.op.holds(value, limit),
        marker,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dvh::{DvhStats, compute};
    use crate::geometry::Vec3;
    use crate::rtstruct::testing::phantom_geometry;

    fn ok(text: &str) -> Objective {
        parse(text).unwrap_or_else(|e| panic!("{text}: {e}"))
    }

    #[test]
    fn the_usual_notations_are_read() {
        assert_eq!(
            ok("Dmax<45Gy"),
            Objective {
                metric: Metric::Dmax,
                op: Op::Lt,
                limit: Limit::Dose(DoseSpec::Gy(45.0)),
            }
        );
        assert_eq!(ok("dmoy <= 20 gy").metric, Metric::Dmean);
        assert_eq!(
            ok("Dmean ≤ 2000 cGy").limit,
            Limit::Dose(DoseSpec::Gy(20.0))
        );
        assert_eq!(
            ok("V20Gy<30%"),
            Objective {
                metric: Metric::VolumeAt(DoseSpec::Gy(20.0)),
                op: Op::Lt,
                limit: Limit::Volume(VolumeSpec::Percent(30.0)),
            }
        );
        assert_eq!(
            ok("D95%>=57Gy"),
            Objective {
                metric: Metric::DoseAt(VolumeSpec::Percent(95.0)),
                op: Op::Ge,
                limit: Limit::Dose(DoseSpec::Gy(57.0)),
            }
        );
        assert_eq!(
            ok(" D2cc < 50 Gy ").metric,
            Metric::DoseAt(VolumeSpec::Cc(2.0))
        );
        assert_eq!(
            ok("D0,5cm3<50Gy").metric,
            Metric::DoseAt(VolumeSpec::Cc(0.5))
        );
        assert_eq!(
            ok("V95% ≥ 98%"),
            Objective {
                metric: Metric::VolumeAt(DoseSpec::Percent(95.0)),
                op: Op::Ge,
                limit: Limit::Volume(VolumeSpec::Percent(98.0)),
            }
        );
        assert_eq!(ok("V5Gy>10cc").limit, Limit::Volume(VolumeSpec::Cc(10.0)));
        assert_eq!(ok("V107%<2cm³").op, Op::Lt);
        assert_eq!(
            ok("D98% > 95 %").limit,
            Limit::Dose(DoseSpec::Percent(95.0))
        );
    }

    #[test]
    fn objectives_are_shown_in_one_form() {
        assert_eq!(ok("dmax<4500cgy").to_string(), "Dmax < 45 Gy");
        assert_eq!(ok("D95%>=57.5Gy").to_string(), "D95% ≥ 57.5 Gy");
        assert_eq!(ok("V20Gy<=30%").to_string(), "V20Gy ≤ 30 %");
        assert_eq!(ok("D2cm3>1,25Gy").to_string(), "D2cc > 1.25 Gy");
        assert_eq!(ok("v2gy>1,25cm3").to_string(), "V2Gy > 1.25 cm³");
        assert_eq!(number_text(0.0), "0");
        assert_eq!(number_text(1.0 / 3.0), "0.333");
    }

    #[test]
    fn anything_else_is_refused_with_its_reason() {
        use ObjectiveError::*;
        for (text, err) in [
            ("", Empty),
            ("   ", Empty),
            ("Dmed<20Gy", UnknownMetric),
            ("V<20Gy", UnknownMetric),
            ("Mean<20Gy", UnknownMetric),
            ("D95<57Gy", MetricVolumeUnit),
            ("V20<30%", MetricDoseUnit),
            ("D95%=57Gy", Operator),
            ("Dmax 45Gy", Operator),
            ("Dmax<45", LimitDoseUnit),
            ("Dmax<45cc", LimitDoseUnit),
            ("V20Gy<30Gy", LimitVolumeUnit),
            ("Dmax<45Gy!", Trailing),
            ("Dmax<45Gy et plus", Trailing),
            ("Dmax<4.5.1Gy", Number),
            ("Dmax<.5Gy", Number),
            ("D120%<45Gy", OutOfRange),
            ("D0%<45Gy", OutOfRange),
            ("V20Gy<130%", OutOfRange),
            ("Dmax<Gy", Number),
        ] {
            assert_eq!(parse(text), Err(err), "{text}");
        }
        assert!(!parse("x").unwrap_err().message().is_empty());
    }

    /// The seed's cone: 66 Gy at (0, 0, 64), 0.5 Gy/mm.
    fn cone(p: Vec3) -> Option<f64> {
        let r = (p - Vec3::new(0.0, 0.0, 64.0)).norm();
        Some((66.0 - 0.5 * r).max(0.0))
    }

    fn gtv() -> Dvh {
        compute(phantom_geometry().roi(2).unwrap(), cone).unwrap()
    }

    const GY: DoseContext = DoseContext {
        absolute: true,
        reference_gy: Some(60.0),
    };

    fn eval(text: &str, dvh: &Dvh, context: &DoseContext) -> Result<Evaluation, NotEvaluable> {
        evaluate(&ok(text), dvh, context)
    }

    #[test]
    fn objectives_of_the_seeded_gtv() {
        // GTV: a ball of radius 30 mm in the cone, D = 66 − r/2 inside; the
        // share receiving at least d is ((66 − d) / 15)³.
        let dvh = gtv();
        let d95 = 66.0 - 15.0 * 0.95f64.cbrt();
        let e = eval("D95%>=50Gy", &dvh, &GY).unwrap();
        assert!(e.passed);
        assert_eq!((e.limit, e.unit), (50.0, ValueUnit::Gy));
        assert!((e.value - d95).abs() < 0.3, "{e:?}");
        assert!((e.margin - (d95 - 50.0)).abs() < 0.3);
        assert_eq!(
            e.marker,
            Marker::Point {
                dose: 50.0,
                percent: 95.0
            }
        );
        // In % of the 60 Gy prescription.
        let e = eval("D95%>=95%", &dvh, &GY).unwrap();
        assert!(!e.passed);
        assert_eq!(e.unit, ValueUnit::DosePercent);
        assert!((e.value - d95 / 60.0 * 100.0).abs() < 0.5, "{e:?}");
        assert_eq!(
            e.marker,
            Marker::Point {
                dose: 57.0,
                percent: 95.0
            }
        );
        // Dmax ≈ 66 Gy.
        let e = eval("Dmax<60Gy", &dvh, &GY).unwrap();
        assert!(!e.passed && e.margin < -5.0);
        assert_eq!(e.marker, Marker::Dose { dose: 60.0 });
        assert!(eval("Dmean<=55Gy", &dvh, &GY).unwrap().passed);
        assert!(eval("Dmin>50Gy", &dvh, &GY).unwrap().passed);
        // V60Gy = (6/15)³ = 6.4 %.
        let e = eval("V60Gy<10%", &dvh, &GY).unwrap();
        assert!(e.passed && (e.value - 6.4).abs() < 1.5, "{e:?}");
        let e = eval("V100%<10%", &dvh, &GY).unwrap();
        assert!((e.value - 6.4).abs() < 1.5, "{e:?}");
        // In cm³: the ball holds 113 cm³.
        let volume = dvh.stats.volume_cm3.unwrap();
        let e = eval("V60Gy<10cc", &dvh, &GY).unwrap();
        assert_eq!(e.unit, ValueUnit::Cc);
        assert!((e.value - 0.064 * volume).abs() < 1.5, "{e:?}");
        match e.marker {
            Marker::Point { dose, percent } => {
                assert_eq!(dose, 60.0);
                assert!((percent - 1000.0 / volume).abs() < 1e-9);
            }
            other => panic!("{other:?}"),
        }
        // D2cc: the dose of the innermost 2 cm³.
        let e = eval("D2cc<66Gy", &dvh, &GY).unwrap();
        let r = (2.0 / volume).cbrt() * 15.0;
        assert!((e.value - (66.0 - r)).abs() < 0.5, "{e:?}");
        assert_eq!(
            eval("D200cc<66Gy", &dvh, &GY),
            Err(NotEvaluable::VolumeTooSmall)
        );
    }

    #[test]
    fn what_is_unknown_makes_an_objective_not_evaluable() {
        let dvh = gtv();
        let no_reference = DoseContext {
            absolute: true,
            reference_gy: None,
        };
        assert_eq!(
            eval("D95%>=95%", &dvh, &no_reference),
            Err(NotEvaluable::NoReference)
        );
        assert_eq!(
            eval("V95%>=98%", &dvh, &no_reference),
            Err(NotEvaluable::NoReference)
        );
        assert!(eval("D95%>=50Gy", &dvh, &no_reference).is_ok());
        let relative = DoseContext {
            absolute: false,
            reference_gy: Some(60.0),
        };
        assert_eq!(
            eval("Dmax<45Gy", &dvh, &relative),
            Err(NotEvaluable::NotAbsolute)
        );
        let no_volume = Dvh {
            stats: DvhStats {
                volume_cm3: None,
                ..dvh.stats
            },
            ..dvh.clone()
        };
        assert_eq!(
            eval("D2cc<50Gy", &no_volume, &GY),
            Err(NotEvaluable::NoVolume)
        );
        assert_eq!(
            eval("V20Gy<5cc", &no_volume, &GY),
            Err(NotEvaluable::NoVolume)
        );
        assert!(eval("V20Gy<5%", &no_volume, &GY).is_ok());
        assert!(!NotEvaluable::NoVolume.message().is_empty());
    }

    #[test]
    fn bounds_are_inclusive_or_strict_as_written() {
        let dvh = Dvh {
            dose: vec![0.0, 10.0, 20.0],
            percent: vec![100.0, 50.0, 0.0],
            stats: DvhStats {
                volume_cm3: Some(10.0),
                min: 0.0,
                mean: 10.0,
                max: 20.0,
                d98: 0.2,
                d95: 0.5,
                d50: 10.0,
                d2: 19.6,
            },
        };
        assert!(eval("Dmax<=20Gy", &dvh, &GY).unwrap().passed);
        assert!(!eval("Dmax<20Gy", &dvh, &GY).unwrap().passed);
        assert!(eval("V10Gy>=50%", &dvh, &GY).unwrap().passed);
        assert!(!eval("V10Gy>50%", &dvh, &GY).unwrap().passed);
        assert_eq!(eval("V10Gy>=5cc", &dvh, &GY).unwrap().value, 5.0);
        assert_eq!(eval("Dmax<=25Gy", &dvh, &GY).unwrap().margin, 5.0);
        assert_eq!(eval("Dmin>=2Gy", &dvh, &GY).unwrap().margin, -2.0);
    }
}
