// SPDX-License-Identifier: GPL-3.0-or-later

//! Preferences: the app's own settings (`GSettings` schema `io.github.NoeOnDev.HwPulse`)
//! and the daemon's (alert rules and battery saver, over D-Bus).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};
use hwpulse_core::Unit;
use hwpulse_i18n::{mark, tr, trc, trf};
use hwpulse_proto::AlertRuleInfo;

use crate::client::Client;
use crate::page::power_title;

const SCHEMA_ID: &str = "io.github.NoeOnDev.HwPulse";

/// Refresh intervals offered, in milliseconds, with their labels. Each is
/// a whole message, so a language writes its number in its own way.
const INTERVALS: [(u32, &str); 3] = [
    (500, mark("Every 0.5 s")),
    (1000, mark("Every 1 s")),
    (2000, mark("Every 2 s")),
];

/// A threshold is saved this long after the last change, so dragging the
/// value does not write the daemon's file at every step.
const SAVE_DELAY: Duration = Duration::from_millis(600);

/// The app's settings. Without the installed schema (`cargo run` before
/// `scripts/dev-install.sh`) the defaults apply and changes last until the
/// app closes.
#[derive(Debug, Clone)]
pub(crate) struct AppSettings {
    settings: Option<gio::Settings>,
    fallback: Rc<RefCell<u32>>,
}

impl AppSettings {
    pub(crate) fn load() -> Self {
        let settings = gio::SettingsSchemaSource::default()
            .and_then(|source| source.lookup(SCHEMA_ID, true))
            .map(|schema| gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None));
        if settings.is_none() {
            glib::g_warning!(
                "hwpulse",
                "schema {SCHEMA_ID} not installed; settings are not saved"
            );
        }
        Self {
            settings,
            fallback: Rc::new(RefCell::new(INTERVALS[0].0)),
        }
    }

    /// Refresh interval of the visible page, in milliseconds.
    pub(crate) fn interval_ms(&self) -> u32 {
        self.settings
            .as_ref()
            .map_or_else(|| *self.fallback.borrow(), |s| s.uint("refresh-interval"))
    }

    fn set_interval_ms(&self, value: u32, on_change: &dyn Fn()) {
        match &self.settings {
            Some(settings) => {
                if let Err(error) = settings.set_uint("refresh-interval", value) {
                    glib::g_warning!("hwpulse", "cannot save the refresh interval: {error}");
                }
            }
            None => *self.fallback.borrow_mut() = value,
        }
        on_change();
    }
}

/// The seconds of a refresh interval, as the number of a sentence: "0.5",
/// "1", "4".
pub(crate) fn seconds_text(ms: u32) -> String {
    if ms.is_multiple_of(1000) {
        (ms / 1000).to_string()
    } else {
        // The message holds the decimal separator of the language.
        hwpulse_i18n::fill(
            trc("decimal number", "{}.{}"),
            &[&(ms / 1000), &(ms % 1000 / 100)],
        )
    }
}

/// Opens the preferences dialog over `parent`. `on_interval` runs after the
/// refresh interval changes.
pub(crate) fn present(
    parent: &adw::ApplicationWindow,
    client: Client,
    settings: AppSettings,
    on_interval: Rc<dyn Fn()>,
) {
    // The pages arrive after the daemon answers: size the dialog up front.
    let dialog = adw::PreferencesDialog::builder()
        .title(tr("Preferences"))
        .search_enabled(false)
        .content_width(640)
        .content_height(680)
        .build();
    dialog.present(Some(parent));
    glib::spawn_future_local(fill(dialog, client, settings, on_interval));
}

async fn fill(
    dialog: adw::PreferencesDialog,
    client: Client,
    settings: AppSettings,
    on_interval: Rc<dyn Fn()>,
) {
    let power = client.power_state().await.ok();
    dialog.add(&general_page(
        &dialog,
        &client,
        &settings,
        on_interval,
        power,
    ));
    match client.alert_rules().await {
        Ok(rules) => dialog.add(&alerts_page(&dialog, &client, &rules)),
        Err(error) => {
            glib::g_warning!("hwpulse", "cannot read alert rules: {error}");
            dialog.add_toast(adw::Toast::new(tr("Could not read the daemon's alerts")));
        }
    }
}

