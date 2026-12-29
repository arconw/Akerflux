fn main() {
    build_identity();
    #[cfg(feature = "desktop")]
    {
        configure_qt_wheel();
        slint_build::compile_with_config(
            "ui/app.slint",
            slint_build::CompilerConfiguration::new()
                .with_style("material".into())
                .with_debug_info(cfg!(debug_assertions)),
        )
        .unwrap();
    }
}

fn build_identity() {
    fn git(args: &[&str]) -> Option<String> {
        let output = std::process::Command::new("git").args(args).output().ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=AKERFLUX_BUILD_COMMIT");
    for reference in [
        "HEAD",
        git(&["symbolic-ref", "-q", "HEAD"])
            .as_deref()
            .unwrap_or("HEAD"),
    ] {
        if let Some(path) = git(&["rev-parse", "--git-path", reference]) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    // Release packages are built before their tag exists. Source installs
    // from a tagged checkout use that same version.
    println!("cargo:rerun-if-env-changed=AKERFLUX_RELEASE_VERSION");
    for path in ["refs/tags", "packed-refs"] {
        if let Some(path) = git(&["rev-parse", "--git-path", path])
            && std::path::Path::new(&path).exists()
        {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    let tags = git(&["tag", "--points-at", "HEAD", "--sort=-version:refname"]).unwrap_or_default();
    let version = std::env::var("AKERFLUX_RELEASE_VERSION").unwrap_or_else(|_| {
        tags.lines()
            .filter_map(|tag| tag.strip_prefix('v'))
            .find(|version| {
                version.split('.').count() == 3 && version.split('.').all(|part| part.parse::<u64>().is_ok())
            })
            .unwrap_or(env!("CARGO_PKG_VERSION"))
            .to_owned()
    });
    println!("cargo:rustc-env=AKERFLUX_BUILD_VERSION={version}");
    let commit = std::env::var("AKERFLUX_BUILD_COMMIT")
        .ok()
        .or_else(|| git(&["rev-parse", "--verify", "HEAD"]))
        .filter(|commit| {
            matches!(commit.len(), 40 | 64) && commit.bytes().all(|b| b.is_ascii_hexdigit())
        })
        .unwrap_or_else(|| "unavailable".into());
    println!("cargo:rustc-env=AKERFLUX_BUILD_COMMIT={commit}");
    // The commit time orders two builds, so a window never downgrades a server.
    println!("cargo:rerun-if-env-changed=AKERFLUX_BUILD_TIME");
    let time = std::env::var("AKERFLUX_BUILD_TIME")
        .ok()
        .or_else(|| git(&["show", "-s", "--format=%ct", "HEAD"]))
        .filter(|time| time.parse::<u64>().is_ok())
        .unwrap_or_else(|| "0".into());
    println!("cargo:rustc-env=AKERFLUX_BUILD_TIME={time}");
    let target = std::env::var("TARGET").unwrap_or_default();
    println!("cargo:rustc-env=AKERFLUX_BUILD_TARGET={target}");
}

#[cfg(feature = "desktop")]
fn configure_qt_wheel() {
    println!("cargo:rustc-check-cfg=cfg(akerflux_qt_wheel)");
    if std::env::var("DEP_I_SLINT_BACKEND_QT_SUPPORTS_NATIVE_STYLE").as_deref() != Ok("1") {
        return;
    }

    // Use the same Qt SDK and flags as Slint, including custom qmake installations.
    let include_path = std::env::var_os("DEP_QT_INCLUDE_PATH").expect("Qt headers");
    let flags = std::env::var("DEP_QT_COMPILE_FLAGS").expect("Qt compiler flags");
    println!("cargo:rerun-if-changed=src/ui/qt_wheel.cpp");
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++17")
        .define("QT_NO_OPENGL", None)
        .include(include_path)
        .file("src/ui/qt_wheel.cpp");
    for flag in flags.split_terminator(';') {
        build.flag(flag);
    }
    build.compile("akerflux_qt_wheel");
    println!("cargo:rustc-cfg=akerflux_qt_wheel");
}
