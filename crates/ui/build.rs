//! Embeds the Fluent message catalog (ADR 0004).
//!
//! Every `locales/<locale>/*.ftl` file is compiled into the binary with `include_str!`, so adding a
//! language means adding a directory, with no code changes.

use std::env;
use std::error::Error;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

fn main() -> Result<(), Box<dyn Error>> {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let locales_dir = manifest_dir.join("locales");
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);

    let mut code = String::from(
        "/// The embedded catalog: one `(locale, [(file name, FTL source)])` entry per locale, \
         sorted.\n\
         pub(crate) static LOCALES: &[(&str, &[(&str, &str)])] = &[\n",
    );
    for locale in sorted_entries(&locales_dir)? {
        if !locale.is_dir() {
            continue;
        }
        let name = file_name(&locale)?;
        writeln!(code, "    ({name:?}, &[")?;
        for file in sorted_entries(&locale)? {
            if file.extension().is_some_and(|ext| ext == "ftl") {
                let file_name = file_name(&file)?;
                let path = file.to_str().ok_or("locale file path is not UTF-8")?;
                writeln!(code, "        ({file_name:?}, include_str!({path:?})),")?;
            }
        }
        writeln!(code, "    ]),")?;
    }
    code.push_str("];\n");
    fs::write(out_dir.join("locales.rs"), code)?;

    // Cargo's build script protocol is lines on stdout.
    #[allow(clippy::print_stdout)]
    {
        println!("cargo::rerun-if-changed=locales");
    }
    Ok(())
}

/// The entries of `dir`, sorted by path so the generated code is deterministic.
fn sorted_entries(dir: &Path) -> Result<Vec<PathBuf>, Box<dyn Error>> {
    let mut entries = fs::read_dir(dir)?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<Result<Vec<_>, _>>()?;
    entries.sort();
    Ok(entries)
}

fn file_name(path: &Path) -> Result<&str, Box<dyn Error>> {
    path.file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("{} has no UTF-8 file name", path.display()).into())
}
