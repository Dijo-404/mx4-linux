use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

pub fn check(root: &Path) -> Result<Vec<String>> {
    let mut problems = Vec::new();
    check_file(root, Path::new("install.sh"), &mut problems)?;
    let mut crates: BTreeMap<PathBuf, (usize, usize)> = BTreeMap::new();
    let mut files = Vec::new();
    rust_files(root, Path::new("crates"), &mut files)?;
    files.sort();
    for file in files {
        let (comments, lines) = check_file(root, &file, &mut problems)?;
        let total = crates
            .entry(file.components().take(2).collect())
            .or_default();
        total.0 += comments;
        total.1 += lines;
    }
    for (name, (comments, lines)) in crates {
        if comments * 100 > lines {
            problems.push(format!(
                "{}: {comments} comment lines in {lines} lines are more than 1 percent",
                name.display()
            ));
        }
    }
    Ok(problems)
}

fn rust_files(root: &Path, directory: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(root.join(directory))? {
        let entry = entry?;
        let path = directory.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            rust_files(root, &path, files)?;
        } else if kind.is_file() && path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
    Ok(())
}

fn check_file(root: &Path, file: &Path, problems: &mut Vec<String>) -> Result<(usize, usize)> {
    let content =
        fs::read_to_string(root.join(file)).with_context(|| file.display().to_string())?;
    let rust = file.extension().is_some_and(|extension| extension == "rs");
    let is_code: fn(&str) -> bool = if rust { is_rust_code } else { is_shell_code };
    let (mut comments, mut run, mut exempt) = (0, 0, false);
    for (index, line) in content.lines().enumerate() {
        let mut fail = |problem: &str| {
            problems.push(format!("{}:{}: {problem}", file.display(), index + 1));
        };
        let text = line.trim_start_matches([' ', '\t']);
        let text = if rust {
            without_literals(text)
        } else {
            text.to_owned()
        };
        if rust && is_doc_or_block(&text) {
            fail("doc or block comment");
        }
        if !is_comment(&text, rust) {
            if !text.is_empty() {
                run = 0;
            }
            if let Some(comment) = after_code(&text, "//").filter(|_| rust) {
                comments += 1;
                if is_code(comment) {
                    fail("commented-out code");
                }
            }
            continue;
        }
        comments += 1;
        run += 1;
        if run == 1 {
            exempt = ["SAFETY:", "SPDX", "GPL-", "(MIT)"]
                .iter()
                .any(|mark| text.contains(mark));
        }
        if run == 2 && !exempt {
            fail("more than one comment line");
        }
        if is_code(&text) {
            fail("commented-out code");
        }
    }
    Ok((comments, content.lines().count()))
}

fn without_literals(text: &str) -> String {
    let text = text.replace(r#"'\"'"#, "").replace(r#"'"'"#, "");
    let mut kept = String::new();
    let mut rest = text.as_str();
    while let Some((code, string)) = rest.split_once('"') {
        let mut escaped = false;
        let Some(end) = string.find(|c| {
            let closes = c == '"' && !escaped;
            escaped = c == '\\' && !escaped;
            closes
        }) else {
            break;
        };
        kept.push_str(code);
        kept.push_str("\"\"");
        rest = &string[end + 1..];
    }
    kept + rest
}

fn is_comment(text: &str, rust: bool) -> bool {
    if rust {
        text.starts_with("//")
    } else {
        text.starts_with('#') && !text.starts_with("#!") && !text.starts_with("# shellcheck ")
    }
}

fn after_code<'a>(text: &'a str, mark: &str) -> Option<&'a str> {
    text.match_indices(mark)
        .find(|(at, _)| text[..*at].ends_with([' ', ';', ',', '(', ')', '{', '}']))
        .map(|(at, _)| &text[at..])
}

fn is_doc_or_block(text: &str) -> bool {
    ["///", "//!", "/*"]
        .iter()
        .any(|mark| text.starts_with(mark))
        || after_code(text, "/*").is_some()
        || is_doc_attribute(text)
}

fn is_doc_attribute(text: &str) -> bool {
    let attribute = text.strip_prefix("#[").or(text.strip_prefix("#!["));
    attribute.is_some_and(|attribute| {
        attribute.match_indices("doc").any(|(at, name)| {
            (at == 0 || attribute[..at].ends_with([' ', '(', ',']))
                && attribute[at + name.len()..]
                    .trim_start_matches(' ')
                    .starts_with('=')
        })
    })
}

