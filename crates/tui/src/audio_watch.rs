#[cfg(target_os = "linux")]
use std::io::{BufRead, BufReader};
#[cfg(target_os = "linux")]
use std::process::{Command, Stdio};
#[cfg(target_os = "linux")]
use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;

use crate::app::BgEvent;

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct PortInfo {
    name: String,
    description: String,
    port_type: String,
    available: bool,
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct SinkSnapshot {
    name: String,
    description: String,
    running: bool,
    active_port: Option<String>,
    ports: Vec<PortInfo>,
    form_factor: Option<String>,
    icon_name: Option<String>,
    bus: Option<String>,
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioSnapshot {
    pub default_sink: String,
    pub is_headphone: bool,
    pub is_internal_speaker: bool,
    pub all_sink_names: Vec<String>,
}

#[cfg(any(not(target_os = "linux"), test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MpvAudioDevice {
    pub name: String,
    pub description: String,
    pub is_headphone: bool,
}

/// Fallback cross-platform audio device monitor (used on Windows/macOS via mpv's
/// `audio-device-list` property, alongside `PlayerEvent::AudioDeviceLost`).
#[cfg(any(not(target_os = "linux"), test))]
#[derive(Debug, Default)]
pub struct MpvDeviceMonitor {
    prev: Option<Vec<MpvAudioDevice>>,
}

#[cfg(any(not(target_os = "linux"), test))]
impl MpvDeviceMonitor {
    pub fn observe_json(&mut self, json: &str) -> bool {
        let Some(curr) = parse_mpv_audio_devices(json) else {
            return false;
        };
        let should_pause = match self.prev.as_deref() {
            Some(prev) => should_pause_on_mpv_devices_change(prev, &curr),
            None => false,
        };
        self.prev = Some(curr);
        should_pause
    }
}

#[cfg(any(not(target_os = "linux"), test))]
pub fn parse_mpv_audio_devices(json: &str) -> Option<Vec<MpvAudioDevice>> {
    let arr: Vec<serde_json::Value> = serde_json::from_str(json).ok()?;
    let mut out = Vec::new();
    for entry in arr {
        let Some(name) = entry.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        let description = entry
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_owned();
        // Skip generic alias entries like "auto", "wasapi", "coreaudio", "pulse", etc.
        if name == "auto" || !name.contains('/') {
            continue;
        }
        let is_headphone =
            contains_headphone_hint(&description) || contains_headphone_hint(name);
        out.push(MpvAudioDevice {
            name: name.to_owned(),
            description,
            is_headphone,
        });
    }
    Some(out)
}

#[cfg(any(not(target_os = "linux"), test))]
pub fn should_pause_on_mpv_devices_change(
    prev: &[MpvAudioDevice],
    curr: &[MpvAudioDevice],
) -> bool {
    // 1. Any headphone/headset endpoint that was present disappeared.
    let headphone_removed = prev
        .iter()
        .any(|p| p.is_headphone && !curr.iter().any(|c| c.name == p.name));
    if headphone_removed {
        return true;
    }

    // 2. Default (first concrete) endpoint switched from headphones to a non-headphone output.
    if let (Some(p0), Some(c0)) = (prev.first(), curr.first()) {
        if p0.is_headphone && !c0.is_headphone {
            return true;
        }
    }

    false
}

/// Spawn a background watcher that notifies the app whenever earphones/headphones are unplugged
/// or the active audio device disappears.
pub fn spawn(tx: UnboundedSender<BgEvent>) {
    #[cfg(target_os = "linux")]
    {
        let _ = std::thread::Builder::new()
            .name("audio-unplug-watch".into())
            .spawn(move || run_pactl_watcher(tx));
    }
    #[cfg(not(target_os = "linux"))]
    let _ = tx;
}

#[cfg(target_os = "linux")]
fn run_pactl_watcher(tx: UnboundedSender<BgEvent>) {
    let mut prev = read_audio_snapshot();

    loop {
        let mut child = match Command::new("pactl")
            .arg("subscribe")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) => {
                std::thread::sleep(Duration::from_secs(2));
                continue;
            }
        };

        if let Some(stdout) = child.stdout.take() {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                if !is_relevant_subscribe_line(&line) {
                    continue;
                }
                let curr = read_audio_snapshot();
                if should_pause_on_transition(prev.as_ref(), curr.as_ref()) {
                    if tx.send(BgEvent::AudioOutputUnplugged).is_err() {
                        let _ = child.kill();
                        let _ = child.wait();
                        return;
                    }
                }
                prev = curr;
            }
        }

        let _ = child.wait();
        std::thread::sleep(Duration::from_secs(1));
        let curr = read_audio_snapshot();
        if should_pause_on_transition(prev.as_ref(), curr.as_ref()) {
            if tx.send(BgEvent::AudioOutputUnplugged).is_err() {
                return;
            }
        }
        prev = curr;
    }
}

