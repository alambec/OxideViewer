//! A canvas' WebGL context taken back by the browser (iPadOS under memory pressure, a GPU reset)
//! and given back. Its default is prevented on loss, so that the browser may restore it; every
//! GPU object made on it is gone then, and the cell makes a new renderer once it is restored.

use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use web_sys::{Event, HtmlCanvasElement};

/// Listens to `webglcontextlost` / `webglcontextrestored` on a canvas while it lives.
pub struct ContextLossWatch {
    canvas: HtmlCanvasElement,
    lost: Closure<dyn FnMut(Event)>,
    restored: Closure<dyn FnMut(Event)>,
}

impl ContextLossWatch {
    pub fn new(
        canvas: &HtmlCanvasElement,
        mut on_lost: impl FnMut() + 'static,
        mut on_restored: impl FnMut() + 'static,
    ) -> ContextLossWatch {
        let lost = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            event.prevent_default();
            on_lost();
        });
        let restored = Closure::<dyn FnMut(Event)>::new(move |_: Event| on_restored());
        let _ = canvas
            .add_event_listener_with_callback("webglcontextlost", lost.as_ref().unchecked_ref());
        let _ = canvas.add_event_listener_with_callback(
            "webglcontextrestored",
            restored.as_ref().unchecked_ref(),
        );
        ContextLossWatch {
            canvas: canvas.clone(),
            lost,
            restored,
        }
    }
}

impl Drop for ContextLossWatch {
    fn drop(&mut self) {
        let _ = self.canvas.remove_event_listener_with_callback(
            "webglcontextlost",
            self.lost.as_ref().unchecked_ref(),
        );
        let _ = self.canvas.remove_event_listener_with_callback(
            "webglcontextrestored",
            self.restored.as_ref().unchecked_ref(),
        );
    }
}
