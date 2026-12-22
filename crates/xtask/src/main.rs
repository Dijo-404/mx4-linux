mod clean;
mod gui;
mod layer_shell;
mod package;

use std::env;
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};

use anyhow::{Context, Result, ensure};
use clap::error::ErrorKind;
use clap::{CommandFactory, Parser};

#[derive(Parser)]
#[command(
    bin_name = "cargo xtask",
    about = "Packaging and checks for developers"
)]
enum Task {
    #[command(about = "Build the program and lay out an installation")]
    Package {
        #[arg(
            long,
            help = "Include gtk4-layer-shell and all licences, for use on other computers"
        )]
        bundle: bool,
        #[arg(help = "A new directory")]
        directory: PathBuf,
    },
    #[command(about = "Check the libraries of a bundle and install it into an empty home")]
    CheckPackage { directory: PathBuf },
    #[command(about = "Check the comment rules of CONTRIBUTING.md")]
    CheckClean,
    #[command(about = "Run the tests that open windows on a private Broadway display")]
    TestGui {
        #[arg(
            value_name = "FILTER",
            trailing_var_arg = true,
            allow_hyphen_values = true
        )]
        filters: Vec<String>,
    },
    #[command(about = "Build and install gtk4-layer-shell, by default to /usr/local with sudo")]
    LayerShell {
        #[arg(help = "An absolute path")]
        prefix: Option<PathBuf>,
    },
}

fn main() -> Result<ExitCode> {
    match Task::parse() {
        Task::Package { directory, .. } if directory.exists() => usage("DIRECTORY already exists"),
        Task::Package { bundle, directory } => package::package(&directory, bundle)?,
        Task::CheckPackage { directory } => package::check(&directory)?,
        Task::CheckClean => {
            let problems = clean::check(&root()?)?;
            for problem in &problems {
                println!("{problem}");
            }
            return Ok(ExitCode::from(u8::from(!problems.is_empty())));
        }
        Task::TestGui { filters } => return gui::test(&filters),
        Task::LayerShell { prefix } => match prefix {
            Some(prefix) if !prefix.is_absolute() => usage("PREFIX must be an absolute path"),
            prefix => layer_shell::install(prefix.as_deref())?,
        },
    }
    Ok(ExitCode::SUCCESS)
}

fn usage(problem: &str) -> ! {
    Task::command()
        .error(ErrorKind::ValueValidation, problem)
        .exit()
}

fn root() -> Result<PathBuf> {
    // Not env!(): Cargo does not build this again after the checkout moved.
    let package = env::var_os("CARGO_MANIFEST_DIR").context("Run this as cargo xtask")?;
    Ok(PathBuf::from(package).join("../.."))
}

fn run(command: &mut Command) -> Result<()> {
    let program = command.get_program().to_owned();
    let status = command
        .status()
        .with_context(|| format!("Cannot start {}", program.display()))?;
    ensure!(status.success(), "{} failed: {status}", program.display());
    Ok(())
}

fn output(command: &mut Command) -> Result<String> {
    let program = command.get_program().to_owned();
    let output = command
        .stderr(Stdio::inherit())
        .output()
        .with_context(|| format!("Cannot start {}", program.display()))?;
    ensure!(
        output.status.success(),
        "{} failed: {}",
        program.display(),
        output.status
    );
    Ok(String::from_utf8(output.stdout)?)
}