fn general_page(
    dialog: &adw::PreferencesDialog,
    client: &Client,
    settings: &AppSettings,
    on_interval: Rc<dyn Fn()>,
    power: Option<(bool, bool, bool)>,
) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder()
        .title(tr("General"))
        .icon_name("emblem-system-symbolic")
        .build();

    let app = adw::PreferencesGroup::builder()
        .title(tr("Application"))
        .build();
    let labels: Vec<&str> = INTERVALS.iter().map(|(_, label)| tr(label)).collect();
    let current = settings.interval_ms();
    let interval = adw::ComboRow::builder()
        .title(tr("Update frequency"))
        .subtitle(tr(
            "Of the visible page; reading more often uses a little more power",
        ))
        .model(&gtk::StringList::new(&labels))
        .selected(
            INTERVALS
                .iter()
                .position(|(ms, _)| *ms == current)
                .and_then(|i| u32::try_from(i).ok())
                .unwrap_or(0),
        )
        .build();
    let settings = settings.clone();
    interval.connect_selected_notify(move |row| {
        let index = usize::try_from(row.selected()).unwrap_or(0);
        if let Some((ms, _)) = INTERVALS.get(index) {
            settings.set_interval_ms(*ms, &*on_interval);
        }
    });
    app.add(&interval);
    page.add(&app);

    let energy = adw::PreferencesGroup::builder()
        .title(power_title())
        .build();
    let (on_battery, saver, power_saver) = power.unwrap_or((false, true, false));
    let source = match (on_battery, power_saver) {
        (true, _) => tr("It is running on battery now."),
        (false, true) => tr("The “Power Saver” profile is active now."),
        (false, false) => tr("It is plugged in now."),
    };
    let saver_row = adw::SwitchRow::builder()
        .title(tr("Battery saver"))
        .subtitle(trf(
            "With the laptop unplugged or the GNOME “Power Saver” profile active, HwPulse reads \
             and sends the data half as often. {}",
            &[&source],
        ))
        .active(saver)
        .sensitive(power.is_some())
        .build();
    let client = client.clone();
    let dialog = dialog.downgrade();
    saver_row.connect_active_notify(move |row| {
        let client = client.clone();
        let dialog = dialog.clone();
        let enabled = row.is_active();
        glib::spawn_future_local(async move {
            if let Err(error) = client.set_battery_saver(enabled).await {
                glib::g_warning!("hwpulse", "cannot change the battery saver: {error}");
                if let Some(dialog) = dialog.upgrade() {
                    dialog.add_toast(adw::Toast::new(tr("Could not save the battery saver")));
                }
            }
        });
    });
    energy.add(&saver_row);
    page.add(&energy);
    page
}

fn alerts_page(
    dialog: &adw::PreferencesDialog,
    client: &Client,
    rules: &[AlertRuleInfo],
) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder()
        .title(tr("Alerts"))
        .icon_name("dialog-warning-symbolic")
        .build();
    let group = adw::PreferencesGroup::builder()
        .title(tr("Notifications"))
        .description(tr(
            "HwPulse warns with a notification even when the app is closed. Each alert \
             warns once and does not repeat within 10 minutes.",
        ))
        .build();
    for rule in rules {
        group.add(&rule_row(dialog, client, rule));
    }
    page.add(&group);
    page
}

/// A switch for rules without threshold; an expander with the threshold
/// otherwise.
fn rule_row(dialog: &adw::PreferencesDialog, client: &Client, rule: &AlertRuleInfo) -> gtk::Widget {
    let (id, label, enabled, passive, unit, threshold, _default, min, max) = rule.clone();
    let unit = Unit::from_wire(&unit).unwrap_or(Unit::None);
    let note = if passive {
        tr(
            "Only while the top bar or another window shows the GPU, so that the NVIDIA driver \
             is not loaded all the time",
        )
    } else {
        ""
    };
    let save = Saver {
        client: client.clone(),
        dialog: dialog.downgrade(),
        id,
        pending: Rc::new(RefCell::new(None)),
    };

    if matches!(unit, Unit::None | Unit::Count) {
        let row = adw::SwitchRow::builder()
            .title(label)
            .subtitle(note)
            .active(enabled)
            .build();
        row.connect_active_notify(move |row| save.now(row.is_active(), 0.0));
        return row.upcast();
    }

    let expander = adw::ExpanderRow::builder()
        .title(label)
        .subtitle(note)
        .show_enable_switch(true)
        .enable_expansion(enabled)
        .build();
    let symbol = match unit {
        Unit::Celsius => "°C",
        Unit::Percent => "%",
        _ => "",
    };
    let spin = adw::SpinRow::builder()
        .title(trf("Threshold ({})", &[&symbol]))
        .adjustment(&gtk::Adjustment::new(threshold, min, max, 1.0, 5.0, 0.0))
        .digits(0)
        .build();
    expander.add_row(&spin);

    let spin_value = spin.clone();
    let on_switch = save.clone();
    expander.connect_enable_expansion_notify(move |row| {
        on_switch.now(row.enables_expansion(), spin_value.value());
    });
    let expander_ref = expander.downgrade();
    spin.connect_value_notify(move |spin| {
        let enabled = expander_ref
            .upgrade()
            .is_none_or(|row| row.enables_expansion());
        save.later(enabled, spin.value());
    });
    expander.upcast()
}

/// Sends a rule change to the daemon.
#[derive(Clone)]
struct Saver {
    client: Client,
    dialog: glib::WeakRef<adw::PreferencesDialog>,
    id: String,
    pending: Rc<RefCell<Option<glib::SourceId>>>,
}

impl Saver {
    fn now(&self, enabled: bool, threshold: f64) {
        if let Some(source) = self.pending.borrow_mut().take() {
            source.remove();
        }
        let client = self.client.clone();
        let dialog = self.dialog.clone();
        let id = self.id.clone();
        glib::spawn_future_local(async move {
            if let Err(error) = client.set_alert_rule(&id, enabled, threshold).await {
                glib::g_warning!("hwpulse", "cannot change alert {id}: {error}");
                if let Some(dialog) = dialog.upgrade() {
                    dialog.add_toast(adw::Toast::new(tr("Could not save the change")));
                }
            }
        });
    }

    fn later(&self, enabled: bool, threshold: f64) {
        if let Some(source) = self.pending.borrow_mut().take() {
            source.remove();
        }
        let this = self.clone();
        let source = glib::timeout_add_local_once(SAVE_DELAY, move || {
            this.pending.borrow_mut().take();
            this.now(enabled, threshold);
        });
        *self.pending.borrow_mut() = Some(source);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interval_texts() {
        assert_eq!(seconds_text(500), "0.5");
        assert_eq!(seconds_text(1000), "1");
        assert_eq!(seconds_text(4000), "4");
        assert_eq!(seconds_text(1500), "1.5");
    }
}