fn is_rust_code(comment: &str) -> bool {
    let text = comment.trim_start_matches("//").trim_start_matches(' ');
    comment.ends_with([';', '{', '}'])
        || comment.ends_with("),")
        || comment.ends_with(',') && comment.contains("=>")
        || ["#[", "#![", "fn ", "pub "]
            .iter()
            .any(|start| text.starts_with(start))
        || text
            .strip_prefix("let ")
            .is_some_and(|rest| rest.contains('='))
        || text
            .strip_prefix("use ")
            .and_then(|path| path.split_once("::"))
            .is_some_and(|(name, _)| {
                !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c == '_')
            })
}

fn is_shell_code(comment: &str) -> bool {
    let text = comment.trim_start_matches('#').trim_start_matches(' ');
    let (word, rest) = text.split_once(' ').unwrap_or((text, ""));
    comment.ends_with([';', '{', '}', '\\'])
        || comment.ends_with("; then")
        || comment.ends_with("; do")
        || matches!(text, "fi" | "done" | "esac" | "else")
        || text.starts_with("local ")
        || text.starts_with("export ")
        || text.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphabetic() || c == '_')
        })
        || matches!(
            word,
            "echo" | "printf" | "cd" | "rm" | "cp" | "mv" | "install" | "sudo"
        ) && rest
            .trim_start_matches(' ')
            .starts_with(['-', '"', '$', '/'])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problems(rust: &str, shell: &str) -> Vec<String> {
        let root = tempfile::tempdir().unwrap();
        let sample = root.path().join("crates/sample");
        fs::create_dir_all(&sample).unwrap();
        let filler = "fn a() {}\n".repeat(300);
        fs::write(sample.join("lib.rs"), format!("{rust}\n{filler}")).unwrap();
        fs::write(root.path().join("install.sh"), shell).unwrap();
        check(root.path()).unwrap()
    }

    #[test]
    fn single_comments_and_strings_are_allowed() {
        for code in [
            "let x = 1;",
            "// If the mouse sleeps, the first reply is lost\nlet x = 1;\n\n// The panel needs a second write",
            "// SAFETY: the pointer is valid\n// until the window closes",
            "// let the mouse settle before the read",
            "// Does the mouse answer (or not)?",
            "let x = \"a { /* flat */ }\";",
            "let a = '\"'; let b = \"x // y\";",
            "let x = \"https://example.org/\"; let y = 1;",
        ] {
            assert_eq!(problems(code, ""), [""; 0], "{code}");
        }
    }

    #[test]
    fn everything_else_is_reported_with_its_line() {
        for (problem, code) in [
            ("1: doc or block comment", "/// Text"),
            ("1: doc or block comment", "let x = /* why */ 3;"),
            ("1: doc or block comment", "let x = 1; /* one\ntwo */"),
            (
                "1: doc or block comment",
                "#[cfg_attr(all(), doc = \"Text\")]",
            ),
            ("3: more than one comment line", "// one\n\n// two"),
            ("1: commented-out code", "// let x = foo(bar)"),
            ("1: commented-out code", "let x = foo // let y = 2;"),
            ("1: commented-out code", "let x = foo; // let y = 2;"),
            ("1: commented-out code", "foo(); //let y = 2;"),
            (
                "2: commented-out code",
                "// SAFETY: the pointer is valid\n// foo(bar);",
            ),
        ] {
            let expected = format!("crates/sample/lib.rs:{problem}");
            assert_eq!(problems(code, ""), [expected], "{code}");
        }
    }

    #[test]
    fn a_crate_with_many_comments_is_reported() {
        let code = "// why\nlet x = 1;\n".repeat(4);
        let expected = "crates/sample: 4 comment lines in 309 lines are more than 1 percent";
        assert_eq!(problems(&code, ""), [expected]);
    }

    #[test]
    fn the_installer_follows_the_same_rules() {
        let allowed = "#!/bin/sh\n# shellcheck disable=SC2086\n# Prompts read the terminal.\nls\n";
        assert_eq!(problems("", allowed), [""; 0]);
        for (problem, code) in [
            ("2: more than one comment line", "# one\n# two"),
            ("1: commented-out code", "# if true; then"),
            ("1: commented-out code", "# done"),
            ("1: commented-out code", "# work=1"),
            ("1: commented-out code", "# rm -rf build"),
        ] {
            let expected = format!("install.sh:{problem}");
            assert_eq!(problems("", code), [expected], "{code}");
        }
    }
}
