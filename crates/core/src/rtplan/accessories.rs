//! Accessories of an RT Plan beam that shape its field beside the beam limiting devices
//! (PS3.3 C.8.8.14): its applicator (Applicator Sequence, one item, with its Applicator
//! Geometry Sequence: shape and opening in the beam limiting device system, the plane of the
//! opening not fixed by the standard) and its blocks (Block Sequence: APERTURE or SHIELDING,
//! a closed polygon projected onto the isocentre plane, mm, beam limiting device system).
//! Read at the beam level; the block points come out of the plan's budget of position values
//! (`devices::MAX_POSITION_VALUES`). Never a guess: an opening or an outline that cannot be
//! read is absent (`Applicator::shape`, `Block::outline` empty), never completed. The writer
//! only serves the seed and tests.

use dicom_core::VR;
use dicom_dictionary_std::tags;
use dicom_object::InMemDicomObject;

use super::{int, items, number, text};
use crate::seg::encode::{Element, decimals, item, lo, sequence, text as element};

/// Sides of the polygon a circular applicator is drawn and cut with: its vertices on the
/// circle, the area short of the disc's by `1 − sin(2π/n) / (2π/n)` = 0.16 % (said).
pub const CIRCLE_SIDES: usize = 64;

/// Applicator Type (300A,0109), Defined Terms of PS3.3 C.8.8.14 and C.8.8.25.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplicatorType {
    ElectronSquare,
    ElectronRect,
    ElectronCirc,
    ElectronShort,
    /// Open (dummy) electron applicator.
    ElectronOpen,
    PhotonSquare,
    PhotonRect,
    PhotonCirc,
    Intraoperative,
    /// Stereotactic applicator (deprecated).
    Stereotactic,
    IonSquare,
    IonRect,
    IonCirc,
    IonShort,
    IonOpen,
    /// Any other value, as written (empty when absent).
    Other(String),
}

impl ApplicatorType {
    const TERMS: [(&'static str, ApplicatorType); 15] = [
        ("ELECTRON_SQUARE", ApplicatorType::ElectronSquare),
        ("ELECTRON_RECT", ApplicatorType::ElectronRect),
        ("ELECTRON_CIRC", ApplicatorType::ElectronCirc),
        ("ELECTRON_SHORT", ApplicatorType::ElectronShort),
        ("ELECTRON_OPEN", ApplicatorType::ElectronOpen),
        ("PHOTON_SQUARE", ApplicatorType::PhotonSquare),
        ("PHOTON_RECT", ApplicatorType::PhotonRect),
        ("PHOTON_CIRC", ApplicatorType::PhotonCirc),
        ("INTRAOPERATIVE", ApplicatorType::Intraoperative),
        ("STEREOTACTIC", ApplicatorType::Stereotactic),
        ("ION_SQUARE", ApplicatorType::IonSquare),
        ("ION_RECT", ApplicatorType::IonRect),
        ("ION_CIRC", ApplicatorType::IonCirc),
        ("ION_SHORT", ApplicatorType::IonShort),
        ("ION_OPEN", ApplicatorType::IonOpen),
    ];

    pub fn parse(value: &str) -> ApplicatorType {
        let value = value.trim().to_ascii_uppercase();
        Self::TERMS
            .iter()
            .find(|(key, _)| *key == value)
            .map_or(ApplicatorType::Other(value), |(_, kind)| kind.clone())
    }

    /// The DICOM value.
    pub fn key(&self) -> &str {
        match self {
            ApplicatorType::Other(value) => value,
            kind => Self::TERMS
                .iter()
                .find(|(_, k)| k == kind)
                .map_or("", |(key, _)| key),
        }
    }
}

/// Applicator Aperture Shape (300A,0432) with its opening (mm, beam limiting device system),
/// symmetrical about the central axis.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ApplicatorShape {
    /// `SYM_SQUARE`: the side of the square (Applicator Opening).
    Square(f64),
    /// `SYM_RECTANGLE`: along X and Y (Applicator Opening X, Y).
    Rectangle(f64, f64),
    /// `SYM_CIRCULAR`: the diameter (Applicator Opening).
    Circle(f64),
}

