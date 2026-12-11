//! Icons shared by the panels: target (go to an item), eye (show/hide),
//! cross (remove), download, beam's-eye view, key image star,
//! the toolbar icons (`tool_icon`, `layout_icon`, `chevron_icon`)
//! and the app's mark for the top bar.

use leptos::prelude::*;

/// Target icon: goes to the item (segment, RT structure).
pub fn target_icon() -> impl IntoView {
    view! {
        <svg class="btn-icon" viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">
            <circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" stroke-width="1.5" />
            <circle cx="8" cy="8" r="2.5" fill="none" stroke="currentColor" stroke-width="1.5" />
            <path d="M8 0v3M8 13v3M0 8h3M13 8h3" stroke="currentColor" stroke-width="1.5" />
        </svg>
    }
}

/// Download icon: an arrow down onto a tray.
pub fn download_icon() -> impl IntoView {
    view! {
        <svg class="btn-icon" viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">
            <path
                d="M8 1.5v8.5M4.5 6.5L8 10l3.5-3.5M2 11v3h12v-3"
                fill="none"
                stroke="currentColor"
                stroke-width="1.5"
                stroke-linecap="round"
                stroke-linejoin="round"
            />
        </svg>
    }
}

/// A tracing (the generic thumbnail of a waveform series).
pub fn waveform_icon() -> impl IntoView {
    view! {
        <svg class="waveform-icon" viewBox="0 0 32 16" width="40" height="20" aria-hidden="true">
            <path
                d="M0 10h8l2-2 2 2h2l2 -9 3 14 2-5h3l2-3 2 3h4"
                fill="none"
                stroke="currentColor"
                stroke-width="1.5"
                stroke-linecap="round"
                stroke-linejoin="round"
            />
        </svg>
    }
}

/// Fit to width: a sheet with arrows to its sides (a document's zoom).
pub fn fit_width_icon() -> impl IntoView {
    view! {
        <svg class="btn-icon" viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">
            <path
                d="M4.5 2h7v12h-7zM1 8h2.5M15 8h-2.5M2 6.5L.8 8 2 9.5M14 6.5l1.2 1.5L14 9.5"
                fill="none"
                stroke="currentColor"
                stroke-width="1.3"
                stroke-linecap="round"
                stroke-linejoin="round"
            />
        </svg>
    }
}

/// Whole page: a sheet inside a frame (a document's zoom).
pub fn fit_page_icon() -> impl IntoView {
    view! {
        <svg class="btn-icon" viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">
            <path
                d="M1.5 1.5h13v13h-13zM5.5 4h5v8h-5z"
                fill="none"
                stroke="currentColor"
                stroke-width="1.3"
                stroke-linejoin="round"
            />
        </svg>
    }
}

/// Cross icon: removes the item (a loaded segmentation or structure set).
pub fn cross_icon() -> impl IntoView {
    view! {
        <svg class="btn-icon" viewBox="0 0 16 16" width="12" height="12" aria-hidden="true">
            <path d="M3.5 3.5l9 9M12.5 3.5l-9 9" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" />
        </svg>
    }
}

/// Beam's-eye view: a source over its divergent field (looks at the CT
/// from a beam's source).
pub fn beam_view_icon() -> impl IntoView {
    view! {
        <svg class="btn-icon" viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">
            <circle cx="8" cy="2.6" r="1.6" fill="currentColor" />
            <path
                d="M7 4.2L3 13.5M9 4.2l4 9.3M2 13.5h12"
                fill="none"
                stroke="currentColor"
                stroke-width="1.4"
                stroke-linecap="round"
                stroke-linejoin="round"
            />
        </svg>
    }
}

/// Back arrow: returns to the previous state (the previous zoom of a chart).
pub fn back_icon() -> impl IntoView {
    view! {
        <svg class="btn-icon" viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">
            <path
                d="M6 3.5L2 7.5l4 4M2.5 7.5H10a4 4 0 0 1 0 8"
                fill="none"
                stroke="currentColor"
                stroke-width="1.6"
                stroke-linecap="round"
                stroke-linejoin="round"
            />
        </svg>
    }
}

/// Gear: the settings dialog of the top bar.
pub fn gear_icon() -> impl IntoView {
    view! {
        <svg class="btn-icon" viewBox="0 0 24 24" width="18" height="18" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
            <circle cx="12" cy="12" r="3" />
            <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z" />
        </svg>
    }
}

