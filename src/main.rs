#![windows_subsystem = "windows"]

mod everything;
mod history;
mod host;
mod rank;
mod shadow;
mod sys;
mod ui;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = args.first().map(String::as_str).unwrap_or("");
    match (mode, args.get(1)) {
        ("--open" | "--runas" | "--reveal", Some(path)) => sys::helper_main(mode, path),
        ("--ui", _) => ui::run(),
        _ => host::run(mode),
    }
}