impl ApplicatorShape {
    /// The opening as a counter-clockwise polygon centred on the axis (mm, X_b and Y_b): the
    /// four corners of a square or a rectangle, `CIRCLE_SIDES` vertices on a circle (the first
    /// one on +X_b).
    pub fn polygon(&self) -> Vec<[f64; 2]> {
        let rectangle = |x: f64, y: f64| {
            let (x, y) = (x / 2.0, y / 2.0);
            vec![[-x, -y], [x, -y], [x, y], [-x, y]]
        };
        match *self {
            ApplicatorShape::Square(a) => rectangle(a, a),
            ApplicatorShape::Rectangle(x, y) => rectangle(x, y),
            ApplicatorShape::Circle(d) => (0..CIRCLE_SIDES)
                .map(|k| {
                    let t = std::f64::consts::TAU * k as f64 / CIRCLE_SIDES as f64;
                    [d / 2.0 * t.cos(), d / 2.0 * t.sin()]
                })
                .collect(),
        }
    }

    /// Whether it is drawn as a polygon of `CIRCLE_SIDES` sides.
    pub fn is_circle(&self) -> bool {
        matches!(self, ApplicatorShape::Circle(_))
    }
}

/// The applicator of a beam (the only item of its Applicator Sequence).
#[derive(Debug, Clone, PartialEq)]
pub struct Applicator {
    pub id: String,
    pub kind: ApplicatorType,
    pub description: String,
    /// Its opening (Applicator Geometry Sequence); `None` when not given or unreadable (an
    /// unknown shape, a missing or non-positive opening, more than one item).
    pub shape: Option<ApplicatorShape>,
    /// Source to Applicator Mounting Position Distance (mm): where it is mounted, not the
    /// plane of its opening.
    pub mounting_distance: Option<f64>,
}

/// Block Type (300A,00F8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockType {
    /// Blocking material outside the contour: an aperture (the insert of an electron beam).
    Aperture,
    /// Blocking material inside the contour.
    Shielding,
    /// Any other value, as written (empty when absent).
    Other(String),
}

impl BlockType {
    pub fn parse(value: &str) -> BlockType {
        match value.trim().to_ascii_uppercase().as_str() {
            "APERTURE" => BlockType::Aperture,
            "SHIELDING" => BlockType::Shielding,
            other => BlockType::Other(other.to_owned()),
        }
    }

    pub fn key(&self) -> &str {
        match self {
            BlockType::Aperture => "APERTURE",
            BlockType::Shielding => "SHIELDING",
            BlockType::Other(value) => value,
        }
    }
}

/// One item of the Block Sequence of a beam.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub number: Option<i32>,
    pub name: String,
    pub kind: BlockType,
    /// Block Divergence: `PRESENT` (edges shaped for the divergence), `ABSENT`; `None`
    /// otherwise. The shape of its edges, no effect on its outline.
    pub divergence: Option<bool>,
    /// Source to Block Tray Distance (mm).
    pub tray_distance: Option<f64>,
    /// Block Data: the closed polygon of its edge (the first vertex not repeated), projected
    /// onto the isocentre plane, mm, beam limiting device system; empty when not given or
    /// unreadable (fewer than three points, a count other than Block Number of Points, a value
    /// that is not a finite number, beyond the plan's budget).
    pub outline: Vec<[f64; 2]>,
}

/// The accessories of a beam that shape its field.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Accessories {
    /// The only item of its Applicator Sequence; `None` without one, or with more than one
    /// (PS3.3 permits a single item: which one is meant is unknown).
    pub applicator: Option<Applicator>,
    /// Items of its Applicator Sequence (more than one: `applicator` is `None`, and a photon
    /// field cut by it unknown). Read only: the writer writes `applicator`.
    pub applicator_items: usize,
    /// Its Block Sequence, in order.
    pub blocks: Vec<Block>,
}

fn positive(value: Option<f64>) -> Option<f64> {
    value.filter(|v| v.is_finite() && *v > 0.0)
}

