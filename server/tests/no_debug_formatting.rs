//! The `Debug` text of a database error holds the row a statement failed on (`Failing row
//! contains (…)`), which for an Authenticator-App is its secret, where `Display` names the
//! constraint only. So no code of the login formats anything with `Debug`: what goes into a
//! log line or an answer is written with `Display`. The tests are free to.
//!
//! This test reads the login's source: every file of `src/auth/`, the handlers
//! `src/methods/auth_*.rs` and the binary `change-login-email`. It fails on a line of code
//! that holds `?}`, the end of every `Debug` placeholder (`{:?}`, `{:#?}`, `{name:?}`,
//! `{:x?}`), or `dbg!(`. A file's tests are not code here. They are the file's last item, one
//! module under the file's only `#[cfg(test)]`, and the scan checks that before it leaves
//! them out: after the module's first line every line is indented, as rustfmt writes the
//! inside of a module, up to the brace that ends the file.
//!
//! What it cannot see:
//! - `Debug` without a placeholder in the file: a `Debug` impl that writes a field out
//!   (`debug_struct`), `unwrap` and `expect` on a `Result`, which panic with the error's
//!   `Debug` text, tracing's `?field`, and a format string that a macro of another crate
//!   builds;
//! - a placeholder split over two string literals, and one in a file this scan does not read
//!   that formats what the login returns.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

/// The file's code without its tests.
fn code_without_tests<'a>(file: &Path, text: &'a str) -> &'a str {
    let Some((code, tests)) = text.split_once("#[cfg(test)]\n") else {
        assert!(!text.contains("cfg(test"), "{}", file.display());
        return text;
    };
    let mut lines = tests.lines();
    let first = lines.next().unwrap();
    assert!(
        first == "mod tests {" || first == "pub(crate) mod tests {",
        "{}: #[cfg(test)] is on {first}",
        file.display()
    );
    let inside: Vec<&str> = lines.collect();
    let (last, inside) = inside.split_last().unwrap();
    assert_eq!(*last, "}", "{}", file.display());
    for line in inside {
        assert!(
            line.is_empty() || line.starts_with(' '),
            "{}: after its tests: {line}",
            file.display()
        );
    }
    code
}

#[test]
fn the_logins_code_formats_nothing_with_debug() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let rust_files = |directory: &str, prefix: &str| -> Vec<PathBuf> {
        std::fs::read_dir(source.join(directory))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                let name = path.file_name().unwrap().to_str().unwrap();
                name.starts_with(prefix) && name.ends_with(".rs")
            })
            .collect()
    };
    let mut files = rust_files("auth", "");
    files.extend(rust_files("methods", "auth_"));
    files.push(source.join("bin/change-login-email.rs"));
    assert!(files.len() > 20, "{files:?}");
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        for (index, line) in code_without_tests(&file, &text).lines().enumerate() {
            assert!(
                !line.contains("?}") && !line.contains("dbg!("),
                "{}:{}: formats with Debug: {line}",
                file.display(),
                index + 1
            );
        }
    }
}

/// The scan's own teeth: what it takes for the tests of a file, and what not.
#[test]
fn the_tests_of_a_file_are_its_last_module_and_nothing_else() {
    let file = Path::new("example.rs");
    let code = "fn code() {}\n\n";
    let with_tests = format!("{code}#[cfg(test)]\nmod tests {{\n    fn test() {{}}\n\n}}\n");
    assert_eq!(code_without_tests(file, &with_tests), code);
    assert_eq!(code_without_tests(file, code), code);
    for not_the_last_module in [
        format!("{with_tests}fn after() {{}}\n"),
        format!("{with_tests}#[cfg(test)]\nmod more {{\n}}\n"),
        format!("{code}#[cfg(test)]\nfn only_in_tests() {{}}\n"),
        format!("{code}#[cfg(test)] mod tests {{\n}}\n"),
    ] {
        let refused =
            std::panic::catch_unwind(|| code_without_tests(file, &not_the_last_module).len());
        assert!(refused.is_err(), "{not_the_last_module}");
    }
}
