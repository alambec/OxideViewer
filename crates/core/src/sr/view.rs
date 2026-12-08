//! Display model of a structured report: a decoded `SrDocument` turned into
//! document blocks (headings, paragraphs, fields, context, links), a table of
//! contents and a raw tree. No UID ever reaches the blocks (only the tree).

use std::fmt;

use super::decode::SrDocument;
use super::{ContentItem, ContentValue, Relationship, SrHeaderInfo};
use crate::geometry::Vec3;
use crate::seg::Code;

/// 1-based path from the root (root = `[]`), DICOM `1.3.2` notation when displayed.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NodeId(pub Vec<u32>);

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let parts: Vec<String> = self.0.iter().map(u32::to_string).collect();
        f.write_str(&parts.join("."))
    }
}

impl NodeId {
    /// Node named by a DICOM Referenced Content Item Identifier, which starts
    /// with the root (`1\3\2` = node « 3.2 »); `None` for a path that does
    /// not start at the root of this document.
    pub fn from_reference(path: &[u32]) -> Option<NodeId> {
        match path.split_first() {
            Some((1, rest)) => Some(NodeId(rest.to_vec())),
            _ => None,
        }
    }

    fn child(&self, index: usize) -> NodeId {
        let mut path = self.0.clone();
        path.push(index as u32 + 1);
        NodeId(path)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DocumentView {
    pub title: String,
    pub header: SrHeaderInfo,
    pub authors: Vec<String>,
    pub blocks: Vec<Block>,
    pub toc: Vec<TocEntry>,
    pub tree: TreeNode,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Heading {
        id: NodeId,
        level: u8,
        text: String,
    },
    Paragraph {
        id: NodeId,
        label: Option<String>,
        text: String,
    },
    Field {
        id: NodeId,
        label: String,
        value: String,
    },
    /// TEXT value that is a JSON object or array, pretty-printed (`format_json`).
    Json {
        id: NodeId,
        label: Option<String>,
        text: String,
    },
    Context {
        id: NodeId,
        items: Vec<(String, String)>,
    },
    Link {
        id: NodeId,
        label: Option<String>,
        target: LinkTarget,
    },
    Composite {
        id: NodeId,
        label: Option<String>,
        sop_class_uid: String,
    },
    SeeAlso {
        id: NodeId,
        target: NodeId,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum LinkTarget {
    Image {
        sop_instance_uid: String,
        frames: Vec<u32>,
        region: Option<Region>,
    },
    Segment {
        sop_instance_uid: String,
        segment: u16,
    },
    World {
        frame_of_reference_uid: String,
        graphic_type: String,
        points: Vec<Vec3>,
    },
}

/// SCOORD region in image pixels `(column, row)`.
#[derive(Debug, Clone, PartialEq)]
pub struct Region {
    pub graphic_type: String,
    pub points: Vec<(f64, f64)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TocEntry {
    pub id: NodeId,
    pub level: u8,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TreeNode {
    pub id: NodeId,
    /// DICOM relationship type, empty for the root.
    pub relationship: &'static str,
    pub value_type: String,
    /// `meaning (SCHEME value)`, or empty.
    pub concept: String,
    /// Rendered value, UIDs included.
    pub value: String,
    /// Node referenced by a REFERENCE (by-reference) item, if in the document.
    pub reference: Option<NodeId>,
    pub children: Vec<TreeNode>,
}

/// Contour of a region, in the space of its points.
#[derive(Debug, Clone, PartialEq)]
pub enum Outline<P> {
    Points(Vec<P>),
    Open(Vec<P>),
    Closed(Vec<P>),
}

impl<P> Outline<P> {
    /// Same contour with every point converted by `f`.
    pub fn map<Q>(self, mut f: impl FnMut(P) -> Q) -> Outline<Q> {
        match self {
            Outline::Points(p) => Outline::Points(p.into_iter().map(&mut f).collect()),
            Outline::Open(p) => Outline::Open(p.into_iter().map(&mut f).collect()),
            Outline::Closed(p) => Outline::Closed(p.into_iter().map(&mut f).collect()),
        }
    }
}

const MAX_HEADING_LEVEL: u8 = 5;
const FIELD_MAX_CHARS: usize = 80;
const OUTLINE_SAMPLES: usize = 64;
/// DCM Finding, Impression, Comment, Conclusion: plain prose.
const PROSE_CONCEPTS: [&str; 4] = ["121071", "121073", "121106", "121077"];

fn is_context(r: Relationship) -> bool {
    matches!(
        r,
        Relationship::HasObsContext | Relationship::HasConceptMod | Relationship::HasAcqContext
    )
}

/// TEXT shown without its label: no concept name, the name of its section,
/// or a finding, impression, comment or conclusion.
fn is_prose(item: &ContentItem, scope: Scope) -> bool {
    match &item.concept {
        None => true,
        Some(c) => {
            c.meaning.to_lowercase() == scope.parent_title.to_lowercase()
                || (c.scheme == "DCM" && PROSE_CONCEPTS.contains(&c.value.as_str()))
        }
    }
}

/// Line breaks as `\n`: CR LF, a lone CR and a form feed (the control
/// characters PS3.5 allows in UT, LT and ST) each end a line.
fn normalise_breaks(text: &str) -> String {
    text.replace("\r\n", "\n").replace(['\r', '\u{c}'], "\n")
}

fn meaning(item: &ContentItem) -> Option<&str> {
    item.concept.as_ref().map(|c| c.meaning.as_str())
}

/// Number with a dot and every digit it has (shortest form that reads back
/// as the same value), in scientific notation when very small or very large.
fn format_number(v: f64) -> String {
    let magnitude = v.abs();
    if magnitude == 0.0 {
        "0".into()
    } else if (1e-6..1e15).contains(&magnitude) {
        format!("{v}")
    } else {
        format!("{v:e}")
    }
}

fn format_num(v: f64, unit: &Code) -> String {
    let n = format_number(v);
    if unit.value == "1" || unit.value.starts_with('{') || unit.value.is_empty() {
        n
    } else {
        format!("{n} {}", unit.value)
    }
}

/// `DD/MM/YYYY` from a DICOM date; anything else as written.
pub fn format_date(raw: &str) -> String {
    let d = raw.trim();
    if d.len() >= 8 && d.is_char_boundary(8) && d[..8].bytes().all(|b| b.is_ascii_digit()) {
        format!("{}/{}/{}", &d[6..8], &d[4..6], &d[0..4])
    } else {
        d.to_string()
    }
}

/// `HH:MM` from a DICOM time; anything else as written.
pub fn format_time(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 4 && t.is_char_boundary(4) && t[..4].bytes().all(|b| b.is_ascii_digit()) {
        format!("{}:{}", &t[0..2], &t[2..4])
    } else {
        t.to_string()
    }
}

fn format_date_time(raw: &str) -> String {
    let d = raw.trim();
    if d.len() >= 12 && d.is_char_boundary(8) {
        format!("{} {}", format_date(&d[..8]), format_time(&d[8..]))
    } else {
        format_date(d)
    }
}

/// `Family^Given^Middle…` to `Given Middle Family`.
pub fn format_person(raw: &str) -> String {
    let first_group = raw.split('=').next().unwrap_or("");
    let parts: Vec<&str> = first_group.split('^').map(str::trim).collect();
    let family = parts.first().copied().unwrap_or("");
    let mut out: Vec<&str> = parts.iter().skip(1).take(2).copied().collect();
    out.push(family);
    out.retain(|p| !p.is_empty());
    out.join(" ")
}

/// JSON object or array indented by two spaces, keys, numbers and strings
/// kept as written; `None` for anything else (scalars, invalid JSON).
pub fn format_json(text: &str) -> Option<String> {
    let text = text.trim();
    if !(text.starts_with('{') || text.starts_with('[')) {
        return None;
    }
    serde_json::from_str::<serde_json::Value>(text).ok()?;
    let mut out = String::with_capacity(text.len() * 2);
    let mut depth = 0usize;
    let newline = |out: &mut String, depth: usize| {
        out.push('\n');
        out.extend(std::iter::repeat_n("  ", depth));
    };
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                out.push('"');
                while let Some(c) = chars.next() {
                    out.push(c);
                    match c {
                        '\\' => out.extend(chars.next()),
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '{' | '[' => {
                out.push(ch);
                while chars.peek().is_some_and(|c| c.is_whitespace()) {
                    chars.next();
                }
                if matches!(chars.peek(), Some('}' | ']')) {
                    out.extend(chars.next());
                } else {
                    depth += 1;
                    newline(&mut out, depth);
                }
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                newline(&mut out, depth);
                out.push(ch);
            }
            ',' => {
                out.push(',');
                newline(&mut out, depth);
            }
            ':' => out.push_str(": "),
            c if c.is_whitespace() => {}
            c => out.push(c),
        }
    }
    Some(out)
}

/// Value as shown in the document; `None` for values that are not displayed
/// (UID references, containers, images, unknown types…).
fn display_value(value: &ContentValue) -> Option<String> {
    Some(match value {
        ContentValue::Text(t) => normalise_breaks(t),
        ContentValue::Code(c) => c.meaning.clone(),
        ContentValue::Num(v, unit) => format_num(*v, unit),
        ContentValue::NumQualified {
            value,
            unit,
            qualifier,
        } => format!("{} ({})", format_num(*value, unit), qualifier.meaning),
        ContentValue::NumMissing { qualifier } => qualifier
            .as_ref()
            .map(|q| q.meaning.clone())
            .unwrap_or_else(|| "—".into()),
        ContentValue::Date(d) => format_date(d),
        ContentValue::Time(t) => format_time(t),
        ContentValue::DateTime(d) => format_date_time(d),
        ContentValue::PersonName(p) => format_person(p),
        _ => return None,
    })
}

/// Value as shown in the raw tree, UIDs and codes included.
fn tree_value(value: &ContentValue) -> String {
    if let ContentValue::Code(c) = value {
        return format!("{} ({} {})", c.meaning, c.scheme, c.value);
    }
    if let Some(v) = display_value(value) {
        return v;
    }
    match value {
        ContentValue::UidRef(u) => u.clone(),
        ContentValue::Image(r) => {
            let mut s = r.sop_instance_uid.clone();
            if !r.frames.is_empty() {
                let frames: Vec<String> = r.frames.iter().map(u32::to_string).collect();
                s.push_str(&format!(" (frames {})", frames.join(", ")));
            }
            if let Some(seg) = r.segment {
                s.push_str(&format!(" (segment {seg})"));
            }
            s
        }
        ContentValue::Composite(r) => r.sop_instance_uid.clone(),
        ContentValue::Scoord {
            graphic_type,
            points,
        } => format!("{graphic_type} ({} points)", points.len()),
        ContentValue::Scoord3d {
            graphic_type,
            points,
            ..
        } => format!("{graphic_type} ({} points)", points.len()),
        // The node's id when it is in the document, else the raw identifier.
        ContentValue::Reference(path) => NodeId::from_reference(path)
            .map(|id| id.to_string())
            .unwrap_or_else(|| {
                let parts: Vec<String> = path.iter().map(u32::to_string).collect();
                parts.join("\\")
            }),
        _ => String::new(),
    }
}

fn reference(value: &ContentValue) -> Option<NodeId> {
    match value {
        ContentValue::Reference(path) => NodeId::from_reference(path),
        _ => None,
    }
}

fn tree_concept(item: &ContentItem) -> String {
    item.concept
        .as_ref()
        .map(|c| format!("{} ({} {})", c.meaning, c.scheme, c.value))
        .unwrap_or_default()
}

#[derive(Clone, Copy)]
struct Scope<'a> {
    /// Containers between the root and the current node's parent.
    depth: u8,
    parent_title: &'a str,
    continuous: bool,
    /// Whether the nodes produce blocks (false under context items, SCOORD…).
    emit: bool,
}

#[derive(Default)]
struct Builder {
    blocks: Vec<Block>,
    toc: Vec<TocEntry>,
}

/// Consecutive TEXT items of a CONTINUOUS container read as one paragraph:
/// those that share a label (`None` for prose).
struct Run {
    id: NodeId,
    label: Option<String>,
    parts: Vec<String>,
}

impl Builder {
    fn children(&mut self, parent: &ContentItem, id: &NodeId, scope: Scope) -> Vec<TreeNode> {
        let mut nodes = Vec::new();
        let mut run: Option<Run> = None;
        for (i, child) in parent.children.iter().enumerate() {
            let child_id = id.child(i);
            let flow_text = match &child.value {
                ContentValue::Text(t)
                    if scope.emit
                        && scope.continuous
                        && !is_context(child.relationship)
                        && format_json(t).is_none() =>
                {
                    Some(t)
                }
                _ => None,
            };
            if let Some(t) = flow_text {
                let label =
                    (!is_prose(child, scope)).then(|| meaning(child).unwrap_or("").to_string());
                if run.as_ref().is_some_and(|r| r.label != label) {
                    self.flush(&mut run);
                }
                run.get_or_insert_with(|| Run {
                    id: child_id.clone(),
                    label,
                    parts: Vec::new(),
                })
                .parts
                .push(normalise_breaks(t));
                // Its context and children follow the text they qualify.
                if !child.children.is_empty() {
                    self.flush(&mut run);
                }
                nodes.push(self.node(child, child_id, scope, false));
                continue;
            }
            self.flush(&mut run);
            let emit = scope.emit && !is_context(child.relationship);
            nodes.push(self.node(child, child_id, Scope { emit, ..scope }, true));
        }
        self.flush(&mut run);
        nodes
    }

    fn flush(&mut self, run: &mut Option<Run>) {
        if let Some(Run { id, label, parts }) = run.take() {
            self.blocks.push(Block::Paragraph {
                id,
                label,
                text: parts.join(" "),
            });
        }
    }

    /// Tree node of `item` and its children; with `own` false, `item`
    /// itself makes no block (its text is already in a paragraph) but its
    /// context and children still do.
    fn node(&mut self, item: &ContentItem, id: NodeId, scope: Scope, own: bool) -> TreeNode {
        let mut child_scope = scope;
        if scope.emit && own {
            match &item.value {
                ContentValue::Container => {
                    let text = meaning(item).unwrap_or("").to_string();
                    let level = scope.depth.saturating_add(1).min(MAX_HEADING_LEVEL);
                    self.blocks.push(Block::Heading {
                        id: id.clone(),
                        level,
                        text: text.clone(),
                    });
                    self.toc.push(TocEntry {
                        id: id.clone(),
                        level,
                        text,
                    });
                }
                _ => self.leaf(item, &id, scope),
            }
        }
        if scope.emit {
            self.context(item, &id);
        }
        // Children of a container are one level deeper; regions only carry
        // their image, which the link already consumes.
        let title;
        if matches!(item.value, ContentValue::Container) {
            title = meaning(item).unwrap_or("").to_string();
            child_scope = Scope {
                depth: scope.depth.saturating_add(1),
                parent_title: &title,
                continuous: item.continuous,
                emit: scope.emit,
            };
        } else {
            // Only containers continue a text flow.
            child_scope.continuous = false;
            if matches!(
                item.value,
                ContentValue::Scoord { .. } | ContentValue::Scoord3d { .. }
            ) {
                child_scope.emit = false;
            }
        }
        let children = self.children(item, &id, child_scope);
        TreeNode {
            id,
            relationship: item.relationship.as_dicom(),
            value_type: tree_value_type(&item.value),
            concept: tree_concept(item),
            value: tree_value(&item.value),
            reference: reference(&item.value),
            children,
        }
    }

    fn leaf(&mut self, item: &ContentItem, id: &NodeId, scope: Scope) {
        let label = meaning(item).map(str::to_string);
        match &item.value {
            ContentValue::Text(t) => {
                let prose = is_prose(item, scope);
                let t = &normalise_breaks(t);
                if let Some(text) = format_json(t) {
                    self.blocks.push(Block::Json {
                        id: id.clone(),
                        label: if prose { None } else { label },
                        text,
                    });
                } else if prose {
                    self.blocks.push(Block::Paragraph {
                        id: id.clone(),
                        label: None,
                        text: t.clone(),
                    });
                } else if !t.contains('\n') && t.chars().count() < FIELD_MAX_CHARS {
                    self.blocks.push(Block::Field {
                        id: id.clone(),
                        label: label.unwrap_or_default(),
                        value: t.clone(),
                    });
                } else {
                    self.blocks.push(Block::Paragraph {
                        id: id.clone(),
                        label,
                        text: t.clone(),
                    });
                }
            }
            ContentValue::Code(_)
            | ContentValue::Num(..)
            | ContentValue::NumMissing { .. }
            | ContentValue::NumQualified { .. }
            | ContentValue::Date(_)
            | ContentValue::Time(_)
            | ContentValue::DateTime(_)
            | ContentValue::PersonName(_) => {
                if let Some(value) = display_value(&item.value) {
                    self.blocks.push(Block::Field {
                        id: id.clone(),
                        label: label.unwrap_or_default(),
                        value,
                    });
                }
            }
            ContentValue::Image(r) => {
                let target = match r.segment {
                    Some(segment) => LinkTarget::Segment {
                        sop_instance_uid: r.sop_instance_uid.clone(),
                        segment,
                    },
                    None => LinkTarget::Image {
                        sop_instance_uid: r.sop_instance_uid.clone(),
                        frames: r.frames.clone(),
                        region: None,
                    },
                };
                self.blocks.push(Block::Link {
                    id: id.clone(),
                    label,
                    target,
                });
            }
            ContentValue::Scoord {
                graphic_type,
                points,
            } => {
                let image = item.children.iter().find_map(|c| match &c.value {
                    ContentValue::Image(r) => Some(r),
                    _ => None,
                });
                if let Some(r) = image {
                    self.blocks.push(Block::Link {
                        id: id.clone(),
                        label,
                        target: LinkTarget::Image {
                            sop_instance_uid: r.sop_instance_uid.clone(),
                            frames: r.frames.clone(),
                            region: Some(Region {
                                graphic_type: graphic_type.clone(),
                                points: points.clone(),
                            }),
                        },
                    });
                }
            }
            ContentValue::Scoord3d {
                graphic_type,
                points,
                frame_of_reference_uid,
            } => self.blocks.push(Block::Link {
                id: id.clone(),
                label,
                target: LinkTarget::World {
                    frame_of_reference_uid: frame_of_reference_uid.clone(),
                    graphic_type: graphic_type.clone(),
                    points: points.clone(),
                },
            }),
            ContentValue::Composite(r) => self.blocks.push(Block::Composite {
                id: id.clone(),
                label,
                sop_class_uid: r.sop_class_uid.clone(),
            }),
            // A reference outside the document only shows in the tree.
            ContentValue::Reference(path) => {
                if let Some(target) = NodeId::from_reference(path) {
                    self.blocks.push(Block::SeeAlso {
                        id: id.clone(),
                        target,
                    });
                }
            }
            ContentValue::Container | ContentValue::UidRef(_) | ContentValue::Other(_) => {}
        }
    }

    /// One `Context` block for the context children of `item`.
    fn context(&mut self, item: &ContentItem, id: &NodeId) {
        let items = context_items(item, |_| true);
        if !items.is_empty() {
            self.blocks.push(Block::Context {
                id: id.clone(),
                items,
            });
        }
    }
}

fn tree_value_type(value: &ContentValue) -> String {
    match value {
        ContentValue::Reference(_) => "REFERENCE".into(),
        v => v.value_type().to_string(),
    }
}

fn context_items(item: &ContentItem, keep: impl Fn(&ContentItem) -> bool) -> Vec<(String, String)> {
    item.children
        .iter()
        .filter(|c| is_context(c.relationship) && keep(c))
        .filter_map(|c| {
            let value = display_value(&c.value)?;
            Some((meaning(c).unwrap_or("").to_string(), value))
        })
        .collect()
}

/// Builds the display model of a decoded report.
pub fn document_view(doc: &SrDocument) -> DocumentView {
    let root = &doc.root;
    let title = meaning(root)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| doc.series_description.clone());
    let authors: Vec<String> = root
        .children
        .iter()
        .filter(|c| c.relationship == Relationship::HasObsContext)
        .filter_map(|c| match &c.value {
            ContentValue::PersonName(p) => Some(format_person(p)),
            _ => None,
        })
        .filter(|a| !a.is_empty())
        .collect();

    let mut builder = Builder::default();
    let root_id = NodeId(Vec::new());
    let other_context = context_items(root, |c| {
        !(c.relationship == Relationship::HasObsContext
            && matches!(c.value, ContentValue::PersonName(_)))
    });
    if !other_context.is_empty() {
        builder.blocks.push(Block::Context {
            id: root_id.clone(),
            items: other_context,
        });
    }
    let scope = Scope {
        depth: 0,
        parent_title: &title,
        continuous: root.continuous,
        emit: true,
    };
    let children = builder.children(root, &root_id, scope);
    let tree = TreeNode {
        id: root_id,
        relationship: "",
        value_type: tree_value_type(&root.value),
        concept: tree_concept(root),
        value: tree_value(&root.value),
        reference: reference(&root.value),
        children,
    };
    DocumentView {
        title,
        header: doc.header.clone(),
        authors,
        blocks: builder.blocks,
        toc: builder.toc,
        tree,
    }
}

fn samples<P>(f: impl Fn(f64) -> P) -> Vec<P> {
    (0..OUTLINE_SAMPLES)
        .map(|k| f(std::f64::consts::TAU * k as f64 / OUTLINE_SAMPLES as f64))
        .collect()
}

/// Contour of a SCOORD region, in image pixels `(column, row)`; the viewer
/// maps it to patient space with `image_to_world`. ELLIPSE takes 4 points
/// (major axis ends, then minor axis ends); CIRCLE a centre and a point of
/// the circle. Round shapes are sampled on 64 points.
pub fn outline_image(graphic_type: &str, points: &[(f64, f64)]) -> Outline<(f64, f64)> {
    match graphic_type {
        "POLYGON" => Outline::Closed(points.to_vec()),
        "POLYLINE" => Outline::Open(points.to_vec()),
        "ELLIPSE" if points.len() >= 4 => {
            let center = (
                (points[0].0 + points[1].0) / 2.0,
                (points[0].1 + points[1].1) / 2.0,
            );
            let a = (
                (points[1].0 - points[0].0) / 2.0,
                (points[1].1 - points[0].1) / 2.0,
            );
            let b = (
                (points[3].0 - points[2].0) / 2.0,
                (points[3].1 - points[2].1) / 2.0,
            );
            Outline::Closed(samples(|t| {
                (
                    center.0 + a.0 * t.cos() + b.0 * t.sin(),
                    center.1 + a.1 * t.cos() + b.1 * t.sin(),
                )
            }))
        }
        "CIRCLE" if points.len() >= 2 => {
            let (cx, cy) = points[0];
            let r = (points[1].0 - cx).hypot(points[1].1 - cy);
            Outline::Closed(samples(|t| (cx + r * t.cos(), cy + r * t.sin())))
        }
        _ => Outline::Points(points.to_vec()),
    }
}

/// Contour of a SCOORD3D region, in patient coordinates. ELLIPSE takes 4
/// points as in `outline_image`; ELLIPSOID and unknown types give `Points`.
pub fn outline_world(graphic_type: &str, points: &[Vec3]) -> Outline<Vec3> {
    match graphic_type {
        "POLYGON" => Outline::Closed(points.to_vec()),
        "POLYLINE" => Outline::Open(points.to_vec()),
        "ELLIPSE" if points.len() >= 4 => {
            let center = (points[0] + points[1]).scale(0.5);
            let a = (points[1] - points[0]).scale(0.5);
            let b = (points[3] - points[2]).scale(0.5);
            Outline::Closed(samples(|t| center + a.scale(t.cos()) + b.scale(t.sin())))
        }
        _ => Outline::Points(points.to_vec()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sr::{ImageRef, codes};

    fn c(meaning: &str) -> Code {
        Code::new("X", "99TEST", meaning)
    }

    fn doc(root: ContentItem) -> SrDocument {
        SrDocument {
            study_uid: "1".into(),
            series_uid: "1.1".into(),
            sop_instance_uid: "1.1.1".into(),
            series_description: String::new(),
            template: None,
            root,
            header: SrHeaderInfo::default(),
            evidence: Vec::new(),
        }
    }

    fn container(name: &str, children: Vec<ContentItem>) -> ContentItem {
        ContentItem::container(Relationship::Contains, c(name), children)
    }

    fn text(name: &str, value: &str) -> ContentItem {
        ContentItem::new(
            Relationship::Contains,
            c(name),
            ContentValue::Text(value.into()),
        )
    }

    fn view(root: ContentItem) -> DocumentView {
        document_view(&doc(root))
    }

    fn headings(v: &DocumentView) -> Vec<(u8, String)> {
        v.blocks
            .iter()
            .filter_map(|b| match b {
                Block::Heading { level, text, .. } => Some((*level, text.clone())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn sections_become_headings_and_toc() {
        let v = view(container(
            "Compte rendu CT thoracique",
            vec![
                container("Indication", vec![text("Indication", "Toux")]),
                container(
                    "Résultats",
                    vec![container("Poumons", vec![text("Poumons", "Normaux")])],
                ),
            ],
        ));
        assert_eq!(v.title, "Compte rendu CT thoracique");
        let expected = vec![
            (1, "Indication".to_string()),
            (1, "Résultats".to_string()),
            (2, "Poumons".to_string()),
        ];
        assert_eq!(headings(&v), expected);
        let toc: Vec<_> = v.toc.iter().map(|t| (t.level, t.text.clone())).collect();
        assert_eq!(toc, expected);
        let ids: Vec<_> = v.toc.iter().map(|t| t.id.clone()).collect();
        assert_eq!(
            ids,
            vec![NodeId(vec![1]), NodeId(vec![2]), NodeId(vec![2, 1])]
        );
    }

    #[test]
    fn finding_text_is_a_plain_paragraph() {
        let v = view(container(
            "Report",
            vec![container(
                "Findings",
                vec![ContentItem::new(
                    Relationship::Contains,
                    codes::finding(),
                    ContentValue::Text("Nodule\nSecond line".into()),
                )],
            )],
        ));
        assert!(matches!(
            &v.blocks[1],
            Block::Paragraph { label: None, text, .. } if text.contains('\n')
        ));
    }

    #[test]
    fn short_named_text_is_a_field() {
        let v = view(container("Report", vec![text("Latéralité", "Droite")]));
        assert_eq!(
            v.blocks,
            vec![Block::Field {
                id: NodeId(vec![1]),
                label: "Latéralité".into(),
                value: "Droite".into()
            }]
        );
        let long = "x".repeat(80);
        let v = view(container("Report", vec![text("Détail", &long)]));
        assert!(matches!(
            &v.blocks[0],
            Block::Paragraph { label: Some(l), .. } if l == "Détail"
        ));
    }

    #[test]
    fn continuous_texts_form_one_paragraph() {
        let mut section = container(
            "Section",
            vec![text("T", "a"), text("T", "b"), text("T", "c")],
        );
        section.continuous = true;
        let v = view(container("Report", vec![section]));
        let paragraphs: Vec<_> = v
            .blocks
            .iter()
            .filter(|b| matches!(b, Block::Paragraph { .. }))
            .collect();
        assert_eq!(paragraphs.len(), 1);
        assert!(matches!(paragraphs[0], Block::Paragraph { text, .. } if text == "a b c"));
    }

    #[test]
    fn values_are_formatted() {
        let num = |name: &str, v: f64, unit: Code| {
            ContentItem::new(Relationship::Contains, c(name), ContentValue::Num(v, unit))
        };
        let simple = |name: &str, value: ContentValue| {
            ContentItem::new(Relationship::Contains, c(name), value)
        };
        let items = vec![
            num("Diamètre", 8.20, codes::ucum("mm", "millimeter")),
            num("Ratio", 3.0, codes::ucum("{ratio}", "ratio")),
            num("Sans unité", 3.0, codes::ucum("1", "no units")),
            simple("Date", ContentValue::Date("20261102".into())),
            simple("Heure", ContentValue::Time("143200".into())),
            simple("Quand", ContentValue::DateTime("20261102143200".into())),
            simple("Nom", ContentValue::PersonName("Martin^Jean".into())),
            simple(
                "Absent",
                ContentValue::NumMissing {
                    qualifier: Some(Code::new("114000", "DCM", "Measurement failure")),
                },
            ),
            simple("Absent2", ContentValue::NumMissing { qualifier: None }),
        ];
        let v = view(container("Report", items));
        let values: Vec<_> = v
            .blocks
            .iter()
            .map(|b| match b {
                Block::Field { value, .. } => value.clone(),
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(
            values,
            vec![
                "8.2 mm",
                "3",
                "3",
                "02/11/2026",
                "14:32",
                "02/11/2026 14:32",
                "Jean Martin",
                "Measurement failure",
                "—"
            ]
        );
    }

    #[test]
    fn numbers_keep_their_full_precision() {
        let mm = || codes::ucum("mm", "millimeter");
        assert_eq!(format_num(0.0042, &mm()), "0.0042 mm");
        assert_eq!(format_num(1.23456, &mm()), "1.23456 mm");
        assert_eq!(format_num(-0.0, &mm()), "0 mm");
        assert_eq!(format_num(12.0, &mm()), "12 mm");
        assert_eq!(format_num(1.5e-9, &mm()), "1.5e-9 mm");
        assert_eq!(format_num(2.5e20, &mm()), "2.5e20 mm");
    }

    #[test]
    fn qualified_num_shows_its_value_and_qualifier() {
        let v = view(container(
            "Report",
            vec![ContentItem::new(
                Relationship::Contains,
                c("Taille"),
                ContentValue::NumQualified {
                    value: 300.0,
                    unit: codes::ucum("mm", "millimeter"),
                    qualifier: Code::new("114008", "DCM", "Value out of range"),
                },
            )],
        ));
        assert!(matches!(
            &v.blocks[0],
            Block::Field { value, .. } if value == "300 mm (Value out of range)"
        ));
    }

    #[test]
    fn continuous_texts_keep_their_labels() {
        let mut section = container(
            "Section",
            vec![
                text("Lésion", "a"),
                text("Lésion", "b"),
                text("Autre", "c"),
                ContentItem::new(
                    Relationship::Contains,
                    codes::finding(),
                    ContentValue::Text("d".into()),
                ),
            ],
        );
        section.continuous = true;
        let v = view(container("Report", vec![section]));
        let paragraphs: Vec<_> = v
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Paragraph { label, text, .. } => Some((label.clone(), text.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            paragraphs,
            vec![
                (Some("Lésion".to_string()), "a b".to_string()),
                (Some("Autre".to_string()), "c".to_string()),
                (None, "d".to_string()),
            ]
        );
    }

    #[test]
    fn continuous_texts_keep_their_children() {
        let image = ContentItem::new(
            Relationship::InferredFrom,
            c("Image"),
            ContentValue::Image(ImageRef {
                sop_class_uid: "1.2.840.10008.5.1.4.1.1.2".into(),
                sop_instance_uid: "1.2.3.4".into(),
                frames: Vec::new(),
                segment: None,
                presentation: None,
            }),
        );
        let site = ContentItem::new(
            Relationship::HasConceptMod,
            c("Site"),
            ContentValue::Code(c("Lobe supérieur")),
        );
        let mut section = container(
            "Section",
            vec![
                text("Section", "a"),
                text("Section", "b").with_children(vec![site, image]),
                text("Section", "c"),
            ],
        );
        section.continuous = true;
        let v = view(container("Report", vec![section]));
        let kinds: Vec<String> = v
            .blocks
            .iter()
            .skip(1)
            .map(|b| match b {
                Block::Paragraph { text, .. } => format!("p:{text}"),
                Block::Context { items, .. } => format!("ctx:{}", items[0].1),
                Block::Link { .. } => "link".into(),
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(kinds, vec!["p:a b", "ctx:Lobe supérieur", "link", "p:c"]);
    }

    #[test]
    fn line_breaks_are_normalised() {
        let v = view(container(
            "Report",
            vec![
                text("Report", "un\r\ndeux\rtrois\u{c}quatre"),
                text("Court", "a\rb"),
            ],
        ));
        assert!(matches!(
            &v.blocks[0],
            Block::Paragraph { text, .. } if text == "un\ndeux\ntrois\nquatre"
        ));
        assert!(matches!(
            &v.blocks[1],
            Block::Paragraph { label: Some(l), text, .. } if l == "Court" && text == "a\nb"
        ));
    }

    #[test]
    fn uidrefs_never_reach_the_document() {
        let uid = "1.2.826.0.1.3680043.9999";
        let group = ContentItem::container(
            Relationship::Contains,
            codes::measurement_group(),
            vec![
                ContentItem::new(
                    Relationship::Contains,
                    codes::tracking_identifier(),
                    ContentValue::Text("oxideviewer:Length".into()),
                ),
                ContentItem::new(
                    Relationship::Contains,
                    codes::tracking_uid(),
                    ContentValue::UidRef(uid.into()),
                ),
                ContentItem::new(
                    Relationship::Contains,
                    codes::length(),
                    ContentValue::Num(12.5, codes::ucum("mm", "millimeter")),
                ),
            ],
        );
        let root = crate::sr::tid1500::measurement_report(Some("Martin^Claire"), &[], vec![group]);
        let v = view(root);
        for b in &v.blocks {
            assert!(!format!("{b:?}").contains("1.2.826"), "{b:?}");
        }
        assert!(format!("{:?}", v.tree).contains(uid));
        assert_eq!(v.authors, vec!["Claire Martin".to_string()]);
    }

    #[test]
    fn context_items_are_grouped() {
        let num = ContentItem::new(
            Relationship::Contains,
            c("Taille"),
            ContentValue::Num(5.0, codes::ucum("mm", "millimeter")),
        )
        .with_children(vec![
            ContentItem::new(
                Relationship::HasConceptMod,
                c("Site"),
                ContentValue::Code(c("Poumon")),
            ),
            ContentItem::new(
                Relationship::HasConceptMod,
                c("Côté"),
                ContentValue::Code(c("Droit")),
            ),
        ]);
        let v = view(container("Report", vec![num]));
        assert_eq!(v.blocks.len(), 2);
        assert!(matches!(&v.blocks[0], Block::Field { value, .. } if value == "5 mm"));
        assert_eq!(
            v.blocks[1],
            Block::Context {
                id: NodeId(vec![1]),
                items: vec![
                    ("Site".into(), "Poumon".into()),
                    ("Côté".into(), "Droit".into())
                ]
            }
        );
    }

    #[test]
    fn scoord_consumes_its_image() {
        let image = ContentItem {
            relationship: Relationship::SelectedFrom,
            concept: None,
            value: ContentValue::Image(ImageRef {
                sop_class_uid: "1.2.3".into(),
                sop_instance_uid: "1.2".into(),
                frames: vec![],
                segment: None,
                presentation: None,
            }),
            continuous: false,
            children: vec![],
        };
        let scoord = ContentItem::new(
            Relationship::InferredFrom,
            codes::image_region(),
            ContentValue::Scoord {
                graphic_type: "POLYLINE".into(),
                points: vec![(1.0, 2.0), (3.0, 4.0)],
            },
        )
        .with_children(vec![image]);
        let num = ContentItem::new(
            Relationship::Contains,
            c("Longueur"),
            ContentValue::Num(5.0, codes::ucum("mm", "millimeter")),
        )
        .with_children(vec![scoord]);
        let v = view(container("Report", vec![num]));
        assert_eq!(v.blocks.len(), 2, "{:?}", v.blocks);
        assert!(matches!(&v.blocks[0], Block::Field { .. }));
        match &v.blocks[1] {
            Block::Link {
                target:
                    LinkTarget::Image {
                        sop_instance_uid,
                        region: Some(r),
                        ..
                    },
                ..
            } => {
                assert_eq!(sop_instance_uid, "1.2");
                assert_eq!(r.graphic_type, "POLYLINE");
                assert_eq!(r.points.len(), 2);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn segment_reference_is_a_segment_link() {
        let image = ContentItem::new(
            Relationship::Contains,
            codes::referenced_segment(),
            ContentValue::Image(ImageRef {
                sop_class_uid: "1.2.3".into(),
                sop_instance_uid: "1.9".into(),
                frames: vec![],
                segment: Some(2),
                presentation: None,
            }),
        );
        let v = view(container("Report", vec![image]));
        assert!(matches!(
            &v.blocks[0],
            Block::Link {
                label: Some(_),
                target: LinkTarget::Segment { sop_instance_uid, segment: 2 },
                ..
            } if sop_instance_uid == "1.9"
        ));
    }

    #[test]
    fn by_reference_is_a_see_also() {
        // DICOM content item identifiers start with the root (1): `1\2` is
        // the root's second child, node « 2 ».
        let r = ContentItem::new(
            Relationship::Contains,
            c("Voir"),
            ContentValue::Reference(vec![1, 2]),
        );
        let v = view(container("Report", vec![r, text("T", "cible")]));
        assert!(matches!(
            &v.blocks[0],
            Block::SeeAlso { target, .. } if *target == NodeId(vec![2])
        ));
        assert_eq!(v.tree.children[0].reference, Some(NodeId(vec![2])));
        assert_eq!(v.tree.children[0].value, "2");
        assert_eq!(NodeId(vec![1, 3, 2]).to_string(), "1.3.2");
    }

    #[test]
    fn reference_outside_the_document_is_not_a_link() {
        assert_eq!(NodeId::from_reference(&[1, 3, 2]), Some(NodeId(vec![3, 2])));
        assert_eq!(NodeId::from_reference(&[1]), Some(NodeId(vec![])));
        assert_eq!(NodeId::from_reference(&[2, 1]), None);
        assert_eq!(NodeId::from_reference(&[]), None);
        let r = ContentItem::new(
            Relationship::Contains,
            c("Voir"),
            ContentValue::Reference(vec![2, 1]),
        );
        let v = view(container("Report", vec![r]));
        assert!(v.blocks.iter().all(|b| !matches!(b, Block::SeeAlso { .. })));
        let node = &v.tree.children[0];
        assert_eq!(node.reference, None);
        assert_eq!(node.value, "2\\1", "the raw DICOM identifier");
    }

    #[test]
    fn report_without_concept_has_a_fallback_title() {
        let mut root = container("", vec![]);
        root.concept = None;
        let mut d = doc(root);
        d.series_description = "Rapport".into();
        let v = document_view(&d);
        assert_eq!(v.title, "Rapport");
        assert!(v.blocks.is_empty());
    }

    #[test]
    fn unknown_types_live_in_the_tree_only() {
        let other = ContentItem::new(
            Relationship::Contains,
            c("Onde"),
            ContentValue::Other("WAVEFORM".into()),
        )
        .with_children(vec![text("Report", "x")]);
        let v = view(container("Report", vec![other]));
        assert_eq!(v.blocks.len(), 1);
        assert!(matches!(&v.blocks[0], Block::Paragraph { text, .. } if text == "x"));
        assert_eq!(v.tree.children[0].value_type, "WAVEFORM");
    }

    #[test]
    fn heading_levels_are_capped() {
        let mut node = container("c7", vec![]);
        for i in (1..7).rev() {
            node = container(&format!("c{i}"), vec![node]);
        }
        let v = view(container("Report", vec![node]));
        let levels: Vec<u8> = headings(&v).iter().map(|h| h.0).collect();
        assert_eq!(levels, vec![1, 2, 3, 4, 5, 5, 5]);
    }

    #[test]
    fn image_outlines_follow_their_type() {
        let pts = [(0.0, 0.0), (4.0, 0.0), (4.0, 3.0)];
        assert!(matches!(outline_image("POLYGON", &pts), Outline::Closed(p) if p.len() == 3));
        assert!(matches!(outline_image("POLYLINE", &pts), Outline::Open(_)));
        assert!(matches!(
            outline_image("POINT", &pts[..1]),
            Outline::Points(_)
        ));
        assert!(matches!(
            outline_image("MULTIPOINT", &pts),
            Outline::Points(_)
        ));
        let mapped = outline_image("POLYLINE", &pts).map(|(x, y)| x + y);
        assert_eq!(mapped, Outline::Open(vec![0.0, 4.0, 7.0]));
    }

    #[test]
    fn circle_outline_has_a_constant_radius() {
        match outline_image("CIRCLE", &[(10.0, 10.0), (13.0, 14.0)]) {
            Outline::Closed(p) => {
                assert_eq!(p.len(), 64);
                for (x, y) in p {
                    assert!(((x - 10.0).hypot(y - 10.0) - 5.0).abs() < 1e-9);
                }
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    fn semi_axes(p: &[(f64, f64)], center: (f64, f64)) -> (f64, f64) {
        let d: Vec<f64> = p
            .iter()
            .map(|(x, y)| (x - center.0).hypot(y - center.1))
            .collect();
        (
            d.iter().cloned().fold(f64::MIN, f64::max),
            d.iter().cloned().fold(f64::MAX, f64::min),
        )
    }

    #[test]
    fn ellipse_outline_recovers_both_semi_axes() {
        let pts = [(-10.0, 0.0), (10.0, 0.0), (0.0, -5.0), (0.0, 5.0)];
        let Outline::Closed(p) = outline_image("ELLIPSE", &pts) else {
            panic!("not closed")
        };
        assert_eq!(p.len(), 64);
        let (major, minor) = semi_axes(&p, (0.0, 0.0));
        assert!((major - 10.0).abs() < 1e-9 && (minor - 5.0).abs() < 1e-9);
        // A different minor length on points 2/3 gives a different contour.
        let other = [(-10.0, 0.0), (10.0, 0.0), (0.0, -2.0), (0.0, 2.0)];
        let Outline::Closed(q) = outline_image("ELLIPSE", &other) else {
            panic!("not closed")
        };
        let (_, minor2) = semi_axes(&q, (0.0, 0.0));
        assert!((minor2 - 2.0).abs() < 1e-9);
        assert_ne!(p, q);
    }

    #[test]
    fn world_ellipse_stays_in_its_oblique_plane() {
        let o = Vec3::new(5.0, 6.0, 7.0);
        let u = Vec3::new(1.0, 1.0, 0.0).normalized();
        let w = Vec3::new(0.0, 0.0, 1.0);
        let n = u.cross(w);
        let pts = [
            o - u.scale(8.0),
            o + u.scale(8.0),
            o - w.scale(3.0),
            o + w.scale(3.0),
        ];
        let Outline::Closed(p) = outline_world("ELLIPSE", &pts) else {
            panic!("not closed")
        };
        assert_eq!(p.len(), 64);
        for q in &p {
            assert!((*q - o).dot(n).abs() < 1e-9);
            assert!((*q - o).norm() <= 8.0 + 1e-9);
        }
        assert!(matches!(
            outline_world("ELLIPSOID", &pts),
            Outline::Points(_)
        ));
        assert!(matches!(outline_world("POLYGON", &pts), Outline::Closed(_)));
    }

    #[test]
    fn text_under_a_value_is_not_merged_into_the_flow() {
        let mut section = container(
            "Section",
            vec![
                text("T", "a"),
                ContentItem::new(
                    Relationship::Contains,
                    c("Taille"),
                    ContentValue::Num(5.0, codes::ucum("mm", "millimeter")),
                )
                .with_children(vec![text("Note", "sous la mesure")]),
                text("T", "b"),
            ],
        );
        section.continuous = true;
        let v = view(container("Report", vec![section]));
        let paragraphs: Vec<String> = v
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Paragraph { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(paragraphs, vec!["a".to_string(), "b".to_string()]);
        assert!(v.blocks.iter().any(
            |b| matches!(b, Block::Field { label, value, .. } if label == "Note" && value == "sous la mesure")
        ));
    }

    #[test]
    fn tree_codes_show_their_scheme_and_value() {
        let site = ContentItem::new(
            Relationship::Contains,
            c("Localisation"),
            ContentValue::Code(Code::new("45653009", "SCT", "Upper lobe of right lung")),
        );
        let v = view(container("Report", vec![site]));
        assert_eq!(
            v.tree.children[0].value,
            "Upper lobe of right lung (SCT 45653009)"
        );
        assert!(
            v.blocks.iter().any(
                |b| matches!(b, Block::Field { value, .. } if value == "Upper lobe of right lung")
            ),
            "the document keeps the meaning only"
        );
    }

    #[test]
    fn tree_lists_every_node_with_ids_and_concepts() {
        let image = ContentItem {
            relationship: Relationship::SelectedFrom,
            concept: None,
            value: ContentValue::Image(ImageRef {
                sop_class_uid: "1.2.3".into(),
                sop_instance_uid: "1.2".into(),
                frames: vec![],
                segment: None,
                presentation: None,
            }),
            continuous: false,
            children: vec![],
        };
        let scoord = ContentItem::new(
            Relationship::InferredFrom,
            codes::image_region(),
            ContentValue::Scoord {
                graphic_type: "POINT".into(),
                points: vec![(1.0, 2.0)],
            },
        )
        .with_children(vec![image]);
        let mut section = container(
            "Section",
            vec![
                text("T", "a"),
                text("T", "b"),
                ContentItem::new(
                    Relationship::Contains,
                    c("Taille"),
                    ContentValue::Num(5.0, codes::ucum("mm", "millimeter")),
                )
                .with_children(vec![scoord]),
            ],
        );
        section.continuous = true;
        let v = view(container("Report", vec![section]));
        assert_eq!(v.tree.id, NodeId(vec![]));
        assert_eq!(v.tree.relationship, "");
        assert_eq!(v.tree.concept, "Report (99TEST X)");
        let sec = &v.tree.children[0];
        assert_eq!(sec.id, NodeId(vec![1]));
        assert_eq!(sec.relationship, "CONTAINS");
        let ids: Vec<_> = sec.children.iter().map(|n| n.id.clone()).collect();
        assert_eq!(
            ids,
            vec![NodeId(vec![1, 1]), NodeId(vec![1, 2]), NodeId(vec![1, 3])]
        );
        assert_eq!(sec.children[1].value, "b", "merged texts keep their nodes");
        let region = &sec.children[2].children[0];
        assert_eq!(region.id, NodeId(vec![1, 3, 1]));
        assert_eq!(region.concept, "Image Region (DCM 111030)");
        assert_eq!(region.children[0].id, NodeId(vec![1, 3, 1, 1]));
        assert_eq!(region.children[0].value, "1.2");
    }

    #[test]
    fn json_objects_and_arrays_are_pretty_printed_in_key_order() {
        assert_eq!(
            format_json(r#" {"z":1,"a":[true,null,{}],"s":"x, {y}: \"q\"","e":[]} "#).as_deref(),
            Some(
                "{\n  \"z\": 1,\n  \"a\": [\n    true,\n    null,\n    {}\n  ],\n  \"s\": \"x, {y}: \\\"q\\\"\",\n  \"e\": []\n}"
            )
        );
        assert_eq!(format_json("[ 1 ,2 ]").as_deref(), Some("[\n  1,\n  2\n]"));
    }

    #[test]
    fn scalars_and_invalid_json_are_not_json_blocks() {
        for t in [
            "12",
            "true",
            "\"texte\"",
            "null",
            "{a: 1}",
            "[1, 2",
            "{\"a\":1} x",
            "",
            "Nodule",
        ] {
            assert_eq!(format_json(t), None, "{t:?}");
        }
    }

    #[test]
    fn json_text_is_formatted_in_the_document_and_raw_in_the_tree() {
        let raw = r#"{"score":4,"labels":["a","b"]}"#;
        let v = view(container("Report", vec![text("Données", raw)]));
        assert_eq!(
            v.blocks,
            vec![Block::Json {
                id: NodeId(vec![1]),
                label: Some("Données".into()),
                text: "{\n  \"score\": 4,\n  \"labels\": [\n    \"a\",\n    \"b\"\n  ]\n}".into(),
            }]
        );
        assert_eq!(v.tree.children[0].value, raw);
    }

    #[test]
    fn json_text_is_not_merged_into_a_continuous_flow() {
        let mut section = container(
            "Section",
            vec![text("T", "a"), text("T", "[1]"), text("T", "b")],
        );
        section.continuous = true;
        let v = view(container("Report", vec![section]));
        let kinds: Vec<&str> = v
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Paragraph { .. } => Some("p"),
                Block::Json { .. } => Some("json"),
                _ => None,
            })
            .collect();
        assert_eq!(kinds, vec!["p", "json", "p"]);
    }
}
