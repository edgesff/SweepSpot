//! Device discovery and stream-format selection.

use crate::AudioError;
use cpal::traits::{DeviceTrait, HostTrait};

/// Id of the simulated demo device (the demo microphone, and the stereo demo speakers).
pub const DEMO_ID: &str = "demo:simulated";
/// Id of the simulated stereo 2.1 demo speakers (2-channel output with shared hardware-crossed sub).
pub const DEMO_STEREO_SUB_ID: &str = "demo:simulated-2.1-shared";
/// Id of the 5.1 demo speakers (front L/R, centre, subwoofer, two surrounds).
pub const DEMO_SURROUND_ID: &str = "demo:simulated-5.1";
pub(crate) const DEMO_RATE: u32 = 48_000;
pub(crate) const DEMO_CHANNELS: u16 = 2;
pub(crate) const DEMO_SURROUND_CHANNELS: u16 = 6;

/// Whether `id` names one of the simulated demo devices.
pub fn is_demo_id(id: &str) -> bool {
    id.starts_with("demo:")
}

/// Channel count of a demo output device.
pub(crate) fn demo_channels(id: &str) -> u16 {
    if id == DEMO_SURROUND_ID {
        DEMO_SURROUND_CHANNELS
    } else {
        DEMO_CHANNELS
    }
}

/// A device as shown in the UI. `id` is a stable cpal `DeviceId` string ("host:device"),
/// suitable for saving in settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub channels: u16,
    pub sample_rate: u32,
    pub is_default: bool,
}

impl DeviceInfo {
    pub fn is_demo(&self) -> bool {
        is_demo_id(&self.id)
    }

    /// Label for a device picker, e.g. `"Umik-1 Gain: 18dB · 1 ch · 48 kHz"`.
    pub fn display_name(&self) -> String {
        if self.is_demo() {
            return self.name.clone();
        }
        let rate = if self.sample_rate.is_multiple_of(1000) {
            format!("{} kHz", self.sample_rate / 1000)
        } else {
            format!("{:.1} kHz", self.sample_rate as f64 / 1000.0)
        };
        let default = if self.is_default { " (default)" } else { "" };
        format!("{}{default} · {} ch · {rate}", self.name, self.channels)
    }
}

/// The audio host to use: the platform default (WASAPI, CoreAudio, PulseAudio/PipeWire or
/// ALSA), overridable with the `SPH_AUDIO_HOST` environment variable (e.g. `alsa`).
pub(crate) fn host() -> cpal::Host {
    if let Ok(wanted) = std::env::var("SPH_AUDIO_HOST") {
        for id in cpal::available_hosts() {
            if id.name().eq_ignore_ascii_case(wanted.trim()) {
                if let Ok(h) = cpal::host_from_id(id) {
                    return h;
                }
            }
        }
    }
    cpal::default_host()
}

/// List input (`input = true`) or output devices. The default device comes first and the
/// demo device last.
pub fn list_devices(input: bool) -> Vec<DeviceInfo> {
    let host = host();
    let default_id = if input { host.default_input_device() } else { host.default_output_device() }
        .and_then(|d| d.id().ok())
        .map(|id| id.to_string());
    let mut out = Vec::new();
    let devices = if input { host.input_devices() } else { host.output_devices() };
    if let Ok(devices) = devices {
        for d in devices {
            let Ok(id) = d.id() else { continue };
            let id = id.to_string();
            // PulseAudio/PipeWire expose a ".monitor" source for every output: never a mic.
            if input && id.ends_with(".monitor") {
                continue;
            }
            let cfg = if input { d.default_input_config() } else { d.default_output_config() };
            let Ok(cfg) = cfg else { continue };
            let name = d.description().map(|x| x.name().to_string()).unwrap_or_else(|_| id.clone());
            out.push(DeviceInfo {
                is_default: default_id.as_deref() == Some(id.as_str()),
                id,
                name,
                channels: cfg.channels(),
                sample_rate: cfg.sample_rate(),
            });
        }
    }
    out.sort_by_key(|d| !d.is_default);
    out.push(DeviceInfo {
        id: DEMO_ID.to_string(),
        name: if input { "Demo microphone (simulated room)" } else { "Demo speakers (simulated stereo)" }.to_string(),
        channels: if input { 1 } else { DEMO_CHANNELS },
        sample_rate: DEMO_RATE,
        is_default: false,
    });
    if !input {
        out.push(DeviceInfo {
            id: DEMO_STEREO_SUB_ID.to_string(),
            name: "Demo speakers (simulated 2.1, shared stereo sub)".to_string(),
            channels: DEMO_CHANNELS,
            sample_rate: DEMO_RATE,
            is_default: false,
        });
        out.push(DeviceInfo {
            id: DEMO_SURROUND_ID.to_string(),
            name: "Demo speakers (simulated 5.1 with subwoofer)".to_string(),
            channels: DEMO_SURROUND_CHANNELS,
            sample_rate: DEMO_RATE,
            is_default: false,
        });
    }
    out
}

