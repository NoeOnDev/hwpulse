// SPDX-License-Identifier: GPL-3.0-or-later

//! "Configure peripherals": change the settings of Logitech devices (DPI,
//! report rate, wheel, Fn keys). The daemon writes each change to the
//! device and confirms it by reading it back (ADR 0011).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;
use hwpulse_i18n::{tr, translations, trnf};
use hwpulse_proto::PeripheralSettingInfo;

use crate::client::Client;

/// A number is sent this long after the last change, so holding "+" does
/// not send every step to the device.
const SEND_DELAY: Duration = Duration::from_millis(600);

/// The group listing the devices with changeable settings, or `None`.
pub(crate) fn group(
    client: &Client,
    settings: &[PeripheralSettingInfo],
) -> Option<adw::PreferencesGroup> {
    let mut devices: Vec<(String, String, u64)> = Vec::new();
    for (device, name, ..) in settings {
        match devices.iter_mut().find(|(d, ..)| d == device) {
            Some((.., count)) => *count += 1,
            None => devices.push((device.clone(), name.clone(), 1)),
        }
    }
    if devices.is_empty() {
        return None;
    }
    let group = adw::PreferencesGroup::builder()
        .title(tr("Configure peripherals"))
        // Why a mouse seen below (its last battery level) may be missing
        // here: it is only asked for its settings while it is awake.
        .description(tr(
            "Changes are saved in the device itself. A device that is off or asleep is \
             listed here once it wakes up.",
        ))
        .build();
    for (device, name, count) in devices {
        let button = gtk::Button::builder()
            .label(tr("Configure…"))
            .valign(gtk::Align::Center)
            .build();
        let row = adw::ActionRow::builder()
            .title(name.as_str())
            .use_markup(false)
            .subtitle(trnf("{} setting", "{} settings", count, &[&count]))
            .activatable_widget(&button)
            .build();
        row.add_suffix(&button);
        let client = client.clone();
        button.connect_clicked(move |button| {
            let dialog = adw::PreferencesDialog::builder()
                .title(name.as_str())
                .search_enabled(false)
                .content_width(560)
                // The rows arrive after the daemon answers: size it up front.
                .content_height(560)
                .build();
            dialog.present(Some(button));
            glib::spawn_future_local(fill(dialog, client.clone(), device.clone()));
        });
        group.add(&row);
    }
    Some(group)
}

/// (Re)builds the dialog's page from the daemon's current list.
async fn fill(dialog: adw::PreferencesDialog, client: Client, device: String) {
    let settings = match client.peripheral_settings().await {
        Ok(settings) => settings,
        Err(error) => {
            glib::g_warning!("hwpulse", "cannot read peripheral settings: {error}");
            dialog.add_toast(adw::Toast::new(tr("Could not read the settings")));
            return;
        }
    };
    let page = adw::PreferencesPage::new();
    let group = adw::PreferencesGroup::new();
    for setting in settings.into_iter().filter(|s| s.0 == device) {
        group.add(&row(&dialog, &client, setting));
    }
    page.add(&group);
    // Replace the previous page, if any: locks may have changed (turning
    // onboard profiles off unlocks the report rate).
    if let Some(old) = dialog.visible_page() {
        dialog.remove(&old);
    }
    dialog.add(&page);
}

/// One editable row; a locked setting is shown but insensitive.
fn row(
    dialog: &adw::PreferencesDialog,
    client: &Client,
    setting: PeripheralSettingInfo,
) -> gtk::Widget {
    let (device, _, key, label, kind, value, min, max, step, choices, locked, note) = setting;
    let subtitle = if locked.is_empty() {
        note
    } else {
        locked.clone()
    };
    let send = Sender {
        dialog: dialog.downgrade(),
        client: client.clone(),
        device,
        key,
        pending: Rc::new(RefCell::new(None)),
    };
    let widget: gtk::Widget = match kind.as_str() {
        "number" => {
            let row = adw::SpinRow::builder()
                .title(label)
                .subtitle(subtitle)
                .adjustment(&gtk::Adjustment::new(
                    value.parse().unwrap_or(min),
                    min,
                    max,
                    step,
                    step * 10.0,
                    0.0,
                ))
                .digits(0)
                .build();
            row.connect_value_notify(move |row| send.later(format!("{}", row.value().round())));
            row.upcast()
        }
        "choice" => {
            let labels: Vec<&str> = choices.iter().map(String::as_str).collect();
            let row = adw::ComboRow::builder()
                .title(label)
                .subtitle(subtitle)
                .model(&gtk::StringList::new(&labels))
                .selected(
                    choices
                        .iter()
                        .position(|c| *c == value)
                        .and_then(|i| u32::try_from(i).ok())
                        .unwrap_or(0),
                )
                .build();
            row.connect_selected_notify(move |row| {
                let index = usize::try_from(row.selected()).unwrap_or(usize::MAX);
                if let Some(choice) = choices.get(index) {
                    send.now(choice.clone());
                }
            });
            row.upcast()
        }
        _ => {
            let row = adw::SwitchRow::builder()
                .title(label)
                .subtitle(subtitle)
                .active(value == "true")
                .build();
            row.connect_active_notify(move |row| send.now(row.is_active().to_string()));
            row.upcast()
        }
    };
    widget.set_sensitive(locked.is_empty());
    widget
}

/// Whether the daemon refused a change because the onboard profiles lock
/// the setting. That error is the reason it shows on a locked row, a text
/// in its language and with no code: its words are looked for in every
/// language.
fn is_locked_by_profiles(error: &str) -> bool {
    translations("onboard profiles").any(|text| error.contains(text))
}

/// Sends one setting to the daemon and refreshes the dialog afterwards.
#[derive(Clone)]
struct Sender {
    dialog: glib::WeakRef<adw::PreferencesDialog>,
    client: Client,
    device: String,
    key: String,
    pending: Rc<RefCell<Option<glib::SourceId>>>,
}

impl Sender {
    fn now(&self, value: String) {
        if let Some(source) = self.pending.borrow_mut().take() {
            source.remove();
        }
        let this = self.clone();
        glib::spawn_future_local(async move {
            let result = this
                .client
                .set_peripheral_setting(&this.device, &this.key, &value)
                .await;
            let Some(dialog) = this.dialog.upgrade() else {
                return;
            };
            match result {
                Ok(()) => dialog.add_toast(adw::Toast::new(tr("Saved in the device"))),
                Err(error) => {
                    let text = error.to_string();
                    glib::g_warning!("hwpulse", "setting not changed: {text}");
                    dialog.add_toast(adw::Toast::new(if text.contains("did not answer") {
                        tr("The device did not answer: move it or press a key and try again")
                    } else if is_locked_by_profiles(&text) {
                        tr("Turn off the onboard profiles first")
                    } else {
                        tr("The device did not accept the change")
                    }));
                }
            }
            // Show what the device really has now (and new locks).
            fill(dialog, this.client.clone(), this.device.clone()).await;
        });
    }

    fn later(&self, value: String) {
        if let Some(source) = self.pending.borrow_mut().take() {
            source.remove();
        }
        let this = self.clone();
        let source = glib::timeout_add_local_once(SEND_DELAY, move || {
            this.pending.borrow_mut().take();
            this.now(value);
        });
        *self.pending.borrow_mut() = Some(source);
    }
}