/// Information icon: a letter « i » in a circle (« À propos »).
pub fn info_icon() -> impl IntoView {
    view! {
        <svg class="btn-icon" viewBox="0 0 24 24" width="18" height="18" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round">
            <circle cx="12" cy="12" r="9.2" />
            <path d="M12 11v5.5" />
            <circle cx="12" cy="7.6" r="0.6" fill="currentColor" />
        </svg>
    }
}

/// Eye icon, struck through when the item is hidden.
pub fn eye_icon(shown: Signal<bool>) -> impl IntoView {
    view! {
        <svg class="btn-icon" viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">
            <path
                d="M1 8c1.8-3.2 4.2-4.8 7-4.8s5.2 1.6 7 4.8c-1.8 3.2-4.2 4.8-7 4.8S2.8 11.2 1 8z"
                fill="none"
                stroke="currentColor"
                stroke-width="1.4"
                stroke-linejoin="round"
            />
            <circle cx="8" cy="8" r="2.2" fill="currentColor" />
            {move || (!shown.get()).then(|| view! {
                <path d="M2 14L14 2" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" />
            })}
        </svg>
    }
}

/// The app's name, "OxideViewer by Alambec", "by Alambec" smaller. Written
/// here, never read from `config.json`: a deployment cannot rename the app.
pub fn wordmark() -> impl IntoView {
    view! {
        <span class="wordmark">
            // The space is read and copied; the flex gap spaces the two.
            "OxideViewer "
            <small class="wordmark-by">"by Alambec"</small>
        </span>
    }
}

/// The app's mark (`assets/logo.svg`): the shown slice, in oxide, with the
/// crosshair, over the next slice of the stack, through a scanner gantry.
pub fn logo_mark() -> impl IntoView {
    view! {
        <svg class="logo-mark" viewBox="0 0 64 64" width="28" height="28" aria-hidden="true">
            <defs>
                <mask id="logo-crosshair">
                    <rect width="64" height="64" fill="#fff" />
                    <path
                        d="M17.5 24.3L27.6 28.3M36.4 31.7L46.5 35.7M46.5 24.3L36.4 28.3M27.6 31.7L17.5 35.7"
                        stroke="#000"
                        stroke-width="2.4"
                    />
                </mask>
            </defs>
            <path
                d="M9.1 22A25 25 0 0 1 54.9 22M12 47A25 25 0 0 0 52 47"
                fill="none"
                stroke="#e1e1e1"
                stroke-width="3.2"
            />
            <path d="M4 38L8 38L32 47L56 38L60 38L32 50.6Z" fill="#e1e1e1" />
            <path d="M4 30L32 19L60 30L32 41Z" fill="#d4622a" mask="url(#logo-crosshair)" />
        </svg>
    }
}

/// Icons of the viewer toolbar, drawn on a 24 × 24 grid in `currentColor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolIcon {
    WindowLevel,
    Pan,
    Zoom,
    StackScroll,
    Crosshair,
    Length,
    Angle,
    Ellipse,
    Rectangle,
    Probe,
    Arrow,
    /// Two tilted segments and their dashed perpendiculars.
    Cobb,
    Polygon,
    Freehand,
    Polyline,
    Reset,
    Invert,
    /// « Pixels nets »: pixels drawn as squares, without smoothing.
    SharpPixels,
    /// Window presets (« Fenêtres CT »): three bars, from outlined to filled — a grey scale.
    WindowPresets,
    Rotate,
    FlipHorizontal,
    FlipVertical,
    Play,
    Pause,
    Mpr,
    /// Volume rendering: a lit ball.
    Volume,
    /// One slice: a disc cut in a square image.
    Slice,
    /// A slab (BF-04): three slices between the two planes that bound them.
    Slab,
    ReferenceLines,
    SyncSlices,
    SyncWindow,
    /// « Comparer » (BF-06): two panes, the left one dated earlier (a clock).
    Compare,
    /// « Synchroniser ici »: two chain links.
    Link,
    /// « Délier »: the chain broken.
    Unlink,
    Tags,
    Capture,
    /// A key image (BF-26): an outlined star, filled once the image is marked.
    Star,
    StarFilled,
}

