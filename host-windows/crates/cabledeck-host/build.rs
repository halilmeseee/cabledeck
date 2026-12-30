//! Compiles the C wrappers. Windows: links the FFmpeg package in FFMPEG_DIR and copies its DLLs next
//! to the exe. Linux: links the distribution's FFmpeg and PipeWire (pkg-config).

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=csrc/ud_ffmpeg.c");
    match env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("windows") => windows(),
        Ok("linux") => linux(),
        other => panic!("cabledeck-host supports Windows and Linux, not {other:?}"),
    }
}

fn linux() {
    for f in ["ud_awake.c", "ud_awake.h", "ud_surface.h", "ud_pipewire.c", "ud_gl.c", "ud_gl.h"] {
        println!("cargo:rerun-if-changed=csrc/{f}");
    }
    let probe = |name: &str, min: &str, package: &str| {
        pkg_config::Config::new().atleast_version(min).probe(name).unwrap_or_else(|e| {
            panic!("{name} >= {min} not found (Arch: pacman -S {package}).\n{e}")
        })
    };
    // FFmpeg 7.1+: libswscale's SwsContext API.
    let ffmpeg = [probe("libavcodec", "61.19", "ffmpeg"), probe("libavutil", "59.39", "ffmpeg"), probe("libswscale", "8.3", "ffmpeg")];
    let pipewire = probe("libpipewire-0.3", "0.3.65", "pipewire");
    let gl = [
        probe("egl", "1.5", "libglvnd"),
        probe("glesv2", "3.0", "libglvnd"),
        probe("wayland-client", "1.20", "wayland"),
        probe("libdrm", "2.4.100", "libdrm"), // drm_fourcc.h only
    ];

    cc::Build::new()
        .file("csrc/ud_ffmpeg.c").file("csrc/ud_awake.c")
        .includes(ffmpeg.iter().flat_map(|l| &l.include_paths))
        .warnings(true)
        .compile("ud_ffmpeg");
    let mut pw = cc::Build::new();
    pw.file("csrc/ud_pipewire.c").file("csrc/ud_gl.c").warnings(true);
    for dir in pipewire.include_paths.iter().chain(gl.iter().flat_map(|l| &l.include_paths)) {
        // System headers: SPA's inline builders are not ours to fix.
        pw.flag("-isystem").flag(dir);
    }
    pw.compile("ud_pipewire");
    // After the static wrappers, so the linker resolves their symbols.
    for lib in ffmpeg.iter().chain([&pipewire]).chain(&gl[..3]).flat_map(|l| &l.libs) {
        println!("cargo:rustc-link-lib=dylib={lib}");
    }
}

fn windows() {
    println!("cargo:rerun-if-env-changed=FFMPEG_DIR");
    println!("cargo:rerun-if-changed=cabledeck-host.rc");
    println!("cargo:rerun-if-changed=../../../assets/icon/cabledeck.ico");

    // Icon + version info (needs rc.exe from the Windows SDK; skipped with a warning if absent).
    let ver: Vec<String> = env::var("CARGO_PKG_VERSION").unwrap().split('.').map(str::to_owned).collect();
    let macros = [
        format!("UD_VER={},{},{},0", ver[0], ver[1], ver[2]),
        format!("UD_VER_STR=\"{}\"", env::var("CARGO_PKG_VERSION").unwrap()),
    ];
    match embed_resource::compile("cabledeck-host.rc", &macros).manifest_optional() {
        Ok(()) => {}
        Err(e) => panic!("cabledeck-host.rc: {e}"),
    }

    let dir = PathBuf::from(env::var("FFMPEG_DIR").unwrap_or_else(|_| {
        panic!("FFMPEG_DIR is not set. Run host-windows/scripts/setup-deps.ps1 or point FFMPEG_DIR to an FFmpeg 7+ shared build.")
    }));
    let include = dir.join("include");
    let lib = dir.join("lib");
    if !include.join("libavcodec").join("avcodec.h").exists() || !lib.join("avcodec.lib").exists() {
        panic!(
            "FFmpeg dev files not found in {} (need include/ and lib/avcodec.lib). Run host-windows/scripts/setup-deps.ps1.",
            dir.display()
        );
    }

    cc::Build::new()
        .file("csrc/ud_ffmpeg.c")
        .include(&include)
        .warnings(true)
        .compile("ud_ffmpeg");

    println!("cargo:rustc-link-search=native={}", lib.display());
    println!("cargo:rustc-link-lib=dylib=avcodec");
    println!("cargo:rustc-link-lib=dylib=avutil");

    // target/<profile>/: so `cargo run` finds avcodec-*.dll etc.
    // OUT_DIR is target/<profile>/build/<pkg>[-hash|/hash]/out depending on the cargo version.
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let profile_dir = out_dir
        .ancestors()
        .find(|p| p.file_name().is_some_and(|n| n == "build"))
        .and_then(|b| b.parent());
    if let Some(profile_dir) = profile_dir {
        if let Ok(entries) = fs::read_dir(dir.join("bin")) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("dll")) {
                    let dst = profile_dir.join(entry.file_name());
                    let stale = match (fs::metadata(&path), fs::metadata(&dst)) {
                        (Ok(s), Ok(d)) => s.len() != d.len(),
                        _ => true,
                    };
                    if stale {
                        let _ = fs::copy(&path, &dst);
                    }
                }
            }
        }
    }
}
