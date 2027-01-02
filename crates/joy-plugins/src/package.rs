// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! A plugin as one ZIP file: `<id>.wasm`, `README.md` and what belongs to it.
//! Everything is read into memory and nothing is written to a disk. A file that
//! does not belong refuses the package.

use std::io::{Cursor, Read};

use joy_core::plugins::files::valid_id;
use zip::ZipArchive;

pub const LARGEST: usize = 16 * 1024 * 1024;
const LARGEST_UNPACKED: u64 = 32 * 1024 * 1024;
const LARGEST_MODULE: u64 = 16 * 1024 * 1024;
const LARGEST_OTHER: u64 = 2 * 1024 * 1024;
const MOST_ENTRIES: usize = 100;

/// The plugin of a package, named by its file.
#[derive(Debug)]
pub struct Unpacked {
    pub id: String,
    pub module: Vec<u8>,
}

/// The module in a package. The sentences are for the person who made it.
pub fn unpack(package: &[u8]) -> Result<Unpacked, String> {
    if package.len() > LARGEST {
        return Err(format!("The package is larger than {} MB.", LARGEST >> 20));
    }
    let mut archive = ZipArchive::new(Cursor::new(package))
        .map_err(|_| "The file is not a ZIP file, or it is damaged.".to_string())?;
    if archive.len() > MOST_ENTRIES {
        return Err(format!("The package has more than {MOST_ENTRIES} files."));
    }
    let unnamed = |_| "The package has a file whose name cannot be read.".to_string();
    let names = archive
        .file_names()
        .map(|name| Ok(name.map_err(unnamed)?.into_owned()))
        .collect::<Result<Vec<String>, String>>()?;
    let around = folder_around(&names);

    let mut left = LARGEST_UNPACKED;
    let mut module = None;
    let mut readme = false;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|e| format!("A file of the package cannot be unpacked: {e}."))?;
        let full = entry.name().map_err(unnamed)?.into_owned();
        let name = full.strip_prefix(&around).unwrap_or(&full).to_string();
        if entry.is_dir() && matches!(name.as_str(), "" | "images/") {
            continue;
        }
        let stray = || format!("{full} does not belong in a plugin's package.");
        if entry.is_dir() || entry.is_symlink() {
            return Err(stray());
        }
        let id = name.strip_suffix(".wasm").filter(|id| valid_id(id));
        if id.is_none() && !belongs(&name) {
            return Err(stray());
        }
        let largest = match id {
            Some(_) => LARGEST_MODULE,
            None => LARGEST_OTHER,
        };
        let mut content = Vec::new();
        entry
            .by_ref()
            .take(largest.min(left) + 1)
            .read_to_end(&mut content)
            .map_err(|_| format!("{full} cannot be unpacked."))?;
        let length = content.len() as u64;
        if length > largest {
            return Err(format!("{full} is larger than {} MB.", largest >> 20));
        }
        left = left.checked_sub(length).ok_or_else(|| {
            format!(
                "The package holds more than {} MB when it is unpacked.",
                LARGEST_UNPACKED >> 20
            )
        })?;
        match id {
            Some(_) if module.is_some() => {
                return Err("The package holds more than one plugin.".into());
            }
            Some(id) => module = Some((id.to_string(), content)),
            None if name == "README.md" => {
                if std::str::from_utf8(&content).is_err() {
                    return Err("README.md is not what its name says.".into());
                }
                readme = true;
            }
            None => {}
        }
    }
    let (id, module) = module.ok_or("The package has no plugin: <id>.wasm is missing.")?;
    if !readme {
        return Err("The package has no README.md.".into());
    }
    Ok(Unpacked { id, module })
}

/// Whether a file of this name may lie beside the module.
fn belongs(name: &str) -> bool {
    let translated = |stem: &str, ending: &str| {
        let between = name.strip_prefix(stem).and_then(|n| n.strip_suffix(ending));
        match between.map(str::as_bytes) {
            Some([]) => true,
            Some([b'.', language @ ..]) => {
                language.len() == 2
                    && language.iter().all(u8::is_ascii_lowercase)
                    && language != b"en"
            }
            _ => false,
        }
    };
    if translated("README", ".md") || translated("texts", ".json") {
        return true;
    }
    if matches!(name, "favicon.png" | "favicon.svg") {
        return true;
    }
    let Some(image) = name.strip_prefix("images/") else {
        return false;
    };
    let Some((stem, ending)) = image.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty()
        && !image.contains(['/', '\\'])
        && !image.contains(char::is_control)
        && matches!(
            ending.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "webp" | "gif"
        )
}

/// The one folder everything is in, with its slash; empty without one.
fn folder_around(names: &[String]) -> String {
    let first = names.first().and_then(|name| name.split_once('/'));
    let Some((folder, _)) =
        first.filter(|(folder, _)| !matches!(*folder, "" | "." | ".." | "images"))
    else {
        return String::new();
    };
    let folder = format!("{folder}/");
    match names.iter().all(|name| name.starts_with(&folder)) {
        true => folder,
        false => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, content) in files {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(content).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn a_package_holds_one_plugin_and_a_readme() {
        let good = zip(&[
            ("demo.wasm", b"m"),
            ("README.md", b"# Demo"),
            ("favicon.svg", b"<svg/>"),
        ]);
        let unpacked = unpack(&good).unwrap();
        assert_eq!(
            (unpacked.id.as_str(), unpacked.module),
            ("demo", b"m".to_vec())
        );
        let folder = zip(&[("demo-1/demo.wasm", b"m"), ("demo-1/README.md", b"x")]);
        assert_eq!(unpack(&folder).unwrap().id, "demo");
        let refused = |files: &[(&str, &[u8])]| unpack(&zip(files)).unwrap_err();
        assert!(refused(&[("README.md", b"x")]).contains("<id>.wasm is missing"));
        assert!(refused(&[("demo.wasm", b"m")]).contains("no README.md"));
        assert!(refused(&[
            ("demo.wasm", b"m"),
            ("other.wasm", b"m"),
            ("README.md", b"x")
        ])
        .contains("more than one plugin"));
        assert!(
            refused(&[("demo.wasm", b"m"), ("README.md", b"x"), ("run.sh", b"x")])
                .contains("does not belong")
        );
        assert!(refused(&[
            ("demo.wasm", b"m"),
            ("README.md", b"x"),
            ("images/../a.png", b"x")
        ])
        .contains("does not belong"));
        assert!(unpack(b"not a zip").unwrap_err().contains("not a ZIP"));
    }
}
