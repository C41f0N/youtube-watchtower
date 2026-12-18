//! Native Iced desktop shell for Watchtower.
//!
//! Owns the Rust core services (SQLite, search, embeddings, Auto Crawl,
//! model downloader) and renders them with Iced. The legacy Tauri/web build
//! remains in `src-tauri/` as a testing ground.

use crate::app::{Message, WatchtowerApp};
use crate::runtime::AppRuntime;

mod app;
mod runtime;

fn main() -> iced::Result {
    let rt = tokio::runtime::Runtime::new().expect("failed to create tokio runtime");
    let runtime = rt.block_on(AppRuntime::new()).expect("failed to initialise core runtime");

    iced::application(
        "Watchtower",
        WatchtowerApp::update,
        WatchtowerApp::view,
    )
    .subscription(|_app: &WatchtowerApp| {
        iced::time::every(std::time::Duration::from_secs(2)).map(|_| Message::Tick)
    })
    .run_with(move || WatchtowerApp::new(runtime))
}
