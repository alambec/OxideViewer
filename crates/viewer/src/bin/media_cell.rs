//! The cells of waveforms (ECG, stacked channels, audio) and videos: a
//! module of the page loaded by the app the first time a study holds one
//! (see `oxideviewer_viewer::media_cell`).

fn main() {
    console_error_panic_hook::set_once();
    oxideviewer_viewer::media_cell::start();
}
