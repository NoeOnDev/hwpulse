// SPDX-License-Identifier: GPL-3.0-or-later

//! HwPulse terminal client.

use std::collections::HashMap;
use std::io::{self, BufWriter, IsTerminal, Write};
use std::process::ExitCode;
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand, ValueEnum};
use futures_util::StreamExt;
use hwpulse_core::export::{Format, Series};
use hwpulse_core::{Unit, Value, pattern_matches};
use hwpulse_i18n::{tr, trc, trf};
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
    /// Write the history kept by the daemon as CSV or JSON.
    ///
    /// Numbers only. The daemon keeps the last 600 samples of each metric
    /// read recently.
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
    /// Show the power source and the battery saver, or change the saver.
    ///
    /// For example: `hwpulse power --saver off`.
    Power {
        /// Slower reads while on battery.
        #[arg(long)]
        saver: Option<Toggle>,
    },
    /// Start a short SMART self-test on an NVMe drive (e.g. `nvme0n1`).
    ///
    /// Asks for the administrator password; progress shows in
    /// `hwpulse get 'disk.*.smart.selftest'`.
    Selftest {
        /// Drive name, as in `disk.<name>.smart.*`.
        disk: String,
    },
    /// Show the settings of the Logitech devices, or change one.
    ///
    /// For example:
    /// `hwpulse peripherals set g304_lightspeed_wireless_gaming_mouse dpi 1600`.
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
    /// Enable, disable or change the threshold of a rule.
    ///
    /// For example: `hwpulse alerts set cpu_temp --threshold 90`.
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

fn main() -> ExitCode {
    // What is printed for people is in their language; the help that clap
    // writes and the exported data are not translated.
    hwpulse_i18n::init();
    let cli = Cli::parse();
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context(tr("cannot start the Tokio runtime"))
        .and_then(|runtime| runtime.block_on(run(cli.command)));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        // Whoever read the output had enough (`hwpulse list | head`): that
        // is not an error to report.
        Err(error) if is_broken_pipe(&error) => ExitCode::SUCCESS,
        Err(error) => {
            // Nothing else to do if even this cannot be written.
            writeln!(io::stderr(), "Error: {error:?}").ok();
            ExitCode::FAILURE
        }
    }
}

/// Whether `error` is a write to a pipe nobody reads any more.
fn is_broken_pipe(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<io::Error>()
            .is_some_and(|io| io.kind() == io::ErrorKind::BrokenPipe)
    })
}

/// Whether the output is a terminal that takes colours: not a pipe or a
/// file, and `NO_COLOR` is not set (<https://no-color.org>).
fn styled() -> bool {
    static STYLED: OnceLock<bool> = OnceLock::new();
    *STYLED.get_or_init(|| {
        io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty())
    })
}

/// `text` dimmed on a terminal, as it is anywhere else: the ids next to
/// the names, there to copy, not to read first.
fn dim(text: &str) -> String {
    if styled() {
        format!("\x1b[2m{text}\x1b[0m")
    } else {
        text.to_owned()
    }
}

