use std::{env, path::PathBuf, process::Command};
fn run(cmd: &mut Command) -> String {
    let output = cmd.output().expect("required build tool missing");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}
fn pkg_config() -> Command {
    let mut pkg = Command::new("pkg-config");
    if cfg!(target_os = "macos")
        && let Ok(brew) = Command::new("brew").arg("--prefix").output()
        && brew.status.success()
    {
        let mut paths: Vec<_> =
            env::split_paths(&env::var_os("PKG_CONFIG_PATH").unwrap_or_default()).collect();
        paths.push(
            PathBuf::from(String::from_utf8(brew.stdout).unwrap().trim())
                .join("opt/curl/lib/pkgconfig"),
        );
        pkg.env("PKG_CONFIG_PATH", env::join_paths(paths).unwrap());
    }
    pkg
}
fn main() {
    println!("cargo:rerun-if-changed=native/atlas.c");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    println!("cargo:rerun-if-env-changed=CC");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let libs = ["libsodium", "libsecp256k1", "libcurl"];
    let protocols = run(pkg_config().args(["--variable=supported_protocols", "libcurl"]));
    assert!(
        protocols
            .split_whitespace()
            .any(|s| s.eq_ignore_ascii_case("wss")),
        "selected libcurl lacks WSS support. Set PKG_CONFIG_PATH to a WebSocket-enabled libcurl.pc (see README)"
    );
    let flags = run(pkg_config().arg("--cflags").arg("--libs").args(libs));
    let mut cc = Command::new(env::var_os("CC").unwrap_or_else(|| "cc".into()));
    cc.args([
        "-std=c11",
        "-O2",
        "-Wall",
        "-Wextra",
        "-Werror",
        "-fPIC",
        "-c",
        "native/atlas.c",
        "-o",
    ])
    .arg(out.join("atlas.o"));
    for flag in flags.split_whitespace() {
        if let Some(dir) = flag.strip_prefix("-L") {
            println!("cargo:rustc-link-search=native={dir}");
        } else if flag.starts_with("-I") || flag.starts_with("-D") {
            cc.arg(flag);
        }
    }
    run(&mut cc);
    run(Command::new("ar")
        .arg("rcs")
        .arg(out.join("libatlas_native.a"))
        .arg(out.join("atlas.o")));
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=atlas_native");
    for flag in flags.split_whitespace() {
        if let Some(lib) = flag.strip_prefix("-l") {
            println!("cargo:rustc-link-lib={lib}");
        }
    }
}
