//! Viewer toolbar: icon buttons in sections (mouse tools, measurements,
//! image, cine, layout), the less used ones in a menu behind a chevron.

use leptos::prelude::*;
use wasm_bindgen::JsCast;

use crate::components::icons::{ToolIcon, chevron_icon, layout_icon, tool_icon};
use crate::components::layout::{LAYOUT_PRESETS, Layout};
use crate::components::slab_menu::SlabMenuItems;
use crate::components::viewport::{Tool, ViewState};
use crate::components::window_preset_menu::WindowPresetItems;
use crate::i18n::{tr, trf};
use crate::keymap::{KeyAction, hinted};
use crate::vrt::VrtOpen;
use crate::window_presets::preset_of;

/// The toolbar's menus; at most one is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Menu {
    Measurements,
    Image,
    Cine,
    Layout,
    Vrt,
    Slab,
    WindowPresets,
}

impl Menu {
    fn testid(self) -> &'static str {
        match self {
            Menu::Measurements => "menu-measurements",
            Menu::Image => "menu-image",
            Menu::Cine => "menu-cine",
            Menu::Layout => "menu-layout",
            Menu::Vrt => "layout-vrt-menu",
            Menu::Slab => "slab-menu",
            Menu::WindowPresets => "menu-wl-presets",
        }
    }
}

/// Mouse tools of the measurements menu: the chosen one shows on its chevron.
const MENU_MEASUREMENT_TOOLS: [(Tool, ToolIcon); 7] = [
    (Tool::Angle, ToolIcon::Angle),
    (Tool::Cobb, ToolIcon::Cobb),
    (Tool::Polyline, ToolIcon::Polyline),
    (Tool::RectangleRoi, ToolIcon::Rectangle),
    (Tool::Polygon, ToolIcon::Polygon),
    (Tool::Freehand, ToolIcon::Freehand),
    (Tool::Arrow, ToolIcon::Arrow),
];

