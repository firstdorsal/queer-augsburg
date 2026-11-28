//! The server's modules depend on each other one way: `config` on none of the others, `db`
//! not on the login, the login (`auth`) not on the server's state, its router, its extractors
//! or its handlers. The login's handler glue (`auth::http`) reaches the database and the login
//! context through `FromRef`, the origin guard takes the login context alone. A `use` against
//! that order would tie the layers into a cycle again, so this reads the sources.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

/// Every `.rs` file under `path` (or `path` itself).
fn sources(path: &Path) -> Vec<PathBuf> {
    if path.is_file() {
        return vec![path.to_path_buf()];
    }
    let mut files = Vec::new();
    for entry in std::fs::read_dir(path).unwrap() {
        let entry = entry.unwrap().path();
        if entry.is_dir() {
            files.extend(sources(&entry));
        } else if entry.extension().is_some_and(|extension| extension == "rs") {
            files.push(entry);
        }
    }
    files
}

/// The modules of `forbidden` that the sources under `path` name.
fn named(path: &str, forbidden: &[&str]) -> Vec<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
    let mut found = Vec::new();
    for file in sources(&root) {
        let text = std::fs::read_to_string(&file).unwrap();
        for module in forbidden {
            if text.contains(module) {
                found.push(format!("{} names {module}", file.display()));
            }
        }
    }
    found
}

#[test]
fn the_modules_depend_one_way() {
    let above_the_login = [
        "crate::state",
        "crate::router",
        "crate::extractors",
        "crate::methods",
    ];
    let mut wrong = Vec::new();
    wrong.extend(named("src/auth", &above_the_login));
    wrong.extend(named(
        "src/db.rs",
        &[&above_the_login[..], &["crate::auth"]].concat(),
    ));
    wrong.extend(named(
        "src/config.rs",
        &[&above_the_login[..], &["crate::auth", "crate::db"]].concat(),
    ));
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The test reads what it means to: a file that names a module is found.
#[test]
fn a_named_module_is_found() {
    assert!(!named("src/router.rs", &["crate::state"]).is_empty());
    assert!(!named("src/auth", &["crate::db"]).is_empty());
}
