// SPDX-License-Identifier: GPL-3.0-or-later

//! Audio outputs, inputs, volumes and the apps playing or recording, from
//! PipeWire.
//!
//! PipeWire has its own event loop, so this provider runs it on a dedicated
//! thread. Everything is event-driven: PipeWire pushes new nodes, volume
//! changes and default-device changes; nothing is polled.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use hwpulse_core::{Category, Tier, Unit, Value, sanitize_segment};
use hwpulse_i18n::{tr, trf};
use pipewire as pw;
use pw::spa::param::ParamType;
use pw::spa::pod::deserialize::PodDeserializer;
use pw::spa::pod::{Pod, Value as PodValue, ValueArray};
use pw::types::ObjectType;
use tokio::sync::Notify;

use crate::snapshot::{Entry, Publisher, SnapshotProvider};

const RETRY: Duration = Duration::from_secs(10);
/// `SPA_PROP_mute` and `SPA_PROP_channelVolumes` (spa/param/props.h).
const PROP_MUTE: u32 = 65540;
const PROP_CHANNEL_VOLUMES: u32 = 65544;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Output,
    Input,
    Playing,
    Recording,
}

impl Class {
    fn from_media_class(media_class: &str) -> Option<Self> {
        Some(match media_class {
            "Audio/Sink" => Class::Output,
            "Audio/Source" => Class::Input,
            "Stream/Output/Audio" => Class::Playing,
            "Stream/Input/Audio" => Class::Recording,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone)]
struct Node {
    class: Class,
    name: String,
    description: String,
    app: String,
    /// Linear volume of the loudest channel, as PipeWire stores it (cubic).
    volume: Option<f32>,
    mute: bool,
}

#[derive(Debug, Default)]
struct State {
    nodes: BTreeMap<u32, Node>,
    default_output: Option<String>,
    default_input: Option<String>,
}

pub(crate) fn spawn(changes: Arc<Notify>) -> SnapshotProvider {
    let (provider, publisher) = SnapshotProvider::detached("audio", Tier::Event, changes);
    let spawned = std::thread::Builder::new()
        .name("hwpulse-audio".into())
        .spawn(move || {
            pw::init();
            let mut logged = false;
            loop {
                if let Err(error) = run(&publisher) {
                    let what = "PipeWire unavailable; audio metrics disabled for now";
                    crate::log_unavailable(&mut logged, &error, what);
                }
                publisher.unavailable();
                std::thread::sleep(RETRY);
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "cannot start the audio watcher");
    }
    provider
}

/// Connects to PipeWire and runs its loop until the connection fails.
fn run(publisher: &Publisher) -> Result<(), pw::Error> {
    let main_loop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&main_loop, None)?;
    let core = context.connect_rc(None)?;
    let registry = core.get_registry_rc()?;

    let state = Rc::new(RefCell::new(State::default()));
    // Bound proxies and their listeners must stay alive while in use.
    let proxies: Rc<RefCell<HashMap<u32, Box<dyn std::any::Any>>>> = Rc::default();
    let publish: Rc<dyn Fn()> = {
        let state = Rc::clone(&state);
        let publisher = publisher.clone();
        Rc::new(move || publisher.publish(entries(&state.borrow())))
    };

    let main_loop_weak = main_loop.downgrade();
    let initial = Rc::clone(&publish);
    let _core_listener = core
        .add_listener_local()
        .done(move |_, _| initial())
        .error(move |id, _, _, message| {
            tracing::debug!(id, message, "PipeWire error");
            if id == 0
                && let Some(main_loop) = main_loop_weak.upgrade()
            {
                main_loop.quit(); // the connection is gone: reconnect
            }
        })
        .register();

    let registry_weak = registry.downgrade();
    let (state_added, proxies_added, publish_added) =
        (Rc::clone(&state), Rc::clone(&proxies), Rc::clone(&publish));
    let (state_removed, proxies_removed, publish_removed) =
        (Rc::clone(&state), Rc::clone(&proxies), Rc::clone(&publish));
    let _registry_listener = registry
        .add_listener_local()
        .global(move |global| {
            let Some(registry) = registry_weak.upgrade() else {
                return;
            };
            let Some(props) = global.props else { return };
            let shared = Shared {
                state: Rc::clone(&state_added),
                proxies: Rc::clone(&proxies_added),
                publish: Rc::clone(&publish_added),
            };
            match global.type_ {
                ObjectType::Node => watch_node(&registry, global, props, &shared),
                ObjectType::Metadata if props.get("metadata.name") == Some("default") => {
                    watch_defaults(&registry, global, &shared);
                }
                _ => {}
            }
        })
        .global_remove(move |id| {
            proxies_removed.borrow_mut().remove(&id);
            if state_removed.borrow_mut().nodes.remove(&id).is_some() {
                publish_removed();
            }
        })
        .register();

    // The `done` event of this round-trip publishes the initial state.
    core.sync(0)?;
    main_loop.run();
    Err(pw::Error::CreationFailed)
}

/// What the registry callbacks share.
struct Shared {
    state: Rc<RefCell<State>>,
    /// Bound proxies and their listeners, kept alive while the object exists.
    proxies: Rc<RefCell<HashMap<u32, Box<dyn std::any::Any>>>>,
    publish: Rc<dyn Fn()>,
}

type Global<'a> = pw::registry::GlobalObject<&'a pw::spa::utils::dict::DictRef>;

/// Tracks an audio device or stream and its volume.
fn watch_node(
    registry: &pw::registry::RegistryRc,
    global: &Global<'_>,
    props: &pw::spa::utils::dict::DictRef,
    shared: &Shared,
) {
    let Some(class) = props.get("media.class").and_then(Class::from_media_class) else {
        return;
    };
    let name = props.get("node.name").unwrap_or_default().to_owned();
    let description = props
        .get("node.description")
        .or_else(|| props.get("node.nick"))
        .unwrap_or(&name)
        .to_owned();
    let app = props
        .get("application.name")
        .or_else(|| props.get("application.process.binary"))
        .unwrap_or(&description)
        .to_owned();
    let id = global.id;
    let node = Node {
        class,
        name,
        description,
        app,
        volume: None,
        mute: false,
    };
    shared.state.borrow_mut().nodes.insert(id, node);
    let Ok(proxy) = registry.bind::<pw::node::Node, _>(global) else {
        return;
    };
    let (state, publish) = (Rc::clone(&shared.state), Rc::clone(&shared.publish));
    let listener = proxy
        .add_listener_local()
        .param(move |_, _, _, _, pod| {
            let Some(pod) = pod else { return };
            let (volume, mute) = parse_props(pod);
            if let Some(node) = state.borrow_mut().nodes.get_mut(&id) {
                node.volume = volume.or(node.volume);
                node.mute = mute.unwrap_or(node.mute);
            }
            publish();
        })
        .register();
    proxy.subscribe_params(&[ParamType::Props]);
    shared
        .proxies
        .borrow_mut()
        .insert(id, Box::new((proxy, listener)));
    (shared.publish)();
}

/// Tracks the default output and input from the "default" metadata.
fn watch_defaults(registry: &pw::registry::RegistryRc, global: &Global<'_>, shared: &Shared) {
    let Ok(metadata) = registry.bind::<pw::metadata::Metadata, _>(global) else {
        return;
    };
    let (state, publish) = (Rc::clone(&shared.state), Rc::clone(&shared.publish));
    let listener = metadata
        .add_listener_local()
        .property(move |_, key, _, value| {
            let name = value.and_then(default_name);
            match key {
                Some("default.audio.sink") => state.borrow_mut().default_output = name,
                Some("default.audio.source") => state.borrow_mut().default_input = name,
                _ => return 0,
            }
            publish();
            0
        })
        .register();
    shared
        .proxies
        .borrow_mut()
        .insert(global.id, Box::new((metadata, listener)));
}

/// Loudest channel volume and mute flag from a `Props` param.
fn parse_props(pod: &Pod) -> (Option<f32>, Option<bool>) {
    let Ok((_, PodValue::Object(object))) = PodDeserializer::deserialize_any_from(pod.as_bytes())
    else {
        return (None, None);
    };
    let mut volume = None;
    let mut mute = None;
    for property in object.properties {
        match (property.key, property.value) {
            (PROP_CHANNEL_VOLUMES, PodValue::ValueArray(ValueArray::Float(channels))) => {
                volume = channels.into_iter().reduce(f32::max);
            }
            (PROP_MUTE, PodValue::Bool(muted)) => mute = Some(muted),
            _ => {}
        }
    }
    (volume, mute)
}

/// `{"name":"bluez_output.8C_0D.1"}` → `bluez_output.8C_0D.1`.
fn default_name(json: &str) -> Option<String> {
    let after = json.split_once("\"name\"")?.1;
    let start = after.find('"')? + 1;
    let end = start + after[start..].find('"')?;
    Some(after[start..end].to_owned())
}

/// PipeWire stores volumes cubically; people (and `wpctl`) see the cube root.
fn percent(volume: f32) -> f64 {
    f64::from(volume).cbrt() * 100.0
}

fn entries(state: &State) -> Vec<Entry> {
    let a = Category::Audio;
    let mut list = Vec::new();
    let mut nodes: Vec<&Node> = state.nodes.values().collect();
    nodes.sort_by(|x, y| x.description.cmp(&y.description));
    for (class, group, default) in [
        (Class::Output, "output", &state.default_output),
        (Class::Input, "input", &state.default_input),
    ] {
        let mut used: Vec<String> = Vec::new();
        for node in nodes.iter().filter(|n| n.class == class) {
            let mut id = sanitize_segment(&node.name);
            let count = used.iter().filter(|u| **u == id).count();
            used.push(id.clone());
            if count > 0 {
                id = format!("{id}_{}", count + 1);
            }
            let is_default = default.as_deref() == Some(node.name.as_str());
            let label = if is_default {
                trf("{} (default)", &[&node.description])
            } else {
                node.description.clone()
            };
            let value = match node.volume {
                _ if node.mute => Some(Value::Text(tr("Muted").into())),
                Some(volume) => Some(Value::Number(percent(volume))),
                None => None,
            };
            list.push(Entry {
                segments: vec!["audio".into(), group.into(), id],
                label,
                unit: Unit::Percent,
                category: a,
                value,
            });
        }
    }
    for (class, id, label) in [
        (Class::Playing, "playing", tr("Playing now")),
        (Class::Recording, "recording", tr("Using the microphone")),
    ] {
        let mut apps: Vec<&str> = nodes
            .iter()
            .filter(|n| n.class == class)
            .map(|n| n.app.as_str())
            .collect();
        apps.sort_unstable();
        apps.dedup();
        let value = if apps.is_empty() {
            tr("Nothing").to_owned()
        } else {
            apps.join(", ")
        };
        list.push(Entry::text(&["audio", id], label, a, value));
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(
        class: Class,
        name: &str,
        description: &str,
        app: &str,
        volume: Option<f32>,
        mute: bool,
    ) -> Node {
        Node {
            class,
            name: name.into(),
            description: description.into(),
            app: app.into(),
            volume,
            mute,
        }
    }

    fn value(list: &[Entry], id: &str) -> Option<String> {
        list.iter()
            .find(|e| e.segments.join(".") == id)
            .and_then(|e| e.value.as_ref())
            .map(ToString::to_string)
    }

    #[test]
    fn outputs_inputs_and_streams() {
        let state = State {
            nodes: BTreeMap::from([
                (
                    1,
                    node(
                        Class::Output,
                        "bluez_output.8C_0D.1",
                        "Crusher ANC 2",
                        "",
                        Some(0.110_592),
                        false,
                    ),
                ),
                (
                    2,
                    node(
                        Class::Output,
                        "alsa_output.speaker",
                        "Altavoces",
                        "",
                        Some(1.0),
                        true,
                    ),
                ),
                (
                    3,
                    node(
                        Class::Input,
                        "alsa_input.usb_mic",
                        "USB Condenser Microphone",
                        "",
                        Some(1.0),
                        false,
                    ),
                ),
                (
                    4,
                    node(Class::Playing, "brave", "Brave", "Brave", None, false),
                ),
                (
                    5,
                    node(Class::Playing, "brave", "Brave", "Brave", None, false),
                ),
            ]),
            default_output: Some("bluez_output.8C_0D.1".into()),
            default_input: Some("alsa_input.usb_mic".into()),
        };
        let list = entries(&state);
        // 0.110592 = 0.48³ → 48 %.
        let crusher = list
            .iter()
            .find(|e| e.label == "Crusher ANC 2 (default)")
            .unwrap();
        let Some(Value::Number(volume)) = crusher.value else {
            panic!("no volume")
        };
        assert!((volume - 48.0).abs() < 0.01, "{volume}");
        assert_eq!(
            value(&list, "audio.output.alsa_output_speaker").as_deref(),
            Some("Muted")
        );
        assert_eq!(value(&list, "audio.playing").as_deref(), Some("Brave"));
        assert_eq!(value(&list, "audio.recording").as_deref(), Some("Nothing"));
    }

    #[test]
    fn parses_default_metadata() {
        assert_eq!(
            default_name(r#"{ "name": "bluez_output.8C_0D.1" }"#).as_deref(),
            Some("bluez_output.8C_0D.1")
        );
        assert_eq!(default_name("{}"), None);
    }
}