#[cfg(any(target_os = "linux", test))]
fn is_relevant_subscribe_line(line: &str) -> bool {
    // Ignore per-stream `sink-input` events (volume/play/pause) so we only react to device,
    // port, card, or default-server changes.
    line.contains(" on sink ") || line.contains(" on server ") || line.contains(" on card ")
}

#[cfg(target_os = "linux")]
fn read_audio_snapshot() -> Option<AudioSnapshot> {
    let default_sink = Command::new("pactl")
        .arg("get-default-sink")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .filter(|s| !s.is_empty());

    if let Ok(out) = Command::new("pactl").args(["-f", "json", "list", "sinks"]).output() {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            if let Some(snap) = snapshot_from_json(&text, default_sink.as_deref()) {
                return Some(snap);
            }
        }
    }

    let out = Command::new("pactl").args(["list", "sinks"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    snapshot_from_text(&text, default_sink.as_deref())
}

#[cfg(any(target_os = "linux", test))]
pub fn should_pause_on_transition(
    prev: Option<&AudioSnapshot>,
    curr: Option<&AudioSnapshot>,
) -> bool {
    let Some(prev) = prev else {
        return false;
    };
    let Some(curr) = curr else {
        return prev.is_headphone;
    };

    // Wired or wireless headphones switched/dropped to a non-headphone output (e.g. speakers).
    if prev.is_headphone && !curr.is_headphone {
        return true;
    }

    // Removable sink (e.g. USB-C dongle whose port isn't explicitly tagged "Headphones")
    // vanished and audio fell back to built-in speakers.
    let prev_still_exists = curr.all_sink_names.iter().any(|n| n == &prev.default_sink);
    if !prev_still_exists && prev.default_sink != curr.default_sink && curr.is_internal_speaker {
        return true;
    }

    false
}

fn contains_headphone_hint(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    [
        "headphone",
        "headset",
        "earphone",
        "earbud",
        "airpod",
        "buds",
        "hands-free",
        "handsfree",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

#[cfg(any(target_os = "linux", test))]
fn is_speaker_like(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    ["speaker", "lineout", "line-out", "hdmi", "spdif", "tv"]
        .iter()
        .any(|kw| lower.contains(kw))
}

#[cfg(any(target_os = "linux", test))]
fn classify_sink(sink: &SinkSnapshot) -> (bool, bool) {
    if let Some(active) = &sink.active_port {
        if let Some(port) = sink.ports.iter().find(|p| &p.name == active) {
            if !port.available {
                let speaker = is_speaker_like(&port.port_type)
                    || is_speaker_like(&port.name)
                    || is_speaker_like(&port.description);
                return (false, speaker);
            }
            if contains_headphone_hint(&port.port_type)
                || contains_headphone_hint(&port.name)
                || contains_headphone_hint(&port.description)
            {
                return (true, false);
            }
            if is_speaker_like(&port.port_type)
                || is_speaker_like(&port.name)
                || is_speaker_like(&port.description)
            {
                let internal = sink.form_factor.as_deref() == Some("internal")
                    || sink.bus.as_deref() == Some("pci")
                    || port.port_type.eq_ignore_ascii_case("speaker");
                return (false, internal);
            }
        } else if contains_headphone_hint(active) {
            return (true, false);
        } else if is_speaker_like(active) {
            return (false, true);
        }
    }

    if let Some(ff) = sink.form_factor.as_deref() {
        let ff_lower = ff.to_ascii_lowercase();
        if contains_headphone_hint(&ff_lower) {
            return (true, false);
        }
        if matches!(
            ff_lower.as_str(),
            "speaker" | "tv" | "car" | "hifi" | "internal" | "computer"
        ) {
            let internal = matches!(ff_lower.as_str(), "speaker" | "internal" | "computer");
            return (false, internal);
        }
    }

    if sink
        .icon_name
        .as_deref()
        .is_some_and(contains_headphone_hint)
        || contains_headphone_hint(&sink.description)
        || contains_headphone_hint(&sink.name)
    {
        return (true, false);
    }

    if sink.bus.as_deref() == Some("bluetooth") || sink.name.starts_with("bluez_") {
        return (true, false);
    }

    (false, false)
}

#[cfg(any(target_os = "linux", test))]
fn select_snapshot(sinks: Vec<SinkSnapshot>, default_sink: Option<&str>) -> Option<AudioSnapshot> {
    if sinks.is_empty() {
        return None;
    }
    let all_sink_names: Vec<String> = sinks.iter().map(|s| s.name.clone()).collect();
    let chosen = default_sink
        .and_then(|name| sinks.iter().find(|s| s.name == name))
        .or_else(|| sinks.iter().find(|s| s.running))
        .or_else(|| sinks.first())?;
    let (is_headphone, is_internal_speaker) = classify_sink(chosen);
    Some(AudioSnapshot {
        default_sink: chosen.name.clone(),
        is_headphone,
        is_internal_speaker,
        all_sink_names,
    })
}

#[cfg(any(target_os = "linux", test))]
fn snapshot_from_json(json_str: &str, default_sink: Option<&str>) -> Option<AudioSnapshot> {
    let val: serde_json::Value = serde_json::from_str(json_str).ok()?;
    let arr = val.as_array()?;
    let mut sinks = Vec::with_capacity(arr.len());
    for entry in arr {
        let Some(name) = entry.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        let description = entry
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_owned();
        let running = entry
            .get("state")
            .and_then(|v| v.as_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("RUNNING"));
        let active_port = entry
            .get("active_port")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let props = entry.get("properties");
        let prop_str = |key: &str| {
            props
                .and_then(|p| p.get(key))
                .and_then(|v| v.as_str())
                .map(str::to_owned)
        };
        let mut ports = Vec::new();
        if let Some(parr) = entry.get("ports").and_then(|v| v.as_array()) {
            for p in parr {
                let Some(pname) = p.get("name").and_then(|v| v.as_str()) else {
                    continue;
                };
                let pdesc = p
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_owned();
                let ptype = p
                    .get("type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_owned();
                let available = p
                    .get("availability")
                    .and_then(|v| v.as_str())
                    .is_none_or(|a| !a.eq_ignore_ascii_case("not available"));
                ports.push(PortInfo {
                    name: pname.to_owned(),
                    description: pdesc,
                    port_type: ptype,
                    available,
                });
            }
        }
        sinks.push(SinkSnapshot {
            name: name.to_owned(),
            description,
            running,
            active_port,
            ports,
            form_factor: prop_str("device.form_factor"),
            icon_name: prop_str("device.icon_name"),
            bus: prop_str("device.bus"),
        });
    }
    select_snapshot(sinks, default_sink)
}

#[cfg(any(target_os = "linux", test))]
fn snapshot_from_text(text: &str, default_sink: Option<&str>) -> Option<AudioSnapshot> {
    let mut sinks = Vec::new();
    let mut cur: Option<SinkSnapshot> = None;
    let mut in_ports = false;

    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("Sink #") {
            if let Some(s) = cur.take() {
                if !s.name.is_empty() {
                    sinks.push(s);
                }
            }
            cur = Some(SinkSnapshot {
                name: String::new(),
                description: String::new(),
                running: false,
                active_port: None,
                ports: Vec::new(),
                form_factor: None,
                icon_name: None,
                bus: None,
            });
            in_ports = false;
            continue;
        }
        let Some(sink) = cur.as_mut() else {
            continue;
        };

        if let Some(v) = trimmed.strip_prefix("Name:") {
            in_ports = false;
            sink.name = v.trim().to_owned();
        } else if let Some(v) = trimmed.strip_prefix("Description:") {
            in_ports = false;
            sink.description = v.trim().to_owned();
        } else if let Some(v) = trimmed.strip_prefix("State:") {
            in_ports = false;
            sink.running = v.trim().eq_ignore_ascii_case("RUNNING");
        } else if let Some(v) = trimmed.strip_prefix("Active Port:") {
            in_ports = false;
            let ap = v.trim();
            if !ap.is_empty() {
                sink.active_port = Some(ap.to_owned());
            }
        } else if trimmed == "Ports:" {
            in_ports = true;
        } else if trimmed.starts_with("Formats:") || trimmed.starts_with("Properties:") {
            in_ports = false;
        } else if in_ports {
            if let Some((pname, rest)) = trimmed.split_once(':') {
                let rest = rest.trim();
                let desc = rest.split('(').next().unwrap_or(rest).trim().to_owned();
                let port_type = rest
                    .split("type:")
                    .nth(1)
                    .and_then(|s| s.split([',', ')']).next())
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                let available = !rest.to_ascii_lowercase().contains("not available");
                sink.ports.push(PortInfo {
                    name: pname.trim().to_owned(),
                    description: desc,
                    port_type,
                    available,
                });
            }
        } else if let Some((k, v)) = trimmed.split_once('=') {
            let key = k.trim();
            let val = v.trim().trim_matches('"').to_owned();
            match key {
                "device.form_factor" => sink.form_factor = Some(val),
                "device.icon_name" => sink.icon_name = Some(val),
                "device.bus" => sink.bus = Some(val),
                _ => {}
            }
        }
    }
    if let Some(s) = cur {
        if !s.name.is_empty() {
            sinks.push(s);
        }
    }
    select_snapshot(sinks, default_sink)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wired_json(active_port: &str, hp_avail: &str) -> String {
        serde_json::json!([{
            "index": 57,
            "state": "RUNNING",
            "name": "alsa_output.pci-0000_00_1f.3.analog-stereo",
            "description": "Built-in Audio Analog Stereo",
            "properties": {
                "device.form_factor": "internal",
                "device.bus": "pci",
                "device.icon_name": "audio-card-analog"
            },
            "ports": [
                {
                    "name": "analog-output-speaker",
                    "description": "Speakers",
                    "type": "Speaker",
                    "availability": "available"
                },
                {
                    "name": "analog-output-headphones",
                    "description": "Headphones",
                    "type": "Headphones",
                    "availability": hp_avail
                }
            ],
            "active_port": active_port
        }])
        .to_string()
    }

    #[test]
    fn wired_unplug_triggers_pause_but_plugin_does_not() {
        let sink = "alsa_output.pci-0000_00_1f.3.analog-stereo";
        let hp = snapshot_from_json(&wired_json("analog-output-headphones", "available"), Some(sink))
            .unwrap();
        let spk = snapshot_from_json(&wired_json("analog-output-speaker", "not available"), Some(sink))
            .unwrap();

        assert!(hp.is_headphone);
        assert!(!spk.is_headphone);
        assert!(spk.is_internal_speaker);

        // Unplugging headphones -> speakers pauses.
        assert!(should_pause_on_transition(Some(&hp), Some(&spk)));
        // Plugging in speakers -> headphones does NOT pause.
        assert!(!should_pause_on_transition(Some(&spk), Some(&hp)));
    }

    #[test]
    fn bluetooth_disconnect_triggers_pause() {
        let bt_json = serde_json::json!([
            {
                "state": "IDLE",
                "name": "alsa_output.pci-0000_00_1f.3.analog-stereo",
                "description": "Built-in Audio Analog Stereo",
                "properties": { "device.form_factor": "internal", "device.bus": "pci" },
                "ports": [{ "name": "analog-output-speaker", "description": "Speakers", "type": "Speaker", "availability": "available" }],
                "active_port": "analog-output-speaker"
            },
            {
                "state": "RUNNING",
                "name": "bluez_output.AA_BB_CC.1",
                "description": "WH-1000XM5",
                "properties": { "device.form_factor": "headphone", "device.bus": "bluetooth" },
                "ports": [{ "name": "headphone-output", "description": "Headphones", "type": "Headphones", "availability": "available" }],
                "active_port": "headphone-output"
            }
        ])
        .to_string();

        let prev = snapshot_from_json(&bt_json, Some("bluez_output.AA_BB_CC.1")).unwrap();
        let curr = snapshot_from_json(
            &wired_json("analog-output-speaker", "not available"),
            Some("alsa_output.pci-0000_00_1f.3.analog-stereo"),
        )
        .unwrap();

        assert!(prev.is_headphone);
        assert!(should_pause_on_transition(Some(&prev), Some(&curr)));
    }

    #[test]
    fn usb_dongle_removal_without_headphone_port_still_pauses() {
        let usb_json = serde_json::json!([
            {
                "state": "IDLE",
                "name": "alsa_output.pci-0000_00_1f.3.analog-stereo",
                "description": "Built-in Audio Analog Stereo",
                "properties": { "device.form_factor": "internal", "device.bus": "pci" },
                "ports": [{ "name": "analog-output-speaker", "description": "Speakers", "type": "Speaker", "availability": "available" }],
                "active_port": "analog-output-speaker"
            },
            {
                "state": "RUNNING",
                "name": "alsa_output.usb-Apple_USB-C_Audio-00.analog-stereo",
                "description": "USB-C Audio Adapter",
                "properties": { "device.bus": "usb" },
                "ports": [{ "name": "analog-output", "description": "Analog Output", "type": "Analog", "availability": "available" }],
                "active_port": "analog-output"
            }
        ])
        .to_string();

        let prev = snapshot_from_json(
            &usb_json,
            Some("alsa_output.usb-Apple_USB-C_Audio-00.analog-stereo"),
        )
        .unwrap();
        let curr = snapshot_from_json(
            &wired_json("analog-output-speaker", "not available"),
            Some("alsa_output.pci-0000_00_1f.3.analog-stereo"),
        )
        .unwrap();

        assert!(should_pause_on_transition(Some(&prev), Some(&curr)));
    }

    #[test]
    fn plain_text_pactl_fallback_parses_ports() {
        let txt = "\
Sink #57
\tState: RUNNING
\tName: alsa_output.pci-0000_00_1f.3.analog-stereo
\tDescription: Built-in Audio Analog Stereo
\tProperties:
\t\tdevice.form_factor = \"internal\"
\t\tdevice.bus = \"pci\"
\tPorts:
\t\tanalog-output-speaker: Speakers (type: Speaker, priority: 10000, availability group: Legacy 3, not available)
\t\tanalog-output-headphones: Headphones (type: Headphones, priority: 9900, availability group: Legacy 4, available)
\tActive Port: analog-output-headphones
\tFormats:
\t\tpcm
";
        let snap = snapshot_from_text(txt, Some("alsa_output.pci-0000_00_1f.3.analog-stereo")).unwrap();
        assert!(snap.is_headphone);
        assert!(!snap.is_internal_speaker);
    }

    #[test]
    fn subscribe_filter_ignores_sink_input_noise() {
        assert!(is_relevant_subscribe_line("Event 'change' on sink #57"));
        assert!(is_relevant_subscribe_line("Event 'remove' on sink #58"));
        assert!(is_relevant_subscribe_line("Event 'change' on server #0"));
        assert!(is_relevant_subscribe_line("Event 'change' on card #47"));
        assert!(!is_relevant_subscribe_line("Event 'change' on sink-input #123"));
    }

    #[test]
    fn mpv_device_monitor_detects_windows_and_macos_unplug() {
        let mut mon = MpvDeviceMonitor::default();
        let with_hp = serde_json::json!([
            {"name": "auto", "description": "Autoselect device"},
            {"name": "wasapi", "description": "Default (wasapi)"},
            {"name": "wasapi/{111}", "description": "Headphones (Realtek(R) Audio)"},
            {"name": "wasapi/{222}", "description": "Speakers (Realtek(R) Audio)"}
        ])
        .to_string();
        let without_hp = serde_json::json!([
            {"name": "auto", "description": "Autoselect device"},
            {"name": "wasapi", "description": "Default (wasapi)"},
            {"name": "wasapi/{222}", "description": "Speakers (Realtek(R) Audio)"}
        ])
        .to_string();

        // Initial snapshot never pauses.
        assert!(!mon.observe_json(&with_hp));
        // Unplugging headphones pauses.
        assert!(mon.observe_json(&without_hp));
        // Plugging back in does NOT pause.
        assert!(!mon.observe_json(&with_hp));
    }
}
