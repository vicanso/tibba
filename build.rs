// Copyright 2026 Tree xie.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use std::fs;
use std::path::{Path, PathBuf};

fn is_valid_section_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

fn is_valid_field_name(name: &str) -> bool {
    !name.is_empty()
        && !name.ends_with("_file")
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn value_contains_table(value: &toml::Value) -> bool {
    match value {
        toml::Value::Table(_) => true,
        toml::Value::Array(items) => items.iter().any(value_contains_table),
        _ => false,
    }
}

fn validate_config_file(path: &Path, errors: &mut Vec<String>) {
    let display = path.display();
    let content = match fs::read_to_string(path) {
        Ok(c) => c,
        Err(err) => {
            errors.push(format!("{display}: failed to read file: {err}"));
            return;
        }
    };

    let root: toml::Value = match toml::from_str(&content) {
        Ok(v) => v,
        Err(err) => {
            errors.push(format!("{display}: invalid TOML syntax: {err}"));
            return;
        }
    };

    let Some(sections) = root.as_table() else {
        errors.push(format!("{display}: root config must be a TOML table"));
        return;
    };

    for (section, section_val) in sections {
        let Some(fields) = section_val.as_table() else {
            errors.push(format!(
                "{display}: top-level key `{section}` must be a [section] table (two-level config required)"
            ));
            continue;
        };

        if !is_valid_section_name(section) {
            errors.push(format!(
                "{display}: top-level section `[{section}]` must be non-empty lowercase alphanumeric ([a-z0-9], no `_` or `-`)"
            ));
        }

        for (field, field_val) in fields {
            if !is_valid_field_name(field) {
                errors.push(format!(
                    "{display}: field `{section}.{field}` must match [a-z0-9_] and must not end with `_file`"
                ));
            }
            if value_contains_table(field_val) {
                errors.push(format!(
                    "{display}: field `{section}.{field}` cannot contain nested tables (max 2 config levels)"
                ));
            }
        }
    }
}

fn collect_toml_files(dir: &Path) -> Vec<PathBuf> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => panic!("failed to read {}: {err}", dir.display()),
    };

    let mut files = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(err) => panic!("failed to read directory entry in {}: {err}", dir.display()),
        };
        let path = entry.path();
        if path.is_file() && path.extension().and_then(|s| s.to_str()) == Some("toml") {
            files.push(path);
        }
    }
    files.sort();
    files
}

fn main() {
    let configs_dir = Path::new("configs");
    println!("cargo:rerun-if-changed={}", configs_dir.display());

    let files = collect_toml_files(configs_dir);
    if files.is_empty() {
        panic!("no .toml files found in {}", configs_dir.display());
    }

    let mut errors = Vec::new();
    for path in &files {
        println!("cargo:rerun-if-changed={}", path.display());
        validate_config_file(path, &mut errors);
    }

    if !errors.is_empty() {
        panic!(
            "config schema validation failed:\n  - {}",
            errors.join("\n  - ")
        );
    }
}
