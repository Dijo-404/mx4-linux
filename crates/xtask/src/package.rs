use std::collections::BTreeSet;
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, ensure};

use crate::{output, root, run};

pub fn package(directory: &Path, bundle: bool) -> Result<()> {
    fs::create_dir_all(directory)?;
    let tree = directory.canonicalize()?;
    run(Command::new("cargo")
        .args(["rustc", "--release", "--locked"])
        .args(["--package", "mx4-linux", "--bin", "mx4-linux"])
        .args(["--", "-C", "link-arg=-Wl,-rpath,$ORIGIN/../lib"])
        .current_dir(root()))?;
    let xtask = env::current_exe()?;
    let target = xtask.ancestors().nth(2).context("No target directory")?;

    install("755", &tree.join("bin"), [target.join("release/mx4-linux")])?;
    install("755", &tree, ["install.sh"])?;
    install("644", &tree, ["LICENSE", "README.md", "CHANGELOG.md"])?;
    install("644", &tree.join("data"), files(&root().join("data"))?)?;
    install(
        "644",
        &tree.join("docs"),
        [
            "docs/install.md",
            "docs/configuration.md",
            "docs/desktop-features.md",
            "docs/local-utilities.md",
            "docs/architecture.md",
        ],
    )?;
    if bundle {
        let layer_shell = |variable: &str| {
            output(
                Command::new("pkg-config")
                    .arg(format!("--variable={variable}"))
                    .arg("gtk4-layer-shell-0"),
            )
            .map(|path| PathBuf::from(path.trim_end()))
        };
        let library = layer_shell("libdir")?.join("libgtk4-layer-shell.so.0");
        install("755", &tree.join("lib"), [library])?;
        let licenses = tree.join("licenses");
        fs::create_dir(&licenses)?;
        for (source, name) in [
            (
                layer_shell("prefix")?.join("share/licenses/gtk4-layer-shell/LICENSE"),
                "gtk4-layer-shell.txt",
            ),
            (
                root().join("crates/app/assets/fonts/OFL.txt"),
                "JetBrainsMono.txt",
            ),
        ] {
            run(Command::new("install")
                .arg("-m644")
                .arg(source)
                .arg(licenses.join(name)))?;
        }
        fs::write(licenses.join("crates.txt"), crate_licences()?)?;
    }
    Ok(())
}

fn install<F: AsRef<OsStr>>(
    mode: &str,
    directory: &Path,
    files: impl IntoIterator<Item = F>,
) -> Result<()> {
    run(Command::new("install")
        .arg(format!("-Dm{mode}"))
        .arg("-t")
        .arg(directory)
        .args(files)
        .current_dir(root()))
}

fn files(directory: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(directory).with_context(|| directory.display().to_string())? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            files.push(entry.path());
        }
    }
    files.sort();
    Ok(files)
}

fn crate_licences() -> Result<Vec<u8>> {
    let cargo_home = env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(env::home_dir()?.join(".cargo")))
        .context("No home directory")?;
    let registries: Vec<PathBuf> = fs::read_dir(cargo_home.join("registry/src"))?
        .map(|entry| Ok(entry?.path()))
        .collect::<Result<_>>()?;
    let crates = output(
        Command::new("cargo")
            .args(["tree", "--locked", "--package", "mx4-linux"])
            .args(["--edges", "normal", "--prefix", "none"])
            .args(["--format", "{p}|{l}"])
            .current_dir(root()),
    )?;
    let crates: BTreeSet<&str> = crates
        .lines()
        .map(|line| line.trim_end_matches(" (*)"))
        .filter(|line| !line.contains(" (/"))
        .collect();
    let mut licences = Vec::new();
    for line in crates {
        let (package, licence) = line.split_once('|').context("Unknown cargo tree output")?;
        let mut words = package.split(' ');
        let (Some(name), Some(version)) = (words.next(), words.next()) else {
            continue;
        };
        write!(licences, "\n===== {name} {version}: {licence}\n\n")?;
        let folder = format!("{name}-{}", version.trim_start_matches('v'));
        let mut texts = Vec::new();
        if name == "gtk4-layer-shell" || name == "gtk4-layer-shell-sys" {
            texts.push(root().join("licenses/gtk4-layer-shell-gir.txt"));
        } else {
            for registry in &registries {
                let folder = registry.join(&folder);
                if folder.is_dir() {
                    texts.extend(files(&folder)?.into_iter().filter(|file| is_licence(file)));
                }
            }
        }
        ensure!(
            !texts.is_empty(),
            "No licence text found for {name} {version}"
        );
        for text in texts {
            licences.extend(fs::read(text)?);
            licences.push(b'\n');
        }
    }
    Ok(licences)
}

fn is_licence(file: &Path) -> bool {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let name = name.to_lowercase();
    ["license", "licence", "copying", "notice"]
        .iter()
        .any(|start| name.starts_with(start))
}

pub fn check(directory: &Path) -> Result<()> {
    let tree = directory.canonicalize()?;
    let program = tree.join("bin/mx4-linux");
    let libraries = output(Command::new("ldd").arg(&program))?;
    ensure!(!libraries.contains("not found"), "{libraries}");
    let first = libraries
        .lines()
        .find(|line| line.contains("libgtk4-layer-shell") || line.contains("libwayland-client"))
        .unwrap_or_default();
    // Loaded after libwayland-client, or from elsewhere, gtk4-layer-shell cannot place the Actions Ring.
    ensure!(
        first.contains("libgtk4-layer-shell") && first.contains(&format!("{}/", tree.display())),
        "The bundled gtk4-layer-shell is not loaded first: {first}"
    );
    let symbols = output(
        Command::new("objdump")
            .arg("-T")
            .arg(&program)
            .args(files(&tree.join("lib"))?),
    )?;
    let glibc = highest_glibc(&symbols).context("No glibc symbol found")?;
    ensure!(
        numbers(glibc) <= vec![2, 39],
        "The program needs GLIBC_{glibc}"
    );

    let home = tempfile::tempdir()?;
    let isolated = |program: &Path| {
        let mut command = Command::new(program);
        command
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_DATA_HOME")
            .env_remove("XDG_STATE_HOME")
            .env("HOME", home.path());
        command
    };
    run(isolated(&tree.join("install.sh")).arg("--no-access-rule"))?;
    run(isolated(&home.path().join(".local/bin/mx4-linux")).args(["doctor", "--json"]))?;
    println!("The release is complete; highest glibc symbol: GLIBC_{glibc}");
    Ok(())
}

fn highest_glibc(symbols: &str) -> Option<&str> {
    symbols
        .split("GLIBC_")
        .skip(1)
        .filter_map(|text| text.split(|c: char| c != '.' && !c.is_ascii_digit()).next())
        .filter(|version| !version.is_empty())
        .max_by_key(|version| numbers(version))
}

fn numbers(version: &str) -> Vec<u32> {
    version
        .split('.')
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_as_numbers() {
        let symbols =
            "0 DF *UND* 0 (GLIBC_2.4) a\n0 (GLIBC_2.39) b\n0 (GLIBC_2.2.5) c\n0 GLIBC_PRIVATE d";
        assert_eq!(highest_glibc(symbols), Some("2.39"));
        assert_eq!(highest_glibc("GLIBC_PRIVATE"), None);
    }

    #[test]
    fn licence_files_are_found_in_every_spelling() {
        for name in ["LICENSE-MIT", "Licence.txt", "COPYING", "NOTICE"] {
            assert!(is_licence(Path::new(name)), "{name}");
        }
        assert!(!is_licence(Path::new("README.md")));
    }
}