async fn run(command: Command) -> anyhow::Result<()> {
    let connection = zbus::Connection::session()
        .await
        .context(tr("cannot reach the session bus"))?;
    let daemon = DaemonProxy::new(&connection).await?;
    let metrics = daemon.list_metrics().await.context(tr(
        "the HwPulse daemon is not running (start it with `systemctl --user start hwpulsed`)",
    ))?;
    let mut out = BufWriter::new(io::stdout().lock());

    match command {
        Command::List { patterns } => {
            for info in select_reporting(&metrics, &patterns, &mut io::stderr())? {
                let (id, label, unit, category, tier) = info;
                writeln!(out, "{id:<40} {category:<12} {tier:<7} {unit:<17} {label}")?;
            }
        }
        Command::Get { patterns } => {
            let selected = select_reporting(&metrics, &patterns, &mut io::stderr())?;
            let ids: Vec<&str> = selected.iter().map(|m| m.0.as_str()).collect();
            let values = daemon.get_snapshot(&ids).await?;
            print_values(&mut out, &selected, &values)?;
        }
        Command::Watch { patterns, interval } => {
            drop(out);
            watch(&daemon, &metrics, &patterns, interval).await?;
            return Ok(());
        }
        Command::Stats => print_stats(&mut out, &daemon).await?,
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
                    .with_context(|| trf("cannot write {}", &[&path.display()]))?,
                None => out.write_all(text.as_bytes())?,
            }
        }
        Command::Power { saver } => power(&mut out, &daemon, saver).await?,
        Command::Selftest { disk } => {
            daemon.start_self_test(&disk).await?;
            let started = trf("Self-test started on {}; it takes a few minutes.", &[&disk]);
            writeln!(out, "{started}")?;
        }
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
                bail!(
                    "{}",
                    trf(
                        "unknown rule {}; see `hwpulse alerts`",
                        &[&format_args!("{rule:?}")]
                    )
                );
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