/// A five-pointed star in a 24 × 24 box (key images).
const STAR_PATH: &str = "M12 3.2l2.6 5.5 6 .8-4.4 4.2 1.1 6-5.3-2.9-5.3 2.9 1.1-6-4.4-4.2 6-.8z";

/// The star of a cell's key image badge (`svg.btn-icon`, filled, 14 px).
pub fn star_icon() -> impl IntoView {
    view! {
        <svg class="btn-icon" viewBox="0 0 24 24" width="14" height="14" aria-hidden="true">
            <path d=STAR_PATH fill="currentColor" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" />
        </svg>
    }
}

/// A toolbar icon (`svg.tool-icon`, stroked, 18 px).
pub fn tool_icon(icon: ToolIcon) -> impl IntoView {
    let body = match icon {
        ToolIcon::WindowLevel => view! {
            <circle cx="12" cy="12" r="8.5" />
            <path d="M12 3.5a8.5 8.5 0 0 1 0 17z" fill="currentColor" />
        }
        .into_any(),
        ToolIcon::Pan => view! {
            <path d="M12 3v18M3 12h18M9 6l3-3 3 3M9 18l3 3 3-3M6 9l-3 3 3 3M18 9l3 3-3 3" />
        }
        .into_any(),
        ToolIcon::Zoom => view! {
            <circle cx="10.5" cy="10.5" r="6.5" />
            <path d="M15.3 15.3L21 21M7.5 10.5h6M10.5 7.5v6" />
        }
        .into_any(),
        ToolIcon::StackScroll => view! {
            <path d="M12 3.5l8.5 4.25L12 12 3.5 7.75z" />
            <path d="M3.5 12L12 16.25 20.5 12M3.5 16.25L12 20.5l8.5-4.25" />
        }
        .into_any(),
        ToolIcon::Crosshair => view! {
            <path d="M12 2.5v7M12 14.5v7M2.5 12h7M14.5 12h7" />
            <circle cx="12" cy="12" r="1.2" fill="currentColor" stroke="none" />
        }
        .into_any(),
        ToolIcon::Length => view! { <path d="M5 19L19 5M3 17l4 4M17 3l4 4M10 14l-1.5-1.5M14 10l-1.5-1.5" /> }
            .into_any(),
        ToolIcon::Angle => view! {
            <path d="M20 5L4 19h16" />
            <path d="M10 19a6 6 0 0 0-1.5-3.95" />
        }
        .into_any(),
        ToolIcon::Ellipse => view! { <ellipse cx="12" cy="12" rx="9" ry="6" /> }.into_any(),
        ToolIcon::Rectangle => view! { <rect x="3.5" y="6" width="17" height="12" rx="1" /> }.into_any(),
        ToolIcon::Probe => view! {
            <circle cx="12" cy="9" r="5.5" />
            <circle cx="12" cy="9" r="1.5" fill="currentColor" stroke="none" />
            <path d="M12 14.5V21" />
        }
        .into_any(),
        ToolIcon::Arrow => view! { <path d="M19 5L6 18M6 10.5V18h7.5" /> }.into_any(),
        ToolIcon::Cobb => view! {
            <path d="M3.5 7.5L15 3.5M9 20.5l11.5-4" />
            <path d="M9.5 5.5l2.5 7.5M14.5 18.5L12 11" stroke-dasharray="2 2" />
        }
        .into_any(),
        ToolIcon::Polygon => view! {
            <path d="M4 9l8.5-5.5L20 8.5l-2.5 11h-11z" stroke-linejoin="round" />
        }
        .into_any(),
        ToolIcon::Freehand => view! {
            <path d="M5 8.5c2-4.5 9.5-5.5 13-2.5s2 9-2 11-9.5 2.5-11.5-1S3.5 11 5 8.5z" />
        }
        .into_any(),
        ToolIcon::Polyline => view! {
            <path d="M3 17.5l5-9.5 5.5 6.5 3.5-9 4 4" stroke-linejoin="round" />
            <circle cx="8" cy="8" r="1.4" fill="currentColor" stroke="none" />
            <circle cx="13.5" cy="14.5" r="1.4" fill="currentColor" stroke="none" />
            <circle cx="17" cy="5.5" r="1.4" fill="currentColor" stroke="none" />
        }
        .into_any(),
        ToolIcon::Reset => view! { <path d="M3.5 12a8.5 8.5 0 1 0 2.5-6L3.5 8.5M3.5 3.5v5h5" /> }
            .into_any(),
        ToolIcon::Invert => view! {
            <rect x="4" y="4" width="16" height="16" rx="2" />
            <path d="M20 4v14a2 2 0 0 1-2 2H4z" fill="currentColor" />
        }
        .into_any(),
        ToolIcon::SharpPixels => view! {
            <rect x="4" y="4" width="16" height="16" rx="1" />
            <path d="M4 9.33h16M4 14.67h16M9.33 4v16M14.67 4v16" />
            <rect x="4" y="4" width="5.33" height="5.33" fill="currentColor" stroke="none" />
            <rect x="14.67" y="4" width="5.33" height="5.33" fill="currentColor" stroke="none" />
            <rect x="9.33" y="9.33" width="5.33" height="5.33" fill="currentColor" stroke="none" />
            <rect x="4" y="14.67" width="5.33" height="5.33" fill="currentColor" stroke="none" />
            <rect x="14.67" y="14.67" width="5.33" height="5.33" fill="currentColor" stroke="none" />
        }
        .into_any(),
        ToolIcon::WindowPresets => view! {
            <rect x="3.5" y="4" width="17" height="4" rx="1" />
            <rect x="3.5" y="10" width="17" height="4" rx="1" fill="currentColor" fill-opacity="0.45" />
            <rect x="3.5" y="16" width="17" height="4" rx="1" fill="currentColor" />
        }
        .into_any(),
        ToolIcon::Rotate => view! {
            <rect x="3" y="10" width="11" height="11" rx="1.5" />
            <path d="M9 4.5h3.5a6 6 0 0 1 6 6V14M15.5 11l3 3 3-3" />
        }
        .into_any(),
        ToolIcon::FlipHorizontal => view! {
            <path d="M12 3v18" stroke-dasharray="2 2.5" />
            <path d="M9 6.5L3 17.5h6z" fill="currentColor" />
            <path d="M15 6.5l6 11h-6z" />
        }
        .into_any(),
        ToolIcon::FlipVertical => view! {
            <path d="M3 12h18" stroke-dasharray="2 2.5" />
            <path d="M6.5 9L17.5 3v6z" fill="currentColor" />
            <path d="M6.5 15l11 6v-6z" />
        }
        .into_any(),
        ToolIcon::Play => view! { <path d="M7 4.5v15l12-7.5z" fill="currentColor" /> }.into_any(),
        ToolIcon::Pause => view! {
            <path d="M7 5h3v14H7zM14 5h3v14h-3z" fill="currentColor" stroke="none" />
        }
        .into_any(),
        ToolIcon::Mpr => view! {
            <path d="M12 2.5l8.5 4.75v9.5L12 21.5l-8.5-4.75v-9.5z" />
            <path d="M3.5 7.25L12 12l8.5-4.75M12 12v9.5" />
        }
        .into_any(),
        ToolIcon::Volume => view! {
            <circle cx="12" cy="12" r="8.5" />
            <path d="M3.5 12a8.5 3 0 0 0 17 0" />
            <path d="M12 3.5a8.5 8.5 0 0 1 0 17a5 8.5 0 0 0 0-17z" fill="currentColor" stroke="none" opacity="0.45" />
        }
        .into_any(),
        ToolIcon::Slice => view! {
            <rect x="3.5" y="3.5" width="17" height="17" rx="1.5" />
            <circle cx="12" cy="12" r="5" fill="currentColor" stroke="none" opacity="0.45" />
        }
        .into_any(),
        ToolIcon::Slab => view! {
            <path d="M3.5 4.5h17M3.5 19.5h17" />
            <path d="M7 9h10M7 12h10M7 15h10" opacity="0.6" />
        }
        .into_any(),
        ToolIcon::ReferenceLines => view! {
            <rect x="3" y="3" width="18" height="18" rx="2" />
            <path d="M3 15.5L21 8.5" stroke-dasharray="3 2" />
        }
        .into_any(),
        ToolIcon::SyncSlices => view! {
            <rect x="2" y="5" width="8" height="14" rx="1.5" />
            <rect x="14" y="5" width="8" height="14" rx="1.5" />
            <path d="M2 11h8M14 11h8M10 15h4" />
        }
        .into_any(),
        ToolIcon::SyncWindow => view! {
            <circle cx="7" cy="12" r="4.5" />
            <path d="M7 7.5a4.5 4.5 0 0 1 0 9z" fill="currentColor" />
            <circle cx="17" cy="12" r="4.5" />
            <path d="M17 7.5a4.5 4.5 0 0 1 0 9z" fill="currentColor" />
        }
        .into_any(),
        ToolIcon::Compare => view! {
            <rect x="2" y="5" width="9" height="14" rx="1.5" />
            <rect x="13" y="5" width="9" height="14" rx="1.5" />
            <circle cx="17.5" cy="12" r="3" />
            <path d="M17.5 10.3V12l1.2 1" />
        }
        .into_any(),
        ToolIcon::Link => view! {
            <path d="M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1" />
            <path d="M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1" />
        }
        .into_any(),
        ToolIcon::Unlink => view! {
            <path d="M13 6.3a4 4 0 0 1 5.7 5.7l-1.5 1.5" />
            <path d="M11 17.7a4 4 0 0 1-5.7-5.7l1.5-1.5" />
            <path d="M4 4l3 3M20 20l-3-3M9 3v2.5M3 9h2.5M15 21v-2.5M21 15h-2.5" />
        }
        .into_any(),
        ToolIcon::Tags => view! {
            <path d="M3 3h8.5l9.5 9.5-8.5 8.5L3 11.5z" />
            <circle cx="7.5" cy="7.5" r="1.5" fill="currentColor" stroke="none" />
        }
        .into_any(),
        ToolIcon::Capture => view! {
            <path d="M4 7h3l2-3h6l2 3h3a1 1 0 0 1 1 1v11a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V8a1 1 0 0 1 1-1z" />
            <circle cx="12" cy="13" r="3.5" />
        }
        .into_any(),
        ToolIcon::Star => view! { <path d=STAR_PATH /> }.into_any(),
        ToolIcon::StarFilled => view! { <path d=STAR_PATH fill="currentColor" /> }.into_any(),
    };
    view! {
        <svg
            class="tool-icon"
            viewBox="0 0 24 24"
            width="18"
            height="18"
            fill="none"
            stroke="currentColor"
            stroke-width="1.7"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden="true"
        >
            {body}
        </svg>
    }
}

