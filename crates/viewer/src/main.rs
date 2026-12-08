fn main() {
    console_error_panic_hook::set_once();
    oxideviewer_viewer::host::browser::install();
    leptos::mount::mount_to_body(oxideviewer_viewer::app::App);
    oxideviewer_viewer::boot::dismiss_splash();
}