/// The tooltip of a button: a text, or a text followed by the key of its action in force
/// (« Réinitialiser (R) », BF-28).
#[derive(Debug, Clone, Copy)]
enum Title {
    Plain(&'static str),
    Key(&'static str, KeyAction),
}

impl Title {
    fn text(self) -> String {
        match self {
            Title::Plain(text) => tr(text).to_owned(),
            Title::Key(text, action) => hinted(text, action),
        }
    }
}

#[component]
pub fn Toolbar(
    tool: RwSignal<Tool>,
    /// State of the active viewport.
    target: Signal<RwSignal<ViewState>>,
    active: Signal<usize>,
    playing: RwSignal<bool>,
    fps: RwSignal<u32>,
    /// Cine played backwards.
    reverse: RwSignal<bool>,
    layout: RwSignal<Layout>,
    /// Opens the active series in MPR.
    on_mpr: Callback<()>,
    /// Opens the active series in 3D (alone, or beside its MPR planes).
    on_vrt: Callback<VrtOpen>,
    /// Shows the active 3D cell's series in 2D again.
    on_2d: Callback<()>,
    /// Whether the active cell shows a 3D: « 2D » in place of « 3D ».
    active_is_vrt: Signal<bool>,
    /// Whether the other viewports show where the active image cuts them.
    reference_lines: RwSignal<bool>,
    /// Other viewports follow the active one's position / window.
    sync_slices: RwSignal<bool>,
    sync_voi: RwSignal<bool>,
    /// Why the active cell cannot show a slab (colour images, slide, report, 3D…), `None`
    /// when it can: the « Épaisseur » menu is greyed with that reason.
    #[prop(into)]
    slab_unavailable: Signal<Option<String>>,
    /// States of the cells showing the other MPR planes of the active cell's base: a slab
    /// chosen with Shift goes to them too.
    #[prop(into)]
    slab_peers: Signal<Vec<RwSignal<ViewState>>>,
    /// Why the active cell takes no CT window preset (not a grey CT image), `None` when it
    /// does: the « Fenêtres CT » menu is greyed with that reason.
    #[prop(into)]
    window_presets_unavailable: Signal<Option<String>>,
    /// « Réinitialiser »: the active cell reset as by `R` (`viewport::reset_cell`).
    on_reset: Callback<()>,
    /// « Pixels nets »: images drawn without smoothing between pixels (a preference of the
    /// user, for every cell); the button is pressed then.
    #[prop(into)]
    sharp_pixels: Signal<bool>,
    /// Turns « Pixels nets » on or off.
    on_sharp_pixels: Callback<()>,
    /// Whether the active cell's image is a key image of the current title
    /// (BF-26): the star is pressed.
    #[prop(into)]
    key_image_on: Signal<bool>,
    /// Why the active cell's image cannot be marked (`key_images::Refusal`),
    /// `None` when it can: the star is greyed with that reason.
    #[prop(into)]
    key_image_refusal: Signal<Option<String>>,
    /// Marks or unmarks the active cell's image, as `K` does.
    on_key_image: Callback<()>,
    /// « Comparer » (BF-06): the studies offered for the active cell's
    /// series (UID, badge text), the one compared with first; empty (the
    /// button greyed) while no prior is open.
    #[prop(into)]
    compare_offered: Signal<Vec<(String, String)>>,
    /// The study chosen in the list shown with two offered studies or more.
    compare_choice: RwSignal<Option<String>>,
    /// Why « Comparer » cannot run (no prior open, no image series in the
    /// active cell), `None` when it can.
    #[prop(into)]
    compare_refusal: Signal<Option<String>>,
    on_compare: Callback<()>,
    /// Why « Synchroniser ici » links nothing from the active cell, `None`
    /// when it can.
    #[prop(into)]
    sync_here_refusal: Signal<Option<String>>,
    /// « Synchroniser ici », as `L` does.
    on_sync_here: Callback<()>,
    /// Whether the active cell's series is linked: « Délier » is enabled.
    #[prop(into)]
    unlink_available: Signal<bool>,
    on_unlink: Callback<()>,
    /// Why visible cells do not follow the active one (frames of reference
    /// that differ, no link), said under the synchronisations.
    #[prop(into)]
    sync_note: Signal<Option<String>>,
) -> impl IntoView {
    let open = RwSignal::new(None::<Menu>);
    let close = move || open.set(None);
    // A press outside the open menu (its chevron included) closes it, as Escape does.
    let keys = window_event_listener(leptos::ev::keydown, move |ev| {
        if ev.key() == "Escape" && open.get_untracked().is_some() {
            open.set(None);
        }
    });
    let outside = window_event_listener(leptos::ev::pointerdown, move |ev| {
        let Some(menu) = open.get_untracked() else {
            return;
        };
        let inside = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            .and_then(|e| e.closest(".toolbar-menu").ok().flatten())
            .is_some_and(|m| m.get_attribute("data-testid").as_deref() == Some(menu.testid()));
        if !inside {
            open.set(None);
        }
    });
    on_cleanup(move || {
        keys.remove();
        outside.remove();
    });

    // A button of the bar: icon, its label for screen readers, the tooltip.
    let icon_button = move |testid: &'static str,
                            icon: ToolIcon,
                            label: &'static str,
                            title: Title,
                            on: Signal<Option<bool>>,
                            run: Box<dyn Fn() + Send + Sync>| {
        view! {
            <button
                type="button"
                class="tool icon-tool"
                data-testid=testid
                class:active=move || on.get() == Some(true)
                aria-pressed=move || on.get().map(|v| v.to_string())
                title=move || title.text()
                on:click=move |_| run()
            >
                {tool_icon(icon)}
                <span class="visually-hidden">{move || tr(label)}</span>
            </button>
        }
    };
    // An item of a menu: icon and label; `closes` once run unless it is a
    // setting the user may flip again (rotations, flips, synchronisations).
    let menu_item = move |testid: &'static str,
                          icon: ToolIcon,
                          label: &'static str,
                          title: Title,
                          on: Signal<Option<bool>>,
                          closes: bool,
                          run: Box<dyn Fn() + Send + Sync>| {
        view! {
            <button
                type="button"
                class="tool menu-item"
                data-testid=testid
                class:active=move || on.get() == Some(true)
                aria-pressed=move || on.get().map(|v| v.to_string())
                title=move || title.text()
                on:click=move |_| {
                    run();
                    if closes {
                        close();
                    }
                }
            >
                {tool_icon(icon)}
                <span>{move || tr(label)}</span>
            </button>
        }
    };
    // An action of a menu greyed with the reason it cannot run (`refusal`).
    let menu_action = move |testid: &'static str,
                            icon: ToolIcon,
                            label: &'static str,
                            title: Title,
                            refusal: Signal<Option<String>>,
                            run: Callback<()>| {
        view! {
            <button
                type="button"
                class="tool menu-item"
                data-testid=testid
                disabled=move || refusal.with(Option::is_some)
                title=move || refusal.get().unwrap_or_else(|| title.text())
                on:click=move |_| {
                    run.run(());
                    close();
                }
            >
                {tool_icon(icon)}
                <span>{move || tr(label)}</span>
            </button>
        }
    };
    let none = Signal::stored(None::<bool>);
    let is_tool = move |value: Tool| Signal::derive(move || Some(tool.get() == value));
    let set_tool =
        move |value: Tool| -> Box<dyn Fn() + Send + Sync> { Box::new(move || tool.set(value)) };
    let tool_button = move |testid, icon, label, title, value: Tool| {
        icon_button(
            testid,
            icon,
            label,
            Title::Key(title, KeyAction::Tool(value)),
            is_tool(value),
            set_tool(value),
        )
    };
    let tool_item = move |testid, icon, label, title, value: Tool| {
        menu_item(
            testid,
            icon,
            label,
            Title::Key(title, KeyAction::Tool(value)),
            is_tool(value),
            true,
            set_tool(value),
        )
    };
    let flag = move |on: RwSignal<bool>| Signal::derive(move || Some(on.get()));
    // A synchronisation toggled here is the user's choice: kept for the next sessions (BF-28).
    let preferences = use_context::<crate::preferences::UserPreferences>();
    let flip_kept = move |on: RwSignal<bool>,
                          field: fn(&mut crate::preferences::SyncPrefs) -> &mut Option<bool>|
          -> Box<dyn Fn() + Send + Sync> {
        Box::new(move || {
            on.update(|v| *v = !*v);
            let value = on.get_untracked();
            if let Some(p) = preferences {
                p.update(|prefs| *field(&mut prefs.sync) = Some(value));
            }
        })
    };
    let act = move |f: fn(&mut ViewState)| -> Box<dyn Fn() + Send + Sync> {
        Box::new(move || target.get_untracked().update(f))
    };
    // Rotations and flips: the user's orientation, kept over a presentation state's.
    let camera =
        move |f: fn(&mut oxideviewer_core::camera::Camera2D)| -> Box<dyn Fn() + Send + Sync> {
            Box::new(move || {
                target.get_untracked().update(|s| {
                    if let Some(c) = s.camera.as_mut() {
                        f(c);
                        s.user_orientation = true;
                    }
                })
            })
        };
    // A menu: its chevron (after `face` while `with_face`) and the popover it
    // opens, kept in the page while closed so its buttons keep their state.
    // `lit` tints the chevron, `chosen` marks it as the active tool.
    let menu = move |which: Menu,
                     title: &'static str,
                     face: AnyView,
                     with_face: Signal<bool>,
                     lit: Signal<bool>,
                     chosen: Signal<bool>,
                     class: &'static str,
                     items: AnyView,
                     disabled: Signal<Option<String>>| {
        let shown = move || open.get() == Some(which) && disabled.with(Option::is_none);
        // A menu greyed while it is open closes.
        Effect::new(move |_| {
            if disabled.with(Option::is_some) && open.get_untracked() == Some(which) {
                open.set(None);
            }
        });
        view! {
            <div class="toolbar-menu" data-testid=which.testid()>
                <button
                    type="button"
                    class="menu-toggle"
                    class:with-face=move || with_face.get()
                    class:open=shown
                    class:lit=move || lit.get()
                    class:active=move || chosen.get()
                    data-testid=format!("{}-toggle", which.testid())
                    aria-haspopup="true"
                    aria-expanded=move || shown().to_string()
                    disabled=move || disabled.with(Option::is_some)
                    title=move || disabled.get().unwrap_or_else(|| tr(title).to_owned())
                    on:click=move |_| open.update(|o| *o = if *o == Some(which) { None } else { Some(which) })
                >
                    {face}
                    {chevron_icon()}
                    <span class="visually-hidden">{move || tr(title)}</span>
                </button>
                <div class=format!("menu-popover {class}") role="group" aria-label=move || tr(title) hidden=move || !shown()>
                    {items}
                </div>
            </div>
        }
    };

    // A measurement of the menu, once chosen, shows on its chevron.
    let menu_tool = Memo::new(move |_| {
        let t = tool.get();
        MENU_MEASUREMENT_TOOLS
            .iter()
            .find(|(m, _)| *m == t)
            .map(|(_, icon)| *icon)
    });
    let measurements_menu = menu(
        Menu::Measurements,
        "Autres mesures",
        (move || menu_tool.get().map(tool_icon)).into_any(),
        Signal::derive(move || menu_tool.get().is_some()),
        Signal::stored(false),
        Signal::derive(move || menu_tool.get().is_some()),
        "",
        view! {
            {tool_item("tool-angle", ToolIcon::Angle, "Angle", "Mesure d'angle (glisser puis cliquer)", Tool::Angle)}
            {tool_item("tool-cobb", ToolIcon::Cobb, "Angle de Cobb", "Angle de Cobb (deux glissers, un par segment)", Tool::Cobb)}
            {tool_item("tool-polyline", ToolIcon::Polyline, "Polyligne", "Longueur multi-segments (un clic par sommet, double-clic ou Entrée pour finir)", Tool::Polyline)}
            {tool_item("tool-rectangle", ToolIcon::Rectangle, "Rectangle", "ROI rectangle", Tool::RectangleRoi)}
            {tool_item("tool-polygon", ToolIcon::Polygon, "Polygone", "ROI polygonale (un clic par sommet, double-clic, Entrée ou clic sur le premier sommet pour fermer)", Tool::Polygon)}
            {tool_item("tool-freehand", ToolIcon::Freehand, "Main levée", "ROI à main levée (glisser autour de la région)", Tool::Freehand)}
            {tool_item("tool-arrow", ToolIcon::Arrow, "Flèche", "Flèche annotée", Tool::Arrow)}
        }
        .into_any(),
        Signal::stored(None),
    );
    let image_menu = menu(
        Menu::Image,
        "Orientation et capture",
        ().into_any(),
        Signal::stored(false),
        Signal::stored(false),
        Signal::stored(false),
        "",
        view! {
            {menu_item("action-rotate", ToolIcon::Rotate, "Rotation 90°", Title::Plain("Rotation 90°"), none, false, camera(|c| c.rotate_right()))}
            {menu_item("action-flip-h", ToolIcon::FlipHorizontal, "Miroir horizontal", Title::Plain("Miroir horizontal"), none, false, camera(|c| c.flip_horizontal()))}
            {menu_item("action-flip-v", ToolIcon::FlipVertical, "Miroir vertical", Title::Plain("Miroir vertical"), none, false, camera(|c| c.flip_vertical()))}
            <hr />
            {menu_item("action-capture", ToolIcon::Capture, "Capture PNG", Title::Plain("Capture PNG"), none, true, Box::new(move || {
                let index = active.get_untracked();
                leptos::task::spawn_local(async move {
                    let _ = crate::capture::capture_viewport(index).await;
                });
            }))}
        }
        .into_any(),
        Signal::stored(None),
    );
    let cine_menu = menu(
        Menu::Cine,
        "Vitesse et sens du ciné",
        ().into_any(),
        Signal::stored(false),
        reverse.into(),
        Signal::stored(false),
        "",
        view! {
            <label class="fps">
                {move || tr("Vitesse")}
                <input
                    type="number"
                    data-testid="cine-fps"
                    min="1"
                    max="60"
                    prop:value=move || fps.get().to_string()
                    on:change=move |ev| {
                        if let Ok(v) = event_target_value(&ev).parse::<u32>() {
                            fps.set(v.clamp(1, 60));
                        }
                    }
                />
                {move || tr(" img/s")}
            </label>
            <label class="fps cine-reverse" title=move || tr("Défile de la dernière coupe vers la première")>
                <input
                    type="checkbox"
                    data-testid="cine-reverse"
                    prop:checked=move || reverse.get()
                    on:change=move |ev| reverse.set(event_target_checked(&ev))
                />
                {move || tr("Sens inverse")}
            </label>
        }
        .into_any(),
        Signal::stored(None),
    );
    let layout_menu = menu(
        Menu::Layout,
        "Disposition et synchronisation",
        (move || {
            let l = layout.get();
            layout_icon(l.rows, l.cols)
        })
        .into_any(),
        Signal::stored(true),
        Signal::derive(move || reference_lines.get() || sync_slices.get() || sync_voi.get()),
        Signal::stored(false),
        "layout-popover",
        view! {
            <div class="layout-presets">
                {LAYOUT_PRESETS
                    .iter()
                    .map(|&preset| {
                        view! {
                            <button
                                type="button"
                                class="tool layout"
                                class:active=move || layout.get() == preset
                                aria-pressed=move || (layout.get() == preset).to_string()
                                data-testid=format!("layout-{}", preset.label())
                                title=move || trf("Disposition {n}", &[("n", preset.label().to_string())])
                                on:click=move |_| {
                                    layout.set(preset);
                                    close();
                                }
                            >
                                {layout_icon(preset.rows, preset.cols)}
                                <span>{preset.label().replace('x', "×")}</span>
                            </button>
                        }
                    })
                    .collect_view()}
            </div>
            <div class="layout-compare">
                {menu_action(
                    "layout-compare",
                    ToolIcon::Compare,
                    "Comparer",
                    Title::Plain("Côte à côte : la série active et la série correspondante d'un autre examen ouvert, coupes synchronisées"),
                    compare_refusal,
                    on_compare,
                )}
                {move || {
                    let offered = compare_offered.get();
                    (offered.len() >= 2).then(|| {
                        let chosen = compare_choice
                            .get()
                            .filter(|c| offered.iter().any(|(uid, _)| uid == c))
                            .unwrap_or_else(|| offered[0].0.clone());
                        view! {
                            <select
                                class="compare-prior"
                                data-testid="compare-prior"
                                aria-label=move || tr("Examen comparé")
                                title=move || tr("Examen comparé")
                                on:change=move |ev| compare_choice.set(Some(event_target_value(&ev)))
                            >
                                {offered
                                    .into_iter()
                                    .map(|(uid, label)| {
                                        let selected = uid == chosen;
                                        view! { <option value=uid selected=selected>{label}</option> }
                                    })
                                    .collect_view()}
                            </select>
                        }
                    })
                }}
            </div>
            <hr />
            {menu_item("action-reference-lines", ToolIcon::ReferenceLines, "Lignes de référence", Title::Plain("Lignes de référence : intersection de l'image active avec les autres viewports"), flag(reference_lines), false, flip_kept(reference_lines, |s| &mut s.reference_lines))}
            {menu_item("action-sync-slices", ToolIcon::SyncSlices, "Synchro coupes", Title::Plain("Les autres viewports suivent la position de l'image active (séries parallèles du même repère)"), flag(sync_slices), false, flip_kept(sync_slices, |s| &mut s.slices))}
            {menu_item("action-sync-voi", ToolIcon::SyncWindow, "Synchro W/L", Title::Plain("Les autres viewports de même modalité prennent le fenêtrage de l'image active"), flag(sync_voi), false, flip_kept(sync_voi, |s| &mut s.window))}
            {menu_action("action-sync-here", ToolIcon::Link, "Synchroniser ici", Title::Key("Lie les coupes affichées de la case active et des cases d'un autre examen sans repère commun : elles se suivent ensuite avec ce décalage", KeyAction::SyncHere), sync_here_refusal, on_sync_here)}
            {menu_action(
                "action-unlink",
                ToolIcon::Unlink,
                "Délier",
                Title::Plain("Rompt les liens de la case active"),
                Signal::derive(move || {
                    (!unlink_available.get()).then(|| tr("La case active n'est liée à aucune autre").to_owned())
                }),
                on_unlink,
            )}
            {move || {
                sync_note.get().map(|text| view! { <p class="menu-note" data-testid="sync-note">{text}</p> })
            }}
        }
        .into_any(),
        Signal::stored(None),
    );

    // Projection thickness of the active cell (BF-04).
    let slab_on = Signal::derive(move || target.get().with(|s| s.slab.is_some()));
    let slab_menu = menu(
        Menu::Slab,
        "Épaisseur (MIP, MinIP, moyenne)",
        tool_icon(ToolIcon::Slab).into_any(),
        Signal::stored(true),
        slab_on,
        Signal::stored(false),
        "slab-popover",
        view! { <SlabMenuItems target=target peers=slab_peers /> }.into_any(),
        slab_unavailable,
    );

    // Window presets of a CT: the chevron is lit while the cell shows one.
    let preset_shown = Signal::derive(move || target.get().with(|s| preset_of(s.voi).is_some()));
    let window_presets_menu = menu(
        Menu::WindowPresets,
        "Fenêtres CT",
        tool_icon(ToolIcon::WindowPresets).into_any(),
        Signal::stored(true),
        preset_shown,
        Signal::stored(false),
        "wl-presets-popover",
        view! { <WindowPresetItems target=target on_chosen=Callback::new(move |()| close()) /> }
            .into_any(),
        window_presets_unavailable,
    );

    // How the 3D opens: in the active cell, or beside the MPR planes (2 × 2).
    let vrt_menu = menu(
        Menu::Vrt,
        "Ouvrir la 3D",
        ().into_any(),
        Signal::stored(false),
        Signal::stored(false),
        Signal::stored(false),
        "",
        view! {
            {menu_item("vrt-open-here", ToolIcon::Volume, "3D", Title::Key("La case active montre le rendu 3D de sa série", KeyAction::Open3d), none, true, Box::new(move || on_vrt.run(VrtOpen::Here)))}
            {menu_item("vrt-open-mpr", ToolIcon::Mpr, "MPR + 3D", Title::Plain("Axial, coronal, sagittal et 3D, liés par le réticule"), none, true, Box::new(move || on_vrt.run(VrtOpen::WithMpr)))}
        }
        .into_any(),
        Signal::stored(None),
    );

    view! {
        <div class="toolbar" role="toolbar" aria-label=move || tr("Outils")>
            <div class="group" role="group" aria-label=move || tr("Manipulation")>
                {tool_button("tool-wl", ToolIcon::WindowLevel, "W/L", "Fenêtrage (bouton gauche)", Tool::WindowLevel)}
                {tool_button("tool-pan", ToolIcon::Pan, "Déplacer", "Déplacement", Tool::Pan)}
                {tool_button("tool-zoom", ToolIcon::Zoom, "Zoom", "Zoom", Tool::Zoom)}
                {tool_button("tool-scroll", ToolIcon::StackScroll, "Défiler", "Défilement de la pile", Tool::StackScroll)}
                {tool_button("tool-crosshair", ToolIcon::Crosshair, "Croix", "Curseur croisé (MPR)", Tool::Crosshair)}
            </div>
            <div class="group" role="group" aria-label=move || tr("Mesures")>
                {tool_button("tool-length", ToolIcon::Length, "Longueur", "Mesure de longueur", Tool::Length)}
                {tool_button("tool-ellipse", ToolIcon::Ellipse, "Ellipse", "ROI ellipse", Tool::EllipseRoi)}
                {tool_button("tool-probe", ToolIcon::Probe, "Sonde", "Valeur en un point", Tool::Probe)}
                {measurements_menu}
            </div>
            <div class="group" role="group" aria-label=move || tr("Image")>
                {icon_button("action-reset", ToolIcon::Reset, "Réinitialiser", Title::Key("Réinitialiser", KeyAction::Reset), none, Box::new(move || on_reset.run(())))}
                {icon_button("action-invert", ToolIcon::Invert, "Inverser", Title::Key("Inverser", KeyAction::Invert), none, act(|s| s.invert = !s.invert))}
                {icon_button("action-sharp-pixels", ToolIcon::SharpPixels, "Pixels nets", Title::Plain("Pixels nets : chaque pixel dessiné en carré, sans lissage entre pixels (images, TEP et dose ; retenu pour les prochaines sessions)"), Signal::derive(move || Some(sharp_pixels.get())), Box::new(move || on_sharp_pixels.run(())))}
                {image_menu}
                {window_presets_menu}
                {slab_menu}
                <button
                    type="button"
                    class="tool icon-tool"
                    data-testid="key-image-toggle"
                    class:active=move || key_image_on.get()
                    aria-pressed=move || key_image_on.get().to_string()
                    disabled=move || key_image_refusal.with(Option::is_some)
                    title=move || key_image_refusal.get().unwrap_or_else(|| hinted("Image clé : marquer ou démarquer l'image affichée", KeyAction::KeyImage))
                    on:click=move |_| on_key_image.run(())
                >
                    {move || tool_icon(if key_image_on.get() { ToolIcon::StarFilled } else { ToolIcon::Star })}
                    <span class="visually-hidden">{move || tr("Image clé")}</span>
                </button>
            </div>
            <div class="group" role="group" aria-label=move || tr("Ciné")>
                <button
                    type="button"
                    class="tool icon-tool"
                    data-testid="action-cine"
                    class:active=move || playing.get()
                    class:reverse=move || reverse.get()
                    aria-pressed=move || playing.get().to_string()
                    title=move || hinted(if reverse.get() { "Ciné en sens inverse" } else { "Ciné" }, KeyAction::Cine)
                    on:click=move |_| playing.update(|p| *p = !*p)
                >
                    {move || tool_icon(if playing.get() { ToolIcon::Pause } else { ToolIcon::Play })}
                    <span class="visually-hidden">{move || tr("Ciné")}</span>
                </button>
                {cine_menu}
            </div>
            <div class="group" role="group" aria-label=move || tr("Disposition")>
                {layout_menu}
                <button
                    type="button"
                    class="tool icon-tool with-label"
                    data-testid="layout-mpr"
                    title=move || tr("Reconstruction multiplanaire")
                    on:click=move |_| on_mpr.run(())
                >
                    {tool_icon(ToolIcon::Mpr)}
                    <span>{move || tr("MPR")}</span>
                </button>
                {move || if active_is_vrt.get() {
                    view! {
                        <button
                            type="button"
                            class="tool icon-tool with-label"
                            data-testid="layout-2d"
                            title=move || tr("Revenir aux coupes 2D de la série")
                            on:click=move |_| on_2d.run(())
                        >
                            {tool_icon(ToolIcon::Slice)}
                            <span>{move || tr("2D")}</span>
                        </button>
                    }
                    .into_any()
                } else {
                    view! {
                        <button
                            type="button"
                            class="tool icon-tool with-label"
                            data-testid="layout-vrt"
                            title=move || hinted("Rendu volumique 3D", KeyAction::Open3d)
                            on:click=move |_| on_vrt.run(VrtOpen::Here)
                        >
                            {tool_icon(ToolIcon::Volume)}
                            <span>{move || tr("3D")}</span>
                        </button>
                    }
                    .into_any()
                }}
                {vrt_menu}
            </div>
        </div>
    }
}
