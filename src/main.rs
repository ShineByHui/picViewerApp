// A packaged GUI build must not allocate a console: with the default console
// subsystem Windows opens a black console window next to every launch. Debug
// builds keep it so `PICVIEWER_LOG` output stays visible in the terminal.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

fn main() {
    picviewer::windows::run();
}