async fn print_stats(out: &mut impl Write, daemon: &DaemonProxy<'_>) -> anyhow::Result<()> {
    let headers = [
        tr("PROVIDER"),
        tr("TIER"),
        tr("METRICS"),
        tr("READS"),
        tr("AVG (µs)"),
        tr("MAX (µs)"),
    ];
    let [name_w, tier_w, count_w, reads_w, avg_w, max_w] =
        column_widths(headers, [10, 7, 7, 9, 10, 10]);
    let [name, tier, count, reads, avg, max] = headers;
    writeln!(
        out,
        "{name:<name_w$} {tier:<tier_w$} {count:>count_w$} {reads:>reads_w$} \
         {avg:>avg_w$} {max:>max_w$}"
    )?;
    for (name, tier, count, reads, avg, max) in daemon.get_provider_stats().await? {
        writeln!(
            out,
            "{name:<name_w$} {tier:<tier_w$} {count:>count_w$} {reads:>reads_w$} \
             {avg:>avg_w$} {max:>max_w$}"
        )?;
    }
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
    let source = if on_battery {
        tr("battery")
    } else {
        tr("AC power")
    };
    let profile = if power_saver {
        tr("power saver")
    } else {
        tr("balanced or performance")
    };
    let effect = if saver && (on_battery || power_saver) {
        tr("intervals doubled")
    } else {
        tr("normal intervals")
    };
    let saver = if saver {
        trc("battery saver", "on")
    } else {
        trc("battery saver", "off")
    };
    let rows = [
        (tr("power source:"), source.to_owned()),
        (tr("power profile:"), profile.to_owned()),
        (tr("battery saver:"), format!("{saver} ({effect})")),
    ];
    // The values line up whatever the length of the translated names.
    let width = rows.iter().map(|(name, _)| char_width(name)).max();
    let width = width.unwrap_or(0);
    for (name, value) in rows {
        writeln!(out, "{name:<width$} {value}")?;
    }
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
    for (id, label, unit, ..) in select_reporting(metrics, patterns, &mut io::stderr())? {
        let samples = daemon.get_history(id, seconds).await?;
        if !samples.is_empty() {
            let unit = Unit::from_wire(unit).unwrap_or(Unit::None);
            histories.push((id.as_str(), label.as_str(), unit, samples));
        }
    }
    if histories.is_empty() {
        bail!(
            "{}",
            trf(
                "no history for {}: the daemon only keeps samples of metrics a \
                 client has read recently",
                &[&format_args!("{patterns:?}")]
            )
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

async fn print_peripherals(out: &mut impl Write, daemon: &DaemonProxy<'_>) -> anyhow::Result<()> {
    let settings = daemon.list_peripheral_settings().await?;
    if settings.is_empty() {
        writeln!(
            out,
            "{}",
            tr("No Logitech device with changeable settings.")
        )?;
    }
    let mut last_device = String::new();
    for (device, name, key, _label, kind, value, min, max, step, choices, locked, _note) in settings
    {
        if device != last_device {
            writeln!(out, "\n{name}  {}", dim(&device))?;
            last_device = device;
        }
        let accepted = match kind.as_str() {
            "number" => trf("{}..{} step {}", &[&min, &max, &step]),
            "choice" => choices.join(" | "),
            // The values to type, not words: as the daemon takes them.
            _ => "true | false".to_owned(),
        };
        let lock = if locked.is_empty() {
            String::new()
        } else {
            format!("  ({})", trf("locked: {}", &[&locked]))
        };
        writeln!(out, "  {key:<22} {value:<10} [{accepted}]{lock}")?;
    }
    Ok(())
}

async fn print_alerts(out: &mut impl Write, daemon: &DaemonProxy<'_>) -> anyhow::Result<()> {
    let headers = [tr("ID"), tr("ON"), tr("THRESHOLD"), tr("DEFAULT")];
    let [id_w, on_w, threshold_w, default_w] = column_widths(headers, [20, 4, 10, 10]);
    let [id, on, threshold, default] = headers;
    writeln!(
        out,
        "{id:<id_w$} {on:<on_w$} {threshold:>threshold_w$} {default:>default_w$}  {}",
        tr("RULE")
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
        let on = if enabled { tr("yes") } else { tr("no") };
        let note = if passive {
            format!(" ({})", tr("only while another client reads it"))
        } else {
            String::new()
        };
        writeln!(
            out,
            "{id:<id_w$} {on:<on_w$} {threshold:>threshold_w$} {default:>default_w$}  \
             {label}{note}"
        )?;
    }
    let active = daemon.get_active_alerts().await?;
    writeln!(out)?;
    if active.is_empty() {
        writeln!(out, "{}", tr("No active alerts."))?;
    }
    for (rule, metric, text) in active {
        let active = tr("ACTIVE");
        writeln!(out, "{active} {rule}: {text}   {}", dim(&metric))?;
    }
    Ok(())
}

async fn watch(
    daemon: &DaemonProxy<'_>,
    metrics: &[MetricInfo],
    patterns: &[String],
    interval: u32,
) -> anyhow::Result<()> {
    // The overview leaves out what this machine lacks without a word.
    let selected = if patterns.is_empty() {
        let overview: Vec<String> = OVERVIEW.iter().map(|p| (*p).to_owned()).collect();
        select(metrics, &overview)
    } else {
        select_reporting(metrics, patterns, &mut io::stderr())?
    };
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
                if styled() {
                    // Clear the screen and move to the top-left corner.
                    write!(out, "\x1b[2J\x1b[H")?;
                    let heading = trf("HwPulse · every {} ms · Ctrl+C to quit", &[&interval]);
                    writeln!(out, "{heading}\n")?;
                }
                print_values(&mut out, &selected, &args.values)?;
                if !styled() {
                    // In a pipe or a file: one block after another.
                    writeln!(out)?;
                }
                out.flush()?;
            }
            _ = interrupt.recv() => break,
            _ = terminate.recv() => break,
            () = tokio::time::sleep(quiet), if !silent => {
                silent = true;
                let waiting = trf(
                    "No data from the daemon for {} s (screen locked?); waiting…",
                    &[&quiet.as_secs()],
                );
                writeln!(io::stderr(), "{waiting}")?;
            }
        }
    }
    // The daemon also drops it when we disconnect; this is just tidy.
    daemon.unsubscribe(subscription).await.ok();
    Ok(())
}

/// How many columns a text takes: its characters, as the padding of
/// `format!` counts them (bytes would misplace accented headers).
fn char_width(text: &str) -> usize {
    text.chars().count()
}

/// The width of each column of a table: the usual one, or more when the
/// translated header needs it.
fn column_widths<const N: usize>(headers: [&str; N], usual: [usize; N]) -> [usize; N] {
    std::array::from_fn(|column| char_width(headers[column]).max(usual[column]))
}