/// The opening of an Applicator Geometry Sequence item.
fn read_shape(applicator: &InMemDicomObject) -> Option<ApplicatorShape> {
    let [geometry] = items(applicator, tags::APPLICATOR_GEOMETRY_SEQUENCE) else {
        return None;
    };
    let opening = |tag| positive(number(geometry, tag));
    let shape = text(geometry, tags::APPLICATOR_APERTURE_SHAPE)?;
    match shape.trim().to_ascii_uppercase().as_str() {
        "SYM_SQUARE" => opening(tags::APPLICATOR_OPENING).map(ApplicatorShape::Square),
        "SYM_CIRCULAR" => opening(tags::APPLICATOR_OPENING).map(ApplicatorShape::Circle),
        "SYM_RECTANGLE" => Some(ApplicatorShape::Rectangle(
            opening(tags::APPLICATOR_OPENING_X)?,
            opening(tags::APPLICATOR_OPENING_Y)?,
        )),
        _ => None,
    }
}

/// The outline of a Block Sequence item: `2 × Block Number of Points` finite values, at least
/// three points, within what is left of `budget` (taken from it); else empty.
fn read_outline(block: &InMemDicomObject, budget: &mut usize) -> Vec<[f64; 2]> {
    let Some(points) = int(block, tags::BLOCK_NUMBER_OF_POINTS)
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| *n >= 3)
    else {
        return Vec::new();
    };
    let Some(values) = text(block, tags::BLOCK_DATA).and_then(|t| {
        t.split('\\')
            .map(|v| v.trim().parse::<f64>().ok().filter(|v| v.is_finite()))
            .collect::<Option<Vec<f64>>>()
    }) else {
        return Vec::new();
    };
    if values.len() != 2 * points || values.len() > *budget {
        return Vec::new();
    }
    *budget -= values.len();
    values.as_chunks::<2>().0.to_vec()
}

/// The applicator and the blocks of a beam (`ion`: an Ion Beam Sequence item, whose blocks
/// are in its Ion Block Sequence, not read), the block points out of `budget`.
pub(super) fn read(beam: &InMemDicomObject, ion: bool, budget: &mut usize) -> Accessories {
    let applicators = items(beam, tags::APPLICATOR_SEQUENCE);
    let applicator = match applicators {
        [a] => Some(Applicator {
            id: text(a, tags::APPLICATOR_ID).unwrap_or_default(),
            kind: ApplicatorType::parse(&text(a, tags::APPLICATOR_TYPE).unwrap_or_default()),
            description: text(a, tags::APPLICATOR_DESCRIPTION).unwrap_or_default(),
            shape: read_shape(a),
            mounting_distance: positive(number(
                a,
                tags::SOURCE_TO_APPLICATOR_MOUNTING_POSITION_DISTANCE,
            )),
        }),
        _ => None,
    };
    let blocks = if ion {
        Vec::new()
    } else {
        items(beam, tags::BLOCK_SEQUENCE)
            .iter()
            .map(|b| Block {
                number: int(b, tags::BLOCK_NUMBER),
                name: text(b, tags::BLOCK_NAME).unwrap_or_default(),
                kind: BlockType::parse(&text(b, tags::BLOCK_TYPE).unwrap_or_default()),
                divergence: text(b, tags::BLOCK_DIVERGENCE).and_then(|d| {
                    match d.trim().to_ascii_uppercase().as_str() {
                        "PRESENT" => Some(true),
                        "ABSENT" => Some(false),
                        _ => None,
                    }
                }),
                tray_distance: number(b, tags::SOURCE_TO_BLOCK_TRAY_DISTANCE),
                outline: read_outline(b, budget),
            })
            .collect()
    };
    Accessories {
        applicator,
        applicator_items: applicators.len(),
        blocks,
    }
}

