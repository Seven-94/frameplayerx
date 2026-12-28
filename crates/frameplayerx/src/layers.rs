//! Checks that what the app is built on doesn't use what is built on it.

use std::path::{Path, PathBuf};

/// Built on the rest. Any other file or folder in `src` is what these use, so
/// a new one is checked too.
const UPPER: [&str; 6] = ["app", "cli", "headless", "headset", "main", "ui"];

/// Between the two: the panels in the room show the pages, and hands-free
/// input points at them.
const BETWEEN: &str = "world";

/// What the PC version's window draws with is the interface's.
const ALLOWED: [(&str, &str); 1] = [("platform", "ui::theme")];

/// The paths in `code` that start at the crate, `use crate::{a, b}` too, and
/// those that go up with `super::`, which can get there as well.
fn crate_paths(code: &str) -> Vec<String> {
    let mut found = Vec::new();
    let starts = ["crate::", "super::"];
    for (at, start) in starts.iter().flat_map(|s| code.match_indices(s)) {
        let rest = &code[at + start.len()..];
        match rest.strip_prefix('{') {
            Some(group) => {
                let (mut depth, mut item) = (0, String::new());
                for c in group.chars() {
                    match c {
                        '}' if depth == 0 => break,
                        ',' if depth == 0 => found.push(std::mem::take(&mut item)),
                        c => {
                            depth += i32::from(c == '{') - i32::from(c == '}');
                            item.push(c);
                        }
                    }
                }
                found.push(item);
            }
            None => found.push(
                rest.chars()
                    .take_while(|c| c.is_alphanumeric() || matches!(c, '_' | ':'))
                    .collect(),
            ),
        }
    }
    found.iter().map(|p| p.trim().to_string()).collect()
}

fn sources(at: &Path, found: &mut Vec<PathBuf>) {
    if at.is_dir() {
        for entry in std::fs::read_dir(at).unwrap() {
            sources(&entry.unwrap().path(), found);
        }
    } else if at.extension().is_some_and(|e| e == "rs") {
        found.push(at.to_path_buf());
    }
}

#[test]
fn what_the_interface_is_built_on_does_not_use_it() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut checked = 0;
    let mut wrong = Vec::new();
    for entry in std::fs::read_dir(&src).unwrap() {
        let part = entry.unwrap().path();
        let name = part.file_stem().unwrap().to_str().unwrap().to_string();
        if UPPER.contains(&name.as_str()) || [BETWEEN, "layers"].contains(&name.as_str()) {
            continue;
        }
        let mut files = Vec::new();
        sources(&part, &mut files);
        for file in files {
            checked += 1;
            // Comments may name what uses the code they are about.
            let text = std::fs::read_to_string(&file).unwrap();
            let code: Vec<&str> = text
                .lines()
                .filter(|l| !l.trim_start().starts_with("//"))
                .collect();
            for path in crate_paths(&code.join("\n")) {
                let first = path.split("::").next().unwrap_or_default();
                let allowed = ALLOWED
                    .iter()
                    .any(|(part, may)| *part == name && path.starts_with(may));
                if UPPER.contains(&first) && !allowed {
                    wrong.push(format!("{}: {path}", file.display()));
                }
            }
        }
    }
    assert!(checked > 50, "only {checked} files found");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn paths_are_found_alone_and_in_groups() {
    let code = "use crate::{app::{App, Job}, settings};\nlet x = crate::ui::theme::BG;";
    assert_eq!(
        crate_paths(code),
        ["app::{App, Job}", "settings", "ui::theme::BG"]
    );
    let up = crate_paths("use super::super::ui::View;");
    assert!(up.contains(&"ui::View".to_string()), "{up:?}");
}
