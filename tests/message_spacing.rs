//! Pass 30 L12: a user-facing message wrapped onto a new line without a
//! trailing `\` keeps the next line's indentation, so the app shows text like
//! "would undo              every change". This refuses that shape in the
//! non-test source: a word or punctuation, six or more spaces, then a word,
//! on a line that has a string literal before it.

use std::path::{Path, PathBuf};

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs")
            && !path
                .file_stem()
                .is_some_and(|s| s.to_string_lossy().ends_with("_tests"))
        {
            out.push(path);
        }
    }
}

#[test]
fn no_message_carries_a_wrapped_lines_indentation() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    rust_files(&root.join("src"), &mut files);
    rust_files(&root.join("src-tauri").join("src"), &mut files);
    assert!(
        files.len() > 50,
        "the source wasn't found under {}",
        root.display()
    );
    // The letter before the run must not be an escape (`\n        Header`
    // in a generated config is intended).
    let garbled = regex::Regex::new(r#""[^"]*?(?:^|[^\\])[a-z.;,] {6,}[A-Za-z(]"#).unwrap();
    let mut found = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for (number, line) in lines.iter().copied().enumerate() {
            // The test module follows; its fixtures may align columns. A
            // `#[cfg(test)]` on a helper fn doesn't end the scan.
            if line.starts_with("#[cfg(test)]")
                && lines[number + 1..]
                    .iter()
                    .find(|l| !l.trim().is_empty() && !l.trim_start().starts_with("#["))
                    .is_some_and(|l| l.starts_with("mod ") && l.trim_end().ends_with('{'))
            {
                break;
            }
            if line.trim_start().starts_with("//") {
                continue;
            }
            if garbled.is_match(line) {
                found.push(format!(
                    "{}:{}: {}",
                    file.strip_prefix(root).unwrap_or(&file).display(),
                    number + 1,
                    line.trim()
                ));
            }
        }
    }
    assert!(
        found.is_empty(),
        "string literals with a wrapped line's indentation inside (add a trailing \\ to the line before):\n{}",
        found.join("\n")
    );
}