/// Index of the most likely measurement microphone: a miniDSP UMIK if present, otherwise
/// the system default input.
pub fn suggest_microphone(list: &[DeviceInfo]) -> Option<usize> {
    let is_umik = |d: &DeviceInfo| {
        let s = format!("{} {}", d.name, d.id).to_ascii_lowercase();
        s.contains("umik") || s.contains("u18db") || s.contains("minidsp")
    };
    list.iter()
        .position(is_umik)
        .or_else(|| list.iter().position(|d| d.is_default))
        .or_else(|| list.iter().position(|d| !d.is_demo()))
        .or(if list.is_empty() { None } else { Some(0) })
}

/// Resolve a saved device id to a device.
pub fn find_device(id: &str) -> Result<cpal::Device, AudioError> {
    let did: cpal::DeviceId = id.parse().map_err(|_| AudioError::DeviceNotFound(id.to_string()))?;
    let host = cpal::host_from_id(did.host())?;
    host.device_by_id(&did).ok_or_else(|| AudioError::DeviceNotFound(id.to_string()))
}

/// The format a measurement will use on an output device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputFormat {
    pub sample_rate: u32,
    pub channels: u16,
}

pub fn output_format(id: &str) -> Result<OutputFormat, AudioError> {
    if is_demo_id(id) {
        return Ok(OutputFormat { sample_rate: DEMO_RATE, channels: demo_channels(id) });
    }
    let dev = find_device(id)?;
    let cfg = choose_output_config(&dev)?;
    Ok(OutputFormat { sample_rate: cfg.sample_rate(), channels: cfg.channels() })
}

/// Prefer the device's default (shared-mode) format; if that is not 44.1/48 kHz, try 48 kHz
/// with the same channel count and sample format (keeps FFT sizes and CPU reasonable).
pub(crate) fn choose_output_config(dev: &cpal::Device) -> Result<cpal::SupportedStreamConfig, AudioError> {
    let def = dev.default_output_config()?;
    if matches!(def.sample_rate(), 44_100 | 48_000) {
        return Ok(def);
    }
    if let Ok(ranges) = dev.supported_output_configs() {
        for r in ranges {
            if r.channels() == def.channels() && r.sample_format() == def.sample_format() {
                if let Some(c) = r.try_with_sample_rate(48_000) {
                    return Ok(c);
                }
            }
        }
    }
    Ok(def)
}

/// Prefer the output's rate (no resampling needed), otherwise the device default.
pub(crate) fn choose_input_config(
    dev: &cpal::Device,
    preferred_rate: u32,
) -> Result<cpal::SupportedStreamConfig, AudioError> {
    let def = dev.default_input_config()?;
    if def.sample_rate() == preferred_rate {
        return Ok(def);
    }
    if let Ok(ranges) = dev.supported_input_configs() {
        for r in ranges {
            if r.channels() == def.channels() && r.sample_format() == def.sample_format() {
                if let Some(c) = r.try_with_sample_rate(preferred_rate) {
                    return Ok(c);
                }
            }
        }
    }
    Ok(def)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(id: &str, name: &str, default: bool) -> DeviceInfo {
        DeviceInfo { id: id.into(), name: name.into(), channels: 1, sample_rate: 48_000, is_default: default }
    }

    #[test]
    fn prefers_umik() {
        let list = vec![
            dev("wasapi:a", "Microphone Array", true),
            dev("wasapi:b", "Microphone (Umik-1  Gain: 18dB)", false),
            dev(DEMO_ID, "Demo", false),
        ];
        assert_eq!(suggest_microphone(&list), Some(1));
        assert_eq!(suggest_microphone(&list[..1]), Some(0));
        assert_eq!(suggest_microphone(&list[2..]), Some(0));
        assert_eq!(suggest_microphone(&[]), None);
    }

    #[test]
    fn display_names() {
        let d = dev("x:y", "Umik-1", true);
        assert_eq!(d.display_name(), "Umik-1 (default) · 1 ch · 48 kHz");
    }
}
