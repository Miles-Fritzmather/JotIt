// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--agent-run") {
        std::process::exit(notetaker_lib::agent::runner::main(args));
    }
    notetaker_lib::run()
}
