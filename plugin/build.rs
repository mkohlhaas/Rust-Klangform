fn main() {
    // Try to get git commit hash for version info
    let git_hash = std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| "unknown".to_string());

    let version_display = format!("{} ({})", env!("CARGO_PKG_VERSION"), git_hash);

    println!("cargo:rustc-env=PLUGIN_GIT_HASH={}", git_hash);
    println!("cargo:rustc-env=PLUGIN_VERSION_DISPLAY={}", version_display);
    println!("cargo:rerun-if-changed=.git/HEAD");
    println!("cargo:rerun-if-changed=.git/index");
}
