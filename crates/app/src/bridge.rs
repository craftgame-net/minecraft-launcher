// Not used by the backend (the event sink is thread-safe); kept for
// foreground-thread consumers.
#![allow(dead_code)]

//! Core to GPUI event bridge.
//!
//! Core code runs on the tokio runtime and reports through
//! `tokio::sync::mpsc` channels. [`forward`] drains such a channel on the
//! GPUI foreground executor and calls `handler` with `&mut App` for each
//! item, so the handler can update entities (`entity.update(cx, ...)`).

use gpui::App;
use tokio::sync::mpsc::UnboundedReceiver;

/// Spawns a foreground task that calls `handler` for every item until the
/// channel closes.
pub fn forward<T: 'static>(
    cx: &mut App,
    mut rx: UnboundedReceiver<T>,
    mut handler: impl FnMut(T, &mut App) + 'static,
) {
    cx.spawn(async move |cx| {
        while let Some(item) = rx.recv().await {
            cx.update(|cx| handler(item, cx));
        }
    })
    .detach();
}
