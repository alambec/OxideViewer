//! Web Worker decoding frames for the viewer (see `oxideviewer_viewer::decode_worker`).

fn main() {
    console_error_panic_hook::set_once();
    oxideviewer_viewer::decode_worker::run_worker();
}