/// Metrics matching any pattern (all of them when there is none), in the
/// daemon's order.
fn select<'a>(metrics: &'a [MetricInfo], patterns: &[String]) -> Vec<&'a MetricInfo> {
    metrics
        .iter()
        .filter(|m| patterns.is_empty() || patterns.iter().any(|p| pattern_matches(p, &m.0)))
        .collect()
}

/// Like [`select`], but a pattern that matches nothing is not dropped in
/// silence: it is reported on `warnings`, with a likely fix (`mem.*` →
/// `memory.*`). When none of them matches, that is the error.
fn select_reporting<'a>(
    metrics: &'a [MetricInfo],
    patterns: &[String],
    warnings: &mut impl Write,
) -> anyhow::Result<Vec<&'a MetricInfo>> {
    let selected = select(metrics, patterns);
    let unmatched: Vec<String> = patterns
        .iter()
        .filter(|p| !metrics.iter().any(|m| pattern_matches(p, &m.0)))
        .map(|p| match suggestion(p, metrics) {
            Some(fix) => trf(
                "no metric matches {}; did you mean {}?",
                &[&format_args!("{p:?}"), &format_args!("{fix:?}")],
            ),
            None => trf(
                "no metric matches {}; `hwpulse list` shows them all",
                &[&format_args!("{p:?}")],
            ),
        })
        .collect();
    if selected.is_empty() && !unmatched.is_empty() {
        bail!("{}", unmatched.join("\n"));
    }
    for text in unmatched {
        writeln!(warnings, "hwpulse: {text}")?;
    }
    Ok(selected)
}

/// A pattern close to `pattern` that does match, if there is an obvious
/// one: the nearest group for its first part (`mem.*` → `memory.*`,
/// `memroy.used` → `memory.used`, `mem` → `memory.*`), or any device or
/// part in between (`gpu.temp` → `gpu.*.temp`).
fn suggestion(pattern: &str, metrics: &[MetricInfo]) -> Option<String> {
    let matches = |candidate: &str| metrics.iter().any(|m| pattern_matches(candidate, &m.0));
    let (first, rest) = pattern.split_once('.').unwrap_or((pattern, ""));
    if first.is_empty() || first.contains('*') {
        return None;
    }
    let mut groups: Vec<&str> = metrics
        .iter()
        .filter_map(|m| m.0.split('.').next())
        .filter(|group| *group != first)
        .collect();
    groups.sort_unstable();
    groups.dedup();
    // A group that starts the same (mem → memory, gpus → gpu) is the
    // closest; otherwise a couple of typos at most.
    let closeness = |group: &str| {
        if group.starts_with(first) || first.starts_with(group) {
            0
        } else {
            edit_distance(first, group)
        }
    };
    let nearest = groups
        .into_iter()
        .map(|group| (closeness(group), group.len(), group))
        .filter(|(distance, ..)| *distance <= 2)
        .min();
    if let Some((_, _, group)) = nearest {
        let fixed = if rest.is_empty() {
            format!("{group}.*")
        } else {
            format!("{group}.{rest}")
        };
        if matches(&fixed) {
            return Some(fixed);
        }
    }
    let (_, last) = rest.rsplit_once('.').unwrap_or(("", rest));
    if !last.is_empty() && !pattern.contains('*') {
        let fixed = format!("{first}.*.{last}");
        if matches(&fixed) {
            return Some(fixed);
        }
    }
    None
}

/// Levenshtein distance: insertions, deletions and substitutions.
fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = if ca == *cb {
                diagonal
            } else {
                1 + diagonal.min(row[j]).min(above)
            };
            diagonal = above;
        }
    }
    row[b.len()]
}

