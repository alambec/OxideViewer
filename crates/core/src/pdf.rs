//! PDF pages rendered to RGBA pixels by `hayro` (pure Rust): the viewer
//! draws the pages of an encapsulated PDF (see [`crate::document`]) into
//! canvases, under the app's own Content-Security-Policy, without the
//! browser's PDF plugin and without running anything the PDF carries.

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::{LoadPdfError, Pdf};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};

/// Longest side of a rendered page, in pixels.
pub const MAX_SIDE: u32 = 8192;
/// Largest rendered page, in pixels (96 MiB of RGBA).
pub const MAX_PIXELS: u64 = 24 * 1024 * 1024;

/// Size of a page as shown (rotation applied), in PDF points (1/72 in).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageSize {
    pub width: f32,
    pub height: f32,
}

/// A rendered page: `width × height` RGBA pixels, row by row, opaque.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedPage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Why a PDF cannot be shown.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PdfError {
    #[error("PDF protégé par un mot de passe")]
    Encrypted,
    #[error("PDF illisible")]
    Invalid,
    #[error("le PDF n'a aucune page")]
    NoPages,
    #[error("page {0} absente du PDF")]
    NoSuchPage(usize),
}

/// A parsed PDF.
pub struct PdfFile {
    pdf: Pdf,
}

impl std::fmt::Debug for PdfFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PdfFile")
            .field("pages", &self.page_count())
            .finish()
    }
}

/// Text of a PDF string: UTF-16 after its byte order mark, UTF-8 after
/// its own, else PDFDocEncoding read as Latin-1.
fn pdf_text(bytes: &[u8]) -> String {
    let text = match bytes {
        [0xFE, 0xFF, rest @ ..] => {
            let units: Vec<u16> = rest
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_be_bytes(*c))
                .collect();
            String::from_utf16_lossy(&units)
        }
        [0xFF, 0xFE, rest @ ..] => {
            let units: Vec<u16> = rest
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            String::from_utf16_lossy(&units)
        }
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => bytes.iter().map(|&b| char::from(b)).collect(),
    };
    text.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_owned()
}

impl PdfFile {
    /// Parses `data` (leading bytes before `%PDF-` skipped); a PDF whose
    /// user password is empty opens, another protected one is refused.
    pub fn open(data: &[u8]) -> Result<PdfFile, PdfError> {
        let start = crate::document::pdf_start(data).unwrap_or(0);
        let pdf = Pdf::new(data[start..].to_vec()).map_err(|e| match e {
            LoadPdfError::Decryption(_) => PdfError::Encrypted,
            _ => PdfError::Invalid,
        })?;
        let file = PdfFile { pdf };
        if file.page_count() == 0 {
            return Err(PdfError::NoPages);
        }
        Ok(file)
    }

    pub fn page_count(&self) -> usize {
        self.pdf.pages().len()
    }

    /// Size of every page, in order.
    pub fn page_sizes(&self) -> Vec<PageSize> {
        self.pdf
            .pages()
            .iter()
            .map(|p| {
                let (width, height) = p.render_dimensions();
                PageSize {
                    width: width.max(1.0),
                    height: height.max(1.0),
                }
            })
            .collect()
    }

    /// Title of the document information dictionary, if any.
    pub fn title(&self) -> Option<String> {
        let title = pdf_text(self.pdf.metadata().title.as_deref()?);
        Some(title).filter(|t| !t.is_empty())
    }