/// The Applicator Sequence of `applicator` (seed, tests).
pub(super) fn applicator_sequence(applicator: &Applicator) -> Element {
    let mut e = vec![
        element(tags::APPLICATOR_ID, VR::SH, &applicator.id),
        element(tags::APPLICATOR_TYPE, VR::CS, applicator.kind.key()),
    ];
    if let Some(shape) = applicator.shape {
        let mut g = Vec::new();
        match shape {
            ApplicatorShape::Square(a) => {
                g.push(element(
                    tags::APPLICATOR_APERTURE_SHAPE,
                    VR::CS,
                    "SYM_SQUARE",
                ));
                g.push(decimals(tags::APPLICATOR_OPENING, &[a]));
            }
            ApplicatorShape::Circle(d) => {
                g.push(element(
                    tags::APPLICATOR_APERTURE_SHAPE,
                    VR::CS,
                    "SYM_CIRCULAR",
                ));
                g.push(decimals(tags::APPLICATOR_OPENING, &[d]));
            }
            ApplicatorShape::Rectangle(x, y) => {
                g.push(element(
                    tags::APPLICATOR_APERTURE_SHAPE,
                    VR::CS,
                    "SYM_RECTANGLE",
                ));
                g.push(decimals(tags::APPLICATOR_OPENING_X, &[x]));
                g.push(decimals(tags::APPLICATOR_OPENING_Y, &[y]));
            }
        }
        e.push(sequence(tags::APPLICATOR_GEOMETRY_SEQUENCE, vec![item(g)]));
    }
    if let Some(d) = applicator.mounting_distance {
        e.push(decimals(
            tags::SOURCE_TO_APPLICATOR_MOUNTING_POSITION_DISTANCE,
            &[d],
        ));
    }
    if !applicator.description.is_empty() {
        e.push(lo(tags::APPLICATOR_DESCRIPTION, &applicator.description));
    }
    sequence(tags::APPLICATOR_SEQUENCE, vec![item(e)])
}

