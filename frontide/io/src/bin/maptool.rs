use std::env;
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use frontide_io::{generate_map, MapData, MapEncodeError, MapGeneratorConfig};

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let Some(command) = args.next() else {
        print_usage();
        return Ok(());
    };

    match command.as_str() {
        "build" => run_build(args),
        "validate" => run_validate(args),
        "help" | "--help" | "-h" => {
            print_usage();
            Ok(())
        }
        other => {
            bail!("unknown command '{other}'. Use `frontide-maptool help` for usage");
        }
    }
}

fn run_build(mut args: impl Iterator<Item = String>) -> Result<()> {
    let mut seed: Option<u64> = None;
    let mut width: u32 = 96;
    let mut height: u32 = 96;
    let mut site_count: usize = 4;
    let mut deposits: u8 = 5;
    let mut output: Option<PathBuf> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--seed" => {
                let raw = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--seed expects a value"))?;
                seed = Some(parse_u64(&raw).context("--seed parse error")?);
            }
            "--width" => {
                width = parse_next::<u32>(&mut args, "--width")?;
            }
            "--height" => {
                height = parse_next::<u32>(&mut args, "--height")?;
            }
            "--sites" => {
                site_count = parse_next::<usize>(&mut args, "--sites")?;
            }
            "--deposits" => {
                deposits = parse_next::<u8>(&mut args, "--deposits")?;
            }
            "--out" | "-o" => {
                let path = args
                    .next()
                    .map(PathBuf::from)
                    .ok_or_else(|| anyhow::anyhow!("--out expects a file path"))?;
                output = Some(path);
            }
            other => bail!("unknown build flag '{other}'"),
        }
    }

    let seed = seed.ok_or_else(|| anyhow::anyhow!("--seed is required for build command"))?;
    let output =
        output.ok_or_else(|| anyhow::anyhow!("--out <path> is required for build command"))?;

    let config = MapGeneratorConfig::new(width, height)
        .with_site_count(site_count)
        .with_deposits_per_site(deposits);
    let map = generate_map(seed, config);
    let encoded = map.encode().map_err(map_encode_error)?;

    if let Some(parent) = output.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating parent directories for {}", output.display()))?;
        }
    }
    let mut file = File::create(&output)
        .with_context(|| format!("creating output file {}", output.display()))?;
    file.write_all(&encoded)
        .with_context(|| format!("writing map file {}", output.display()))?;

    println!(
        "built map: seed={:#x} size={}x{} sites={} deposits/site={} -> {} ({} bytes)",
        seed,
        map.header.width,
        map.header.height,
        site_count,
        deposits,
        output.display(),
        encoded.len()
    );

    Ok(())
}

fn run_validate(mut args: impl Iterator<Item = String>) -> Result<()> {
    let mut input: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--input" | "-i" => {
                let path = args
                    .next()
                    .map(PathBuf::from)
                    .ok_or_else(|| anyhow::anyhow!("--input expects a file path"))?;
                input = Some(path);
            }
            other => bail!("unknown validate flag '{other}'"),
        }
    }

    let input =
        input.ok_or_else(|| anyhow::anyhow!("--input <path> required for validate command"))?;
    let bytes =
        std::fs::read(&input).with_context(|| format!("reading map file {}", input.display()))?;
    let map = MapData::decode(&bytes)
        .with_context(|| format!("decoding map file {}", input.display()))?;
    println!(
        "map ok: seed={:#x} size={}x{} passable={} hazard_cells={}",
        map.header.seed,
        map.header.width,
        map.header.height,
        map.passability.iter().filter(|value| **value != 0).count(),
        map.hazards.iter().filter(|value| **value != 0).count()
    );
    Ok(())
}

fn parse_next<T>(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<T>
where
    T: std::str::FromStr,
    <T as std::str::FromStr>::Err: std::fmt::Display,
{
    let Some(value) = args.next() else {
        bail!("{flag} expects a value");
    };
    value
        .parse::<T>()
        .map_err(|err| anyhow::anyhow!("{flag} parse error: {err}"))
}

fn print_usage() {
    println!("frontide-maptool -- deterministic map utilities");
    println!();
    println!("Usage:");
    println!("  frontide-maptool build --seed <u64> --out <path> [--width <u32>] [--height <u32>] [--sites <usize>] [--deposits <u8>]");
    println!("  frontide-maptool validate --input <path>");
    println!("  frontide-maptool help");
}

fn map_encode_error(err: MapEncodeError) -> anyhow::Error {
    anyhow::anyhow!("failed to encode map: {err}")
}

fn parse_u64(raw: &str) -> Result<u64> {
    if let Some(stripped) = raw.strip_prefix("0x") {
        u64::from_str_radix(stripped, 16).map_err(|err| err.into())
    } else {
        raw.parse::<u64>().map_err(|err| err.into())
    }
}
