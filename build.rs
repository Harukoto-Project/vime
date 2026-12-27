use std::{env, path::Path, process::Command};

fn variable(name: &str) -> Option<String> {
    println!("cargo::rerun-if-env-changed={name}");
    env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn git(arguments: &[&str]) -> Option<String> {
    let output = Command::new("git").args(arguments).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8(output.stdout).ok()?.trim().to_owned();
    (!value.is_empty()).then_some(value)
}

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let commit = variable("VIME_BUILD_COMMIT");
    let committed_at = variable("VIME_BUILD_COMMITTED_AT");
    let dev = variable("VIME_BUILD_DEV").map_or(commit.is_none(), |value| {
        matches!(value.to_ascii_lowercase().as_str(), "1" | "true" | "yes")
    });
    if commit.is_none() || committed_at.is_none() {
        for path in [".git/HEAD", ".git/logs/HEAD"] {
            if Path::new(path).exists() {
                println!("cargo::rerun-if-changed={path}");
            }
        }
    }
    let commit = commit
        .or_else(|| git(&["rev-parse", "HEAD"]))
        .unwrap_or_else(|| "dev".to_owned());
    let committed_at = committed_at
        .or_else(|| git(&["show", "-s", "--format=%ct", "HEAD"]))
        .unwrap_or_default();
    println!("cargo::rustc-env=VIME_BUILD_COMMIT={commit}");
    println!("cargo::rustc-env=VIME_BUILD_COMMITTED_AT={committed_at}");
    println!("cargo::rustc-env=VIME_BUILD_DEV={}", u8::from(dev));
}
