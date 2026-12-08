//! Web Worker drawing the pages of PDF documents for the viewer (see
//! `oxideviewer_viewer::pdf_worker`).

fn main() {
    console_error_panic_hook::set_once();
    oxideviewer_viewer::pdf_worker::run_worker();
}