    /// Page `index` (0-based) at `scale` pixels per point, on white; the
    /// scale is lowered to keep within [`MAX_SIDE`] and [`MAX_PIXELS`].
    pub fn render(&self, index: usize, scale: f32) -> Result<RenderedPage, PdfError> {
        let pages = self.pdf.pages();
        let page = pages.get(index).ok_or(PdfError::NoSuchPage(index + 1))?;
        let (width, height) = page.render_dimensions();
        let size = PageSize {
            width: width.max(1.0),
            height: height.max(1.0),
        };
        let scale = clamp_scale(size, scale);
        let cache = RenderCache::new();
        let pixmap = render(
            page,
            &cache,
            &InterpreterSettings::default(),
            // Hinting snaps small glyphs to whole pixels and loses strokes
            // (the « t » of 11 pt text at a fitted zoom): smoother text reads
            // better on screen.
            &RenderSettings {
                hinting: false,
                ..RenderSettings::default()
            },
            &PixmapSettings {
                x_scale: scale,
                y_scale: scale,
                bg_color: WHITE,
            },
        );
        Ok(RenderedPage {
            width: u32::from(pixmap.width()),
            height: u32::from(pixmap.height()),
            // Opaque background: premultiplied and straight alpha are the same.
            rgba: pixmap.data_as_u8_slice().to_vec(),
        })
    }
}

/// `scale` (pixels per point), lowered so that a page of `size` keeps
/// within [`MAX_SIDE`] and [`MAX_PIXELS`], and at least one pixel wide.
pub fn clamp_scale(size: PageSize, scale: f32) -> f32 {
    let mut scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let longest = size.width.max(size.height);
    scale = scale.min(MAX_SIDE as f32 / longest);
    let pixels = f64::from(size.width) * f64::from(size.height) * f64::from(scale).powi(2);
    if pixels > MAX_PIXELS as f64 {
        scale *= (MAX_PIXELS as f64 / pixels).sqrt() as f32;
    }
    scale.max(1.0 / size.width.min(size.height))
}

/// A small PDF (tests, seed): one page per entry of `pages`, each a list of
/// content stream operators drawn on an A4 page (595 × 842 pt) with
/// Helvetica as `/F1` and Helvetica-Bold as `/F2`; `title` goes into the
/// document information dictionary.
pub fn simple_pdf(title: &str, pages: &[String]) -> Vec<u8> {
    let mut objects: Vec<Vec<u8>> = Vec::new();
    // 1 catalog, 2 pages, 3 info, 4 F1, 5 F2, then (page, content) pairs.
    let kids: Vec<String> = (0..pages.len())
        .map(|k| format!("{} 0 R", 6 + 2 * k))
        .collect();
    objects.push(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    objects.push(
        format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            pages.len()
        )
        .into_bytes(),
    );
    let mut info = b"<< /Producer (OxideViewer) /Title <FEFF".to_vec();
    for unit in title.encode_utf16() {
        info.extend(format!("{unit:04X}").bytes());
    }
    info.extend(b"> >>");
    objects.push(info);
    for font in ["Helvetica", "Helvetica-Bold"] {
        objects.push(
            format!(
                "<< /Type /Font /Subtype /Type1 /BaseFont /{font} /Encoding /WinAnsiEncoding >>"
            )
            .into_bytes(),
        );
    }
    for (k, content) in pages.iter().enumerate() {
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] \
                 /Resources << /Font << /F1 4 0 R /F2 5 0 R >> >> /Contents {} 0 R >>",
                7 + 2 * k
            )
            .into_bytes(),
        );
        let mut stream = format!("<< /Length {} >>\nstream\n", content.len()).into_bytes();
        stream.extend(content.as_bytes());
        stream.extend(b"\nendstream");
        objects.push(stream);
    }
    let mut out = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::new();
    for (k, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n", k + 1).bytes());
        out.extend(object);
        out.extend(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
    for offset in offsets {
        out.extend(format!("{offset:010} 00000 n \n").bytes());
    }
    out.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R /Info 3 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .bytes(),
    );
    out
}

