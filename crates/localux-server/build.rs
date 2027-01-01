//! Version affichée par Localux : numéro du paquet et commit Git du code compilé, par
//! exemple « 1.1.0 (a01beff) ». « modifié » s'ajoute si les sources compilées diffèrent de ce
//! commit ; sans Git (archive des sources), « commit inconnu ».

use std::path::{Path, PathBuf};
use std::process::Command;

/// Sources qui entrent dans le binaire, relatives à la racine du dépôt.
const SOURCES: [&str; 5] = ["crates", "frontend", "vendor", "Cargo.toml", "Cargo.lock"];

fn git(root: &Path, args: &[&str]) -> Option<String> {
    // `--no-optional-locks` : `git status` ne réécrit pas l'index (pas de reconstruction en boucle).
    let output = Command::new("git")
        .current_dir(root)
        .arg("--no-optional-locks")
        .args(args)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let root = manifest.join("../..");
    let package = std::env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION");

    // Recalcul à chaque commit ou changement de branche, et à chaque modification des sources.
    if let Some(dir) = git(&root, &["rev-parse", "--absolute-git-dir"]) {
        println!("cargo:rerun-if-changed={dir}/HEAD");
    }
    if let Some(dir) = git(
        &root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    ) {
        println!("cargo:rerun-if-changed={dir}/refs");
        println!("cargo:rerun-if-changed={dir}/packed-refs");
    }
    for source in SOURCES {
        println!("cargo:rerun-if-changed={}", root.join(source).display());
    }

    let commit = match git(&root, &["rev-parse", "--short=7", "HEAD"]) {
        Some(hash) => {
            let mut status = vec!["status", "--porcelain", "--"];
            status.extend(SOURCES);
            match git(&root, &status) {
                Some(changes) if changes.is_empty() => hash,
                _ => format!("{hash}, modifié"),
            }
        }
        None => "commit inconnu".to_owned(),
    };
    println!("cargo:rustc-env=LOCALUX_VERSION={package} ({commit})");
}
