use std::fs;
use std::path::PathBuf;

fn parse_lock_package_version(lock: &str, package_name: &str) -> Option<String> {
    let target = format!("name = \"{package_name}\"");
    let mut in_pkg = false;
    for line in lock.lines() {
        let trimmed = line.trim();
        if trimmed == "[[package]]" {
            in_pkg = false;
            continue;
        }
        if trimmed == target {
            in_pkg = true;
            continue;
        }
        if in_pkg {
            if let Some(rest) = trimmed.strip_prefix("version = \"") {
                if let Some(ver) = rest.strip_suffix('"') {
                    if !ver.is_empty() {
                        return Some(ver.to_string());
                    }
                }
            }
        }
    }
    None
}

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let lock_path = manifest_dir.join("../../Cargo.lock");
    println!("cargo:rerun-if-changed={}", lock_path.display());

    let strucio_version = fs::read_to_string(&lock_path)
        .ok()
        .and_then(|content| parse_lock_package_version(&content, "strucio-core"))
        .unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=CHEMSSH_STRUCIO_VERSION={strucio_version}");
}
