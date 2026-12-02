// Keep release builds from opening a console window next to the app.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![cfg_attr(all(windows, not(test)), deny(clippy::disallowed_methods))]
#![cfg_attr(any(not(windows), test), allow(clippy::disallowed_methods))]

fn main() {
    purepoint_windows_lib::run();
}
