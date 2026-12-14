#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod backend;
mod bridge;
mod platform;
mod shell;
mod single_instance;
mod startup;
mod ui;

use std::rc::Rc;

use startup::Startup;

fn main() {
    let shell = match startup::run() {
        Ok(Startup::Primary(shell)) => Rc::new(shell),
        Ok(Startup::Forwarded) => return,
        Err(e) => {
            eprintln!("Failed to start the launcher: {e:#}");
            std::process::exit(1);
        }
    };

    gpui_platform::application().run(move |cx| {
        shell::register_fonts(cx);
        ui::open_main_window(cx, shell);
        cx.activate(true);
    });
}