/// `text` as a PDF literal string in WinAnsiEncoding (Latin-1 for the
/// characters it shares, `?` for the others), escaped.
pub fn pdf_literal(text: &str) -> String {
    let mut out = String::from("(");
    for c in text.chars() {
        match c {
            '(' | ')' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x80 && !c.is_control() => out.push(c),
            c if (0xA0..=0xFF).contains(&(c as u32)) => {
                out.push_str(&format!("\\{:03o}", c as u32));
            }
            _ => out.push('?'),
        }
    }
    out.push(')');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<u8> {
        simple_pdf(
            "Compte rendu – fantôme",
            &[
                format!(
                    "BT /F2 24 Tf 72 760 Td {} Tj ET 0 0.4 0.8 rg 72 600 200 50 re f",
                    pdf_literal("Résultats (été)")
                ),
                "0 0 0 rg 0 0 595 842 re f".into(),
            ],
        )
    }

    #[test]
    fn pages_are_counted_and_sized() {
        let pdf = PdfFile::open(&sample()).unwrap();
        assert_eq!(pdf.page_count(), 2);
        assert_eq!(
            pdf.page_sizes(),
            vec![
                PageSize {
                    width: 595.0,
                    height: 842.0
                };
                2
            ]
        );
        assert_eq!(pdf.title().as_deref(), Some("Compte rendu – fantôme"));
    }

    #[test]
    fn a_page_renders_at_the_requested_scale() {
        let pdf = PdfFile::open(&sample()).unwrap();
        let page = pdf.render(0, 0.5).unwrap();
        assert_eq!((page.width, page.height), (297, 421));
        assert_eq!(page.rgba.len(), 297 * 421 * 4);
        let at = |x: u32, y: u32| {
            let i = ((y * page.width + x) * 4) as usize;
            [
                page.rgba[i],
                page.rgba[i + 1],
                page.rgba[i + 2],
                page.rgba[i + 3],
            ]
        };
        // White paper, the blue rectangle (72..272 × 600..650 pt, y up: 96..121 px down).
        assert_eq!(at(10, 10), [255, 255, 255, 255]);
        assert_eq!(at(86, 110), [0, 102, 204, 255]);
        // Some dark text pixels above the title baseline (760 pt → 41 px down).
        let dark = (28..42)
            .flat_map(|y| (36..200).map(move |x| (x, y)))
            .filter(|&(x, y)| at(x, y)[0] < 100)
            .count();
        assert!(dark > 50, "{dark} dark pixels");
        // The second page is black.
        let black = pdf.render(1, 0.1).unwrap();
        assert!(black.rgba.chunks(4).all(|p| p == [0, 0, 0, 255]));
        assert_eq!(pdf.render(2, 1.0), Err(PdfError::NoSuchPage(3)));
    }

    #[test]
    fn scales_keep_pages_within_bounds() {
        let a4 = PageSize {
            width: 595.0,
            height: 842.0,
        };
        assert_eq!(clamp_scale(a4, 2.0), 2.0);
        assert_eq!(clamp_scale(a4, f32::NAN), 1.0);
        let huge = clamp_scale(a4, 100.0);
        assert!(842.0 * huge <= MAX_SIDE as f32 + 0.5);
        assert!((595.0 * huge) as u64 * (842.0 * huge) as u64 <= MAX_PIXELS);
        let banner = PageSize {
            width: 14400.0,
            height: 10.0,
        };
        assert!(14400.0 * clamp_scale(banner, 4.0) <= MAX_SIDE as f32 + 0.5);
    }

    #[test]
    fn garbage_and_empty_documents_are_refused() {
        assert_eq!(PdfFile::open(b"hello").unwrap_err(), PdfError::Invalid);
        let empty = simple_pdf("", &[]);
        assert!(matches!(
            PdfFile::open(&empty),
            Err(PdfError::NoPages | PdfError::Invalid)
        ));
    }

    #[test]
    fn literals_are_escaped_in_win_ansi() {
        assert_eq!(pdf_literal("a(b)\\é"), "(a\\(b\\)\\\\\\351)");
        assert_eq!(pdf_literal("€"), "(?)");
    }

    #[test]
    fn info_strings_are_decoded() {
        assert_eq!(pdf_text(b"\xFE\xFF\x00A\x00\xE9"), "Aé");
        assert_eq!(pdf_text(b"Caf\xE9"), "Café");
        assert_eq!(pdf_text(b"\xEF\xBB\xBFok"), "ok");
    }
}
