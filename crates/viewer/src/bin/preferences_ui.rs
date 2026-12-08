//! The preferences' interface (« Paramètres › Affichage / Raccourcis », the « Raccourcis
//! clavier » popup): a module of the page loaded by the app the first time the user opens
//! one (see `oxideviewer_viewer::preferences_ui`).

fn main() {
    console_error_panic_hook::set_once();
    oxideviewer_viewer::preferences_ui::start();
}
