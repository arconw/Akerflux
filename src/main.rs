fn main() {
    let mut args = std::env::args_os();
    let name = args.next().map(std::path::PathBuf::from);
    let args: Vec<std::ffi::OsString> = args.collect();
    if name.is_some_and(|name| name.file_name().is_some_and(|name| name == "af")) {
        std::process::exit(akerflux::cli::run_af(args));
    }
    #[cfg(feature = "desktop")]
    if args.is_empty() {
        if let Err(error) = akerflux::ui::run() {
            eprintln!("akerflux: {error}");
            std::process::exit(1);
        }
        return;
    }
    std::process::exit(akerflux::cli::run(args));
}
