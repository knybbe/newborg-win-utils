use std::path::Path;
use std::process::Command;

fn git_output(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8(out.stdout).ok()?;
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn emit_git_rerun_hints() {
    println!("cargo:rerun-if-changed=build.rs");
    if let Some(head_path) = git_output(&["rev-parse", "--git-path", "HEAD"]) {
        if Path::new(&head_path).exists() {
            println!("cargo:rerun-if-changed={head_path}");
        }
    }
    if let Some(sym_ref) = git_output(&["rev-parse", "--symbolic-full-name", "HEAD"]) {
        if sym_ref != "HEAD" {
            if let Some(ref_path) = git_output(&["rev-parse", "--git-path", &sym_ref]) {
                if Path::new(&ref_path).exists() {
                    println!("cargo:rerun-if-changed={ref_path}");
                }
            }
        }
    }
    if let Some(packed) = git_output(&["rev-parse", "--git-path", "packed-refs"]) {
        if Path::new(&packed).exists() {
            println!("cargo:rerun-if-changed={packed}");
        }
    }
}

fn main() {
    emit_git_rerun_hints();
    let commit = git_output(&["rev-parse", "--short=7", "HEAD"])
        .filter(|s| s.chars().all(|c| c.is_ascii_hexdigit()))
        .unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=NEWBORG_BUILD_COMMIT={commit}");
}
