//! Starts the interface of Teal in a browser. The page has signed in before.

use teal::{
    engine::Engine,
    settings::Settings,
    ui::{App, theme},
};
use wasm_bindgen::{JsCast, prelude::*};

/// Draws on the element with the name "teal" until the page is closed.
#[wasm_bindgen]
pub async fn start() -> Result<(), JsValue> {
    let canvas = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id("teal"))
        .and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok())
        .ok_or("The page has no place for Teal.")?;
    eframe::WebRunner::new()
        .start(
            canvas,
            eframe::WebOptions::default(),
            Box::new(|cc| {
                theme::apply(&cc.egui_ctx);
                let engine = Engine::start(cc.egui_ctx.clone());
                Ok(Box::new(App::new(
                    Some(engine),
                    Default::default(),
                    Settings::default(),
                )))
            }),
        )
        .await
}