/// A grid of `rows` × `cols` cells, for the layout buttons.
pub fn layout_icon(rows: u8, cols: u8) -> impl IntoView {
    let mut d = String::new();
    for c in 1..cols {
        let x = 3.0 + 18.0 * f32::from(c) / f32::from(cols);
        d.push_str(&format!("M{x} 3V21"));
    }
    for r in 1..rows {
        let y = 3.0 + 18.0 * f32::from(r) / f32::from(rows);
        d.push_str(&format!("M3 {y}H21"));
    }
    view! {
        <svg
            class="tool-icon"
            viewBox="0 0 24 24"
            width="18"
            height="18"
            fill="none"
            stroke="currentColor"
            stroke-width="1.7"
            stroke-linejoin="round"
            aria-hidden="true"
        >
            <rect x="3" y="3" width="18" height="18" rx="1.5" />
            <path d=d />
        </svg>
    }
}

/// Icon of the side panels' fold buttons: a double chevron pointing right,
/// turned by CSS so that it points towards the panel's edge (fold), or back
/// out when the panel is folded.
pub fn panel_toggle_icon() -> impl IntoView {
    view! {
        <svg
            class="panel-toggle-icon"
            viewBox="0 0 16 16"
            width="14"
            height="14"
            fill="none"
            stroke="currentColor"
            stroke-width="1.6"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden="true"
        >
            <path d="M4 3.5l4.5 4.5L4 12.5M9 3.5l4.5 4.5L9 12.5" />
        </svg>
    }
}

/// Small downward chevron of a toolbar menu.
pub fn chevron_icon() -> impl IntoView {
    view! {
        <svg
            class="chevron-icon"
            viewBox="0 0 12 12"
            width="10"
            height="10"
            fill="none"
            stroke="currentColor"
            stroke-width="1.6"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden="true"
        >
            <path d="M3 4.5l3 3 3-3" />
        </svg>
    }
}
