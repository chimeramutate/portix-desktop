//! Portix desktop. Layers, inner to outer:
//! - `domain`: the rules, as plain data and functions;
//! - `infra`: disk, network, Keychain, local apps;
//! - `ui`: shared widgets;
//! - `features`: the Profiles, Terminals and Files screens;
//! - `workspace`: the window that holds them, and `app`: startup.

mod app;
mod domain;
mod features;
mod infra;
mod ui;
mod workspace;

fn main() {
    app::run();
}
