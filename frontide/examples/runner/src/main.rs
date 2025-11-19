use std::env;
use std::process::{Command, Stdio};

use anyhow::{anyhow, bail, Context, Result};

struct Example {
    name: &'static str,
    package: &'static str,
    description: &'static str,
}

const EXAMPLES: &[Example] = &[
    Example {
        name: "minimal",
        package: "frontide_examples_minimal",
        description: "Fixed-tick hello world showing the core schedule.",
    },
    Example {
        name: "hook-demo",
        package: "frontide_examples_hook_demo",
        description: "Ability hook playground demonstrating effect callbacks.",
    },
    Example {
        name: "moba",
        package: "frontide_examples_moba",
        description: "Mouse-driven hero skirmish versus creeps from four directions.",
    },
    Example {
        name: "tower-defense",
        package: "frontide_examples_tower_defense",
        description: "Tower defense sandbox built on the FRONTIDE core APIs.",
    },
];

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let Some(first) = args.next() else {
        print_help();
        return Ok(());
    };

    match first.as_str() {
        "list" | "--list" | "-l" => {
            print_list();
            Ok(())
        }
        "--help" | "-h" | "help" => {
            print_help();
            Ok(())
        }
        "run" => run_example(args.collect()),
        other => {
            bail!("unknown command '{other}', run with --help for usage")
        }
    }
}

fn run_example(args: Vec<String>) -> Result<()> {
    if args.is_empty() {
        bail!("run requires an example name; try 'cargo run -p frontide_examples_runner -- list'");
    }

    let example_name = args[0].as_str();
    let Some(example) = EXAMPLES.iter().find(|ex| ex.name == example_name) else {
        bail!("unknown example '{example_name}'. Use 'list' to see available names");
    };

    let mut release = false;
    let mut passthrough: Vec<String> = Vec::new();
    let mut idx = 1;
    while idx < args.len() {
        match args[idx].as_str() {
            "--release" => {
                release = true;
                idx += 1;
            }
            "--" => {
                passthrough.extend(args[idx + 1..].iter().cloned());
                break;
            }
            other => {
                bail!("unrecognized flag '{other}' for run command");
            }
        }
    }

    println!(
        "Launching example '{}' (package '{}')…",
        example.name, example.package
    );

    let mut cmd = Command::new("cargo");
    cmd.arg("run").arg("-p").arg(example.package);
    if release {
        cmd.arg("--release");
    }
    if !passthrough.is_empty() {
        cmd.arg("--");
        cmd.args(&passthrough);
    }
    cmd.stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

    let status = cmd.status().with_context(|| {
        format!(
            "failed to run cargo for '{}', ensure Cargo is on PATH",
            example.package
        )
    })?;
    if status.success() {
        Ok(())
    } else {
        Err(anyhow!(
            "cargo run -p {} exited with status {}",
            example.package,
            status
        ))
    }
}

fn print_list() {
    println!("Available FRONTIDE examples:\n");
    for example in EXAMPLES {
        println!("  {:14} – {}", example.name, example.description);
    }
    println!("\nRun an example with: cargo run -p frontide_examples_runner -- run <name> [--release] [-- <args>...]\n");
}

fn print_help() {
    println!(
        "frontide_examples_runner

USAGE:
    cargo run -p frontide_examples_runner -- [COMMAND]

COMMANDS:
    list                 List available example applications
    run <name> [flags]   Launch an example (supports --release and -- <args>...)
    help                 Show this message
"
    );
}
