// SPDX-License-Identifier: GPL-3.0-or-later

//! HwPulse terminal client.

use std::collections::HashMap;
use std::io::{self, BufWriter, Write};
use std::time::Duration;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use futures_util::StreamExt;
use hwpulse_core::{Unit, Value, pattern_matches};
use hwpulse_proto::{DaemonProxy, MetricInfo, value_from_variant};
use tokio::signal::unix::{SignalKind, signal};

/// Inspect the hardware metrics served by the HwPulse daemon.
#[derive(Debug, Parser)]
#[command(name = "hwpulse", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// List the available metrics (optionally filtered, e.g. `cpu.*`).
    List {
        /// Patterns where `*` matches anything.
        patterns: Vec<String>,
    },
    /// Print the current value of the matching metrics once.
    Get {
        /// Patterns where `*` matches anything.
        #[arg(required = true)]
        patterns: Vec<String>,
    },
    /// Show the matching metrics live until Ctrl+C.
    Watch {
        /// Patterns where `*` matches anything (default: a panel overview).
        patterns: Vec<String>,
        /// Refresh interval in milliseconds.
        #[arg(short, long, default_value_t = 1000)]
        interval: u32,
    },
    /// Show how much each provider costs to read.
    Stats,
}

/// Metrics shown by `watch` without patterns: what a panel would show.
const OVERVIEW: [&str; 14] = [
    "cpu.usage",
    "cpu.freq",
    "cpu.package.temp",
    "memory.usage",
    "gpu.*.usage",
    "gpu.*.temp",
    "gpu.*.power",
    "gpu.*.busy",
    "disk.*.temp",
    "hwmon.*.fan*",
    "battery.*.percent",
    "battery.*.rate",
    "peripheral.*.battery",
    "hwpulse.self.*",
];

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("cannot start the Tokio runtime")?
        .block_on(run(cli.command))
}

async fn run(command: Command) -> anyhow::Result<()> {
    let connection = zbus::Connection::session()
        .await
        .context("cannot reach the session bus")?;
    let daemon = DaemonProxy::new(&connection).await?;
    let metrics = daemon
        .list_metrics()
        .await
        .context("the HwPulse daemon is not running (start it with `hwpulsed`)")?;
    let mut out = BufWriter::new(io::stdout().lock());

    match command {
        Command::List { patterns } => {
            for info in select(&metrics, &patterns) {
                let (id, label, unit, category, tier) = info;
                writeln!(out, "{id:<40} {category:<12} {tier:<7} {unit:<17} {label}")?;
            }
        }
        Command::Get { patterns } => {
            let selected = select(&metrics, &patterns);
            if selected.is_empty() {
                bail!("no metric matches {patterns:?}");
            }
            let ids: Vec<&str> = selected.iter().map(|m| m.0.as_str()).collect();
            let values = daemon.get_snapshot(&ids).await?;
            print_values(&mut out, &selected, &values)?;
        }
        Command::Watch { patterns, interval } => {
            drop(out);
            watch(&daemon, &metrics, &patterns, interval).await?;
            return Ok(());
        }
        Command::Stats => {
            writeln!(
                out,
                "{:<10} {:<7} {:>7} {:>9} {:>10} {:>10}",
                "PROVIDER", "TIER", "METRICS", "READS", "AVG (µs)", "MAX (µs)"
            )?;
            for (name, tier, count, reads, avg, max) in daemon.get_provider_stats().await? {
                writeln!(
                    out,
                    "{name:<10} {tier:<7} {count:>7} {reads:>9} {avg:>10} {max:>10}"
                )?;
            }
        }
    }
    out.flush()?;
    Ok(())
}

async fn watch(
    daemon: &DaemonProxy<'_>,
    metrics: &[MetricInfo],
    patterns: &[String],
    interval: u32,
) -> anyhow::Result<()> {
    let patterns: Vec<String> = if patterns.is_empty() {
        OVERVIEW.iter().map(|p| (*p).to_owned()).collect()
    } else {
        patterns.to_vec()
    };
    let selected = select(metrics, &patterns);
    if selected.is_empty() {
        bail!("no metric matches {patterns:?}");
    }
    let ids: Vec<&str> = selected.iter().map(|m| m.0.as_str()).collect();
    let mut samples = daemon.receive_sample().await?;
    let subscription = daemon.subscribe(&ids, interval).await?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;

    loop {
        tokio::select! {
            Some(sample) = samples.next() => {
                let Ok(args) = sample.args() else { continue };
                if args.id != subscription {
                    continue;
                }
                let mut out = BufWriter::new(io::stdout().lock());
                // Clear the screen and move to the top-left corner.
                write!(out, "\x1b[2J\x1b[H")?;
                writeln!(out, "HwPulse · cada {interval} ms · Ctrl+C para salir\n")?;
                print_values(&mut out, &selected, &args.values)?;
                out.flush()?;
            }
            _ = interrupt.recv() => break,
            _ = terminate.recv() => break,
            () = tokio::time::sleep(Duration::from_secs(30)) => {
                bail!("no data from the daemon for 30 s");
            }
        }
    }
    // The daemon also drops it when we disconnect; this is just tidy.
    daemon.unsubscribe(subscription).await.ok();
    Ok(())
}

/// Metrics matching any pattern (all of them when there is none), in the
/// daemon's order.
fn select<'a>(metrics: &'a [MetricInfo], patterns: &[String]) -> Vec<&'a MetricInfo> {
    metrics
        .iter()
        .filter(|m| patterns.is_empty() || patterns.iter().any(|p| pattern_matches(p, &m.0)))
        .collect()
}

fn print_values(
    out: &mut impl Write,
    selected: &[&MetricInfo],
    values: &HashMap<String, zbus::OwnedVariant>,
) -> io::Result<()> {
    for (id, label, unit, ..) in selected {
        let unit = Unit::from_wire(unit).unwrap_or(Unit::None);
        let text = match values.get(id).and_then(value_from_variant) {
            Some(Value::Number(n)) => unit.format(n),
            Some(Value::Text(t)) => t.to_string(),
            None => "—".to_owned(),
        };
        writeln!(out, "{label:<38} {text:>14}   \x1b[2m{id}\x1b[0m")?;
    }
    Ok(())
}