fn print_values(
    out: &mut impl Write,
    selected: &[&MetricInfo],
    values: &HashMap<String, zbus::OwnedVariant>,
) -> io::Result<()> {
    let texts: Vec<String> = selected
        .iter()
        .map(|(id, _, unit, ..)| {
            let unit = Unit::from_wire(unit).unwrap_or(Unit::None);
            match values.get(id).and_then(value_from_variant) {
                Some(Value::Number(n)) => unit.format(n),
                Some(Value::Text(t)) => t.to_string(),
                None => "—".to_owned(),
            }
        })
        .collect();
    // The columns stay in line whatever is listed: a long name or a long
    // text (the model of a memory module) widens its column.
    let label_w = selected.iter().map(|m| char_width(&m.1)).max();
    let label_w = label_w.unwrap_or(0).max(38);
    let text_w = texts.iter().map(|text| char_width(text)).max();
    let text_w = text_w.unwrap_or(0).max(14);
    for ((id, label, ..), text) in selected.iter().zip(&texts) {
        writeln!(out, "{label:<label_w$} {text:>text_w$}   {}", dim(id))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metrics() -> Vec<MetricInfo> {
        [
            "cpu.usage",
            "cpu.package.temp",
            "memory.used",
            "memory.swap.usage",
            "gpu.nvidia0.temp",
            "disk.nvme0n1.read",
        ]
        .iter()
        .map(|id| {
            let info = |s: &str| s.to_owned();
            (info(id), info(""), info("none"), info("cpu"), info("fast"))
        })
        .collect()
    }

    #[test]
    fn suggests_the_nearest_group_or_a_wildcard() {
        let metrics = metrics();
        let suggest = |p: &str| suggestion(p, &metrics);
        assert_eq!(suggest("mem.*").as_deref(), Some("memory.*"));
        assert_eq!(suggest("mem").as_deref(), Some("memory.*"));
        assert_eq!(suggest("memroy.used").as_deref(), Some("memory.used"));
        assert_eq!(suggest("gpus.*.temp").as_deref(), Some("gpu.*.temp"));
        assert_eq!(suggest("gpu.temp").as_deref(), Some("gpu.*.temp"));
        // Nothing obvious: no guess.
        assert_eq!(suggest("cpu.package.temperature"), None);
        assert_eq!(suggest("sensors.*"), None);
        assert_eq!(suggest("*.nothing"), None);
    }

    #[test]
    fn columns_grow_for_longer_translated_headers() {
        // English headers keep the usual widths.
        assert_eq!(column_widths(["ID", "ON"], [20, 4]), [20, 4]);
        // Counted in characters, not bytes: "MÉTRICAS" is 8 wide, not 9.
        assert_eq!(column_widths(["MÉTRICAS", "ACTIVA"], [7, 4]), [8, 6]);
        assert_eq!(column_widths(["MÁX. (µs)"], [10]), [10]);
    }

    #[test]
    fn edit_distances() {
        assert_eq!(edit_distance("memroy", "memory"), 2);
        assert_eq!(edit_distance("dsk", "disk"), 1);
        assert_eq!(edit_distance("", "gpu"), 3);
        assert_eq!(edit_distance("cpu", "cpu"), 0);
    }

    #[test]
    fn unmatched_patterns_are_reported_not_dropped() {
        let metrics = metrics();
        let patterns = |list: &[&str]| list.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>();
        let mut warnings = Vec::new();
        let selected =
            select_reporting(&metrics, &patterns(&["cpu.usage", "mem.*"]), &mut warnings).unwrap();
        assert_eq!(selected.len(), 1);
        assert_eq!(
            String::from_utf8(warnings).unwrap(),
            "hwpulse: no metric matches \"mem.*\"; did you mean \"memory.*\"?\n"
        );
        // Nothing matches: an error, with every pattern in it.
        let error = select_reporting(&metrics, &patterns(&["mem.*", "zz"]), &mut Vec::new())
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("\"memory.*\"") && error.contains("`hwpulse list`"),
            "{error}"
        );
        // No patterns: everything, without a word.
        let mut warnings = Vec::new();
        assert_eq!(
            select_reporting(&metrics, &[], &mut warnings)
                .unwrap()
                .len(),
            metrics.len()
        );
        assert_eq!(warnings, b"");
    }
}
