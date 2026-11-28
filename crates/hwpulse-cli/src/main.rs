// SPDX-License-Identifier: GPL-3.0-or-later

//! HwPulse terminal client.

use std::collections::HashMap;
use std::io::{self, BufWriter, Write};
use std::time::Duration;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand, ValueEnum};
use futures_util::StreamExt;
use hwpulse_core::export::{Format, Series};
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
    /// Write the history kept by the daemon (numbers only) as CSV or JSON.
    /// The daemon keeps the last 600 samples of each metric read recently.
    Export {
        /// Patterns where `*` matches anything (default: every metric).
        patterns: Vec<String>,
        /// How far back, in seconds.
        #[arg(short, long, default_value_t = 600)]
        seconds: u32,
        /// Output format.
        #[arg(short, long, value_enum, default_value_t = ExportFormat::Csv)]
        format: ExportFormat,
        /// File to write (default: standard output).
        #[arg(short, long)]
        output: Option<std::path::PathBuf>,
    },
    /// Show the power source and the battery saver, or change the saver
    /// (`hwpulse power --saver off`).
    Power {
        /// Slower reads while on battery.
        #[arg(long)]
        saver: Option<Toggle>,
    },
    /// Start a short SMART self-test on an NVMe drive (e.g. `nvme0n1`).
    /// Asks for the administrator password; progress shows in
    /// `hwpulse get 'disk.*.smart.selftest'`.
    Selftest {
        /// Drive name, as in `disk.<name>.smart.*`.
        disk: String,
    },
    /// Show the busiest processes (CPU, memory, disk and GPU), measured
    /// over one second.
    Top {
        /// How many processes to show.
        #[arg(short = 'n', long, default_value_t = 15)]
        count: usize,
        /// Column to sort by.
        #[arg(short, long, value_enum, default_value_t = SortBy::Cpu)]
        sort: SortBy,
    },
    /// Show the settings of the Logitech devices, or change one
    /// (`hwpulse peripherals set g304_lightspeed_wireless_gaming_mouse dpi 1600`).
    Peripherals {
        #[command(subcommand)]
        action: Option<PeripheralAction>,
    },
    /// Show the alert rules and the alerts currently active.
    Alerts {
        #[command(subcommand)]
        action: Option<AlertAction>,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum SortBy {
    Cpu,
    Memory,
    Disk,
    Gpu,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ExportFormat {
    Csv,
    Json,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Toggle {
    On,
    Off,
}

#[derive(Debug, Subcommand)]
enum PeripheralAction {
    /// Change one setting; the device confirms it before this returns.
    Set {
        /// Device id, as shown by `hwpulse peripherals`.
        device: String,
        /// Setting key (`dpi`, `report_rate`, `smartshift_mode`…).
        key: String,
        /// New value, as listed (a number, one of the choices, true/false).
        value: String,
    },
}

#[derive(Debug, Subcommand)]
enum AlertAction {
    /// Enable, disable or change the threshold of a rule (e.g.
    /// `hwpulse alerts set cpu_temp --threshold 90`).
    Set {
        /// Rule id, as shown by `hwpulse alerts`.
        rule: String,
        /// Turn the rule off.
        #[arg(long, conflicts_with = "on")]
        off: bool,
        /// Turn the rule on.
        #[arg(long)]
        on: bool,
        /// New threshold, in the unit shown by `hwpulse alerts`.
        #[arg(short, long)]
        threshold: Option<f64>,
    },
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
        Command::Export {
            patterns,
            seconds,
            format,
            output,
        } => {
            let format = match format {
                ExportFormat::Csv => Format::Csv,
                ExportFormat::Json => Format::Json,
            };
            let text = export(&daemon, &metrics, &patterns, seconds, format).await?;
            match output {
                Some(path) => std::fs::write(&path, text)
                    .with_context(|| format!("cannot write {}", path.display()))?,
                None => out.write_all(text.as_bytes())?,
            }
        }
        Command::Power { saver } => power(&mut out, &daemon, saver).await?,
        Command::Selftest { disk } => {
            daemon.start_self_test(&disk).await?;
            writeln!(out, "Self-test started on {disk}; it takes a few minutes.")?;
        }
        Command::Top { count, sort } => top(&mut out, &daemon, count, sort).await?,
        Command::Peripherals { action } => {
            if let Some(PeripheralAction::Set { device, key, value }) = action {
                daemon.set_peripheral_setting(&device, &key, &value).await?;
            }
            print_peripherals(&mut out, &daemon).await?;
        }
        Command::Alerts { action: None } => print_alerts(&mut out, &daemon).await?,
        Command::Alerts {
            action:
                Some(AlertAction::Set {
                    rule,
                    off,
                    on,
                    threshold,
                }),
        } => {
            let rules = daemon.list_alert_rules().await?;
            let Some(current) = rules.iter().find(|r| r.0 == rule) else {
                bail!("unknown rule {rule:?}; see `hwpulse alerts`");
            };
            let enabled = if off { false } else { on || current.2 };
            daemon
                .set_alert_rule(&rule, enabled, threshold.unwrap_or(current.5))
                .await?;
            print_alerts(&mut out, &daemon).await?;
        }
    }
    out.flush()?;
    Ok(())
}

async fn power(
    out: &mut impl Write,
    daemon: &DaemonProxy<'_>,
    saver: Option<Toggle>,
) -> anyhow::Result<()> {
    if let Some(saver) = saver {
        daemon
            .set_battery_saver(matches!(saver, Toggle::On))
            .await?;
    }
    let (on_battery, saver, power_saver) = daemon.get_power_state().await?;
    let source = if on_battery { "battery" } else { "mains" };
    let profile = if power_saver {
        "power saver"
    } else {
        "not power saver"
    };
    let effect = if saver && (on_battery || power_saver) {
        "intervals doubled"
    } else {
        "normal intervals"
    };
    let saver = if saver { "on" } else { "off" };
    writeln!(out, "power source:  {source}")?;
    writeln!(out, "power profile: {profile}")?;
    writeln!(out, "battery saver: {saver} ({effect})")?;
    Ok(())
}

/// History of the numeric metrics matching `patterns`, rendered.
async fn export(
    daemon: &DaemonProxy<'_>,
    metrics: &[MetricInfo],
    patterns: &[String],
    seconds: u32,
    format: Format,
) -> anyhow::Result<String> {
    let mut histories = Vec::new();
    for (id, label, unit, ..) in select(metrics, patterns) {
        let samples = daemon.get_history(id, seconds).await?;
        if !samples.is_empty() {
            let unit = Unit::from_wire(unit).unwrap_or(Unit::None);
            histories.push((id.as_str(), label.as_str(), unit, samples));
        }
    }
    if histories.is_empty() {
        bail!(
            "no history for {patterns:?}: the daemon only keeps samples of \
             metrics a client has read recently"
        );
    }
    let series: Vec<Series<'_>> = histories
        .iter()
        .map(|(id, label, unit, samples)| Series {
            id,
            label,
            unit: *unit,
            samples,
        })
        .collect();
    Ok(format.render(&series))
}

async fn top(
    out: &mut impl Write,
    daemon: &DaemonProxy<'_>,
    count: usize,
    sort: SortBy,
) -> anyhow::Result<()> {
    // Rates are deltas between two calls.
    daemon.get_processes().await?;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let mut rows = daemon.get_processes().await?;
    let key = |row: &hwpulse_proto::ProcessInfo| match sort {
        SortBy::Cpu => row.3,
        SortBy::Memory => row.4 as f64,
        SortBy::Disk => row.5.max(0.0) + row.6.max(0.0),
        SortBy::Gpu => row.7.max(0.0) * 1e12 + row.8 as f64,
    };
    rows.sort_by(|a, b| key(b).total_cmp(&key(a)));
    let (_, system_io) = daemon.get_root_processes().await?;
    let rate = |bps: f64| {
        if bps < 0.0 {
            "—".to_owned()
        } else {
            Unit::BytesPerSecond.format(bps)
        }
    };
    writeln!(
        out,
        "{:>7} {:<16} {:<10} {:>7} {:>10} {:>11} {:>11} {:>5} {:>10}",
        "PID", "NAME", "USER", "CPU", "MEMORY", "READ", "WRITE", "GPU", "VRAM"
    )?;
    for (pid, name, user, cpu, rss, read, write, gpu, vram, _, _) in rows.into_iter().take(count) {
        let gpu = if gpu < 0.0 {
            "—".to_owned()
        } else {
            format!("{gpu:.0}%")
        };
        let vram = if vram == 0 {
            "—".to_owned()
        } else {
            Unit::Bytes.format(vram as f64)
        };
        writeln!(
            out,
            "{pid:>7} {name:<16.16} {user:<10.10} {cpu:>6.1}% {:>10} {:>11} {:>11} {gpu:>5} {vram:>10}",
            Unit::Bytes.format(rss as f64),
            rate(read),
            rate(write),
        )?;
    }
    if !system_io {
        writeln!(
            out,
            "\n— disk I/O of other users' processes is off (enable it in the app's Processes page)"
        )?;
    }
    Ok(())
}

async fn print_peripherals(out: &mut impl Write, daemon: &DaemonProxy<'_>) -> anyhow::Result<()> {
    let settings = daemon.list_peripheral_settings().await?;
    if settings.is_empty() {
        writeln!(out, "No Logitech device with changeable settings.")?;
    }
    let mut last_device = String::new();
    for (device, name, key, _label, kind, value, min, max, step, choices, locked, _note) in settings
    {
        if device != last_device {
            writeln!(out, "\n{name}  \x1b[2m{device}\x1b[0m")?;
            last_device = device;
        }
        let accepted = match kind.as_str() {
            "number" => format!("{min}..{max} step {step}"),
            "choice" => choices.join(" | "),
            _ => "true | false".to_owned(),
        };
        let lock = if locked.is_empty() {
            String::new()
        } else {
            format!("  (locked: {locked})")
        };
        writeln!(out, "  {key:<22} {value:<10} [{accepted}]{lock}")?;
    }
    Ok(())
}

async fn print_alerts(out: &mut impl Write, daemon: &DaemonProxy<'_>) -> anyhow::Result<()> {
    writeln!(
        out,
        "{:<20} {:<4} {:>10} {:>10}  RULE",
        "ID", "ON", "THRESHOLD", "DEFAULT"
    )?;
    for (id, label, enabled, passive, unit, threshold, default, ..) in
        daemon.list_alert_rules().await?
    {
        let unit = Unit::from_wire(&unit).unwrap_or(Unit::None);
        let (threshold, default) = if matches!(unit, Unit::None | Unit::Count) {
            ("—".to_owned(), "—".to_owned())
        } else {
            (unit.format(threshold), unit.format(default))
        };
        let on = if enabled { "yes" } else { "no" };
        let note = if passive {
            " (only while another client reads it)"
        } else {
            ""
        };
        writeln!(
            out,
            "{id:<20} {on:<4} {threshold:>10} {default:>10}  {label}{note}"
        )?;
    }
    let active = daemon.get_active_alerts().await?;
    writeln!(out)?;
    if active.is_empty() {
        writeln!(out, "No active alerts.")?;
    }
    for (rule, metric, text) in active {
        writeln!(out, "ACTIVE {rule}: {text}   \x1b[2m{metric}\x1b[0m")?;
    }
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
    // Samples pause with a locked screen and stretch on battery: a long
    // silence is reported, not taken for a dead daemon.
    let quiet = Duration::from_millis(u64::from(interval) * 4).max(Duration::from_secs(30));
    let mut silent = false;

    loop {
        tokio::select! {
            Some(sample) = samples.next() => {
                let Ok(args) = sample.args() else { continue };
                if args.id != subscription {
                    continue;
                }
                silent = false;
                let mut out = BufWriter::new(io::stdout().lock());
                // Clear the screen and move to the top-left corner.
                write!(out, "\x1b[2J\x1b[H")?;
                writeln!(out, "HwPulse · cada {interval} ms · Ctrl+C para salir\n")?;
                print_values(&mut out, &selected, &args.values)?;
                out.flush()?;
            }
            _ = interrupt.recv() => break,
            _ = terminate.recv() => break,
            () = tokio::time::sleep(quiet), if !silent => {
                silent = true;
                writeln!(
                    io::stderr(),
                    "Sin datos del daemon desde hace {} s (¿pantalla bloqueada?); esperando…",
                    quiet.as_secs()
                )?;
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