/// The Block Sequence of `blocks` (none when empty; seed, tests).
pub(super) fn block_sequence(blocks: &[Block]) -> Option<Element> {
    (!blocks.is_empty()).then(|| {
        sequence(
            tags::BLOCK_SEQUENCE,
            blocks
                .iter()
                .map(|b| {
                    let mut e = vec![
                        element(
                            tags::BLOCK_NUMBER,
                            VR::IS,
                            &b.number.unwrap_or(1).to_string(),
                        ),
                        element(tags::BLOCK_TYPE, VR::CS, b.kind.key()),
                        element(
                            tags::BLOCK_DIVERGENCE,
                            VR::CS,
                            match b.divergence {
                                Some(false) => "ABSENT",
                                _ => "PRESENT",
                            },
                        ),
                        element(
                            tags::BLOCK_NUMBER_OF_POINTS,
                            VR::IS,
                            &b.outline.len().to_string(),
                        ),
                        decimals(
                            tags::BLOCK_DATA,
                            &b.outline.iter().flatten().copied().collect::<Vec<_>>(),
                        ),
                    ];
                    if let Some(d) = b.tray_distance {
                        e.push(decimals(tags::SOURCE_TO_BLOCK_TRAY_DISTANCE, &[d]));
                    }
                    if !b.name.is_empty() {
                        e.push(lo(tags::BLOCK_NAME, &b.name));
                    }
                    item(e)
                })
                .collect(),
        )
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// An Applicator Sequence item of `shape` (raw texts: `None` leaves the element out).
    fn applicator_item(
        shape: &str,
        opening: Option<&str>,
        xy: Option<(&str, &str)>,
    ) -> InMemDicomObject {
        let mut g = vec![element(tags::APPLICATOR_APERTURE_SHAPE, VR::CS, shape)];
        if let Some(o) = opening {
            g.push(element(tags::APPLICATOR_OPENING, VR::DS, o));
        }
        if let Some((x, y)) = xy {
            g.push(element(tags::APPLICATOR_OPENING_X, VR::DS, x));
            g.push(element(tags::APPLICATOR_OPENING_Y, VR::DS, y));
        }
        item([
            element(tags::APPLICATOR_ID, VR::SH, "A10"),
            element(tags::APPLICATOR_TYPE, VR::CS, "ELECTRON_SQUARE"),
            element(tags::APPLICATOR_DESCRIPTION, VR::LO, "Cône 10"),
            element(
                tags::SOURCE_TO_APPLICATOR_MOUNTING_POSITION_DISTANCE,
                VR::DS,
                "950",
            ),
            sequence(tags::APPLICATOR_GEOMETRY_SEQUENCE, vec![item(g)]),
        ])
    }

    fn beam_with(elements: Vec<Element>) -> InMemDicomObject {
        item(elements)
    }

    fn applicator_of(a: InMemDicomObject) -> Option<Applicator> {
        let beam = beam_with(vec![sequence(tags::APPLICATOR_SEQUENCE, vec![a])]);
        let mut budget = usize::MAX;
        read(&beam, false, &mut budget).applicator
    }

    /// A Block Sequence item (raw texts).
    pub(crate) fn block_item(kind: &str, points: &str, data: &str) -> InMemDicomObject {
        item([
            element(tags::BLOCK_NUMBER, VR::IS, "3"),
            element(tags::BLOCK_NAME, VR::LO, "Insert 6"),
            element(tags::BLOCK_TYPE, VR::CS, kind),
            element(tags::BLOCK_DIVERGENCE, VR::CS, "ABSENT"),
            element(tags::SOURCE_TO_BLOCK_TRAY_DISTANCE, VR::DS, "950"),
            element(tags::BLOCK_NUMBER_OF_POINTS, VR::IS, points),
            element(tags::BLOCK_DATA, VR::DS, data),
        ])
    }

    #[test]
    fn applicator_shapes_are_read() {
        let a = applicator_of(applicator_item("SYM_SQUARE", Some("100"), None)).unwrap();
        assert_eq!(a.id, "A10");
        assert_eq!(a.kind, ApplicatorType::ElectronSquare);
        assert_eq!(a.kind.key(), "ELECTRON_SQUARE");
        assert_eq!(a.description, "Cône 10");
        assert_eq!(a.mounting_distance, Some(950.0));
        assert_eq!(a.shape, Some(ApplicatorShape::Square(100.0)));
        assert_eq!(
            a.shape.unwrap().polygon(),
            vec![[-50.0, -50.0], [50.0, -50.0], [50.0, 50.0], [-50.0, 50.0]]
        );
        let r = applicator_of(applicator_item("SYM_RECTANGLE", None, Some(("100", "60"))));
        let r = r.unwrap().shape.unwrap();
        assert_eq!(r, ApplicatorShape::Rectangle(100.0, 60.0));
        assert_eq!(r.polygon()[2], [50.0, 30.0]);
        let c = applicator_of(applicator_item("sym_circular ", Some("60"), None));
        let c = c.unwrap().shape.unwrap();
        assert_eq!(c, ApplicatorShape::Circle(60.0));
        assert!(c.is_circle());
        let ring = c.polygon();
        assert_eq!(ring.len(), CIRCLE_SIDES);
        assert_eq!(ring[0], [30.0, 0.0]);
        assert!(ring.iter().all(|p| (p[0].hypot(p[1]) - 30.0).abs() < 1e-12));
        // Unreadable openings: no shape, the applicator stays.
        for (shape, opening, xy) in [
            ("SYM_SQUARE", None, None),
            ("SYM_SQUARE", Some("0"), None),
            ("SYM_CIRCULAR", Some("-60"), None),
            ("SYM_CIRCULAR", Some("abc"), None),
            ("SYM_RECTANGLE", Some("100"), None),
            ("SYM_RECTANGLE", None, Some(("100", "nan"))),
            ("SYM_TRIANGLE", Some("100"), None),
        ] {
            let a = applicator_of(applicator_item(shape, opening, xy)).unwrap();
            assert_eq!(a.shape, None, "{shape} {opening:?} {xy:?}");
            assert_eq!(a.id, "A10");
        }
        // No geometry: no shape. Other types kept as written.
        let a = applicator_of(item([
            element(tags::APPLICATOR_ID, VR::SH, "OPEN"),
            element(tags::APPLICATOR_TYPE, VR::CS, "electron_open"),
        ]))
        .unwrap();
        assert_eq!((a.kind, a.shape), (ApplicatorType::ElectronOpen, None));
        assert_eq!(
            ApplicatorType::parse("CONE_X"),
            ApplicatorType::Other("CONE_X".into())
        );
        assert_eq!(ApplicatorType::parse("CONE_X").key(), "CONE_X");
        // Two applicators: which one is unknown.
        let two = beam_with(vec![sequence(
            tags::APPLICATOR_SEQUENCE,
            vec![
                applicator_item("SYM_SQUARE", Some("100"), None),
                applicator_item("SYM_SQUARE", Some("150"), None),
            ],
        )]);
        assert_eq!(read(&two, false, &mut 100).applicator, None);
        assert_eq!(
            read(&beam_with(Vec::new()), false, &mut 100),
            Accessories::default()
        );
    }

    #[test]
    fn blocks_are_read_with_their_outline() {
        let beam = beam_with(vec![sequence(
            tags::BLOCK_SEQUENCE,
            vec![
                block_item("APERTURE", "4", "-20\\-10\\20\\-10\\20\\10\\-20\\10"),
                block_item("shielding", "3", "0\\0\\5\\0\\0\\5"),
                // Unreadable outlines: a wrong count, a value that is not a number, two points.
                block_item("APERTURE", "4", "0\\0\\5\\0\\0\\5"),
                block_item("APERTURE", "3", "0\\0\\5\\x\\0\\5"),
                block_item("APERTURE", "2", "0\\0\\5\\0"),
                block_item("WEDGE", "3", "0\\0\\5\\0\\0\\5"),
            ],
        )]);
        let mut budget = 1000;
        let blocks = read(&beam, false, &mut budget).blocks;
        assert_eq!(blocks.len(), 6);
        let b = &blocks[0];
        assert_eq!(
            (
                b.number,
                b.name.as_str(),
                &b.kind,
                b.divergence,
                b.tray_distance
            ),
            (
                Some(3),
                "Insert 6",
                &BlockType::Aperture,
                Some(false),
                Some(950.0)
            )
        );
        assert_eq!(
            b.outline,
            vec![[-20.0, -10.0], [20.0, -10.0], [20.0, 10.0], [-20.0, 10.0]]
        );
        assert_eq!(blocks[1].kind, BlockType::Shielding);
        assert_eq!(blocks[1].outline.len(), 3);
        assert!(blocks[2..5].iter().all(|b| b.outline.is_empty()));
        assert_eq!(blocks[5].kind, BlockType::Other("WEDGE".into()));
        assert_eq!(blocks[5].kind.key(), "WEDGE");
        // 8 + 6 + 6 values kept.
        assert_eq!(budget, 1000 - 20);
        // The blocks of an ion beam are in another sequence, not read.
        assert!(read(&beam, true, &mut 1000).blocks.is_empty());
    }

    #[test]
    fn block_points_share_the_budget() {
        let beam = beam_with(vec![sequence(
            tags::BLOCK_SEQUENCE,
            vec![
                block_item("APERTURE", "4", "-20\\-10\\20\\-10\\20\\10\\-20\\10"),
                block_item("APERTURE", "3", "0\\0\\5\\0\\0\\5"),
            ],
        )]);
        // Room for the first outline only: the second is left unread, as unreadable.
        let mut budget = 13;
        let blocks = read(&beam, false, &mut budget).blocks;
        assert_eq!(blocks[0].outline.len(), 4);
        assert!(blocks[1].outline.is_empty());
        assert_eq!(budget, 5);
        // The plan's budget: what the device positions leave.
        let mut budget = 7;
        let blocks = read(&beam, false, &mut budget).blocks;
        assert!(blocks[0].outline.is_empty());
        assert_eq!(blocks[1].outline.len(), 3);
        assert_eq!(budget, 1);
    }

    #[test]
    fn accessories_round_trip() {
        let applicator = Applicator {
            id: "A10".into(),
            kind: ApplicatorType::ElectronSquare,
            description: "Cône 10".into(),
            shape: Some(ApplicatorShape::Rectangle(100.0, 60.0)),
            mounting_distance: Some(950.0),
        };
        let blocks = vec![Block {
            number: Some(1),
            name: "Insert".into(),
            kind: BlockType::Aperture,
            divergence: Some(true),
            tray_distance: Some(950.0),
            outline: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 12.5], [0.0, 12.5]],
        }];
        let beam = beam_with(vec![
            applicator_sequence(&applicator),
            block_sequence(&blocks).unwrap(),
        ]);
        let back = read(&beam, false, &mut 100);
        assert_eq!(back.applicator, Some(applicator));
        assert_eq!(back.blocks, blocks);
        assert!(block_sequence(&[]).is_none());
    }
}
