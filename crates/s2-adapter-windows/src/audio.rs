use crate::win32_util::{from_pwstr, to_wide};
use crate::{HOST_LABEL, elapsed_ms};
use s2_engine::{AudioCaptureInfo, RawAudioChunk, S2Error};
use s2_spec::{
    AudioChannelLayout, AudioDeviceRecord, AudioDirection, NamespaceAccess, NamespaceKind,
    NamespacePath, NamespaceReadReport, NamespaceReceipt, NamespaceSensitivity, NamespaceValue,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_E_ENDPOINT_CREATE_FAILED,
    AUDCLNT_E_RESOURCES_INVALIDATED, AUDCLNT_E_SERVICE_NOT_RUNNING, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_LOOPBACK, DEVICE_STATE_ACTIVE, EDataFlow, ERole, IAudioCaptureClient,
    IAudioClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX,
    WAVEFORMATEXTENSIBLE, eCapture, eCommunications, eConsole, eMultimedia, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, STGM_READ,
};
use windows::core::Interface;
use windows::core::{GUID, HRESULT, IUnknown, PCWSTR};

pub(crate) mod capture;
pub(crate) mod wave;
pub(crate) use capture::start_audio_capture;
use wave::*;

pub const AUDIO_BACKEND: &str = "windows/wasapi";

/// Parses a scalar volume token (`0.0..=1.0`) or percentage (`0%..=100%`) into `0.0..=1.0`.
pub(crate) fn parse_volume_level(ns: &str, raw: &str) -> Result<f64, S2Error> {
    let trimmed = raw.trim();
    let val = if let Some(pct_str) = trimmed.strip_suffix('%') {
        let pct: f64 = pct_str.trim().parse().map_err(|_| S2Error::Query {
            domain: ns.to_owned(),
            message: format!("invalid percentage `{raw}` for `{ns}`"),
            hint: "Expected a float in `0.0..=1.0` (e.g. `0.5`) or percentage (`50%`).".into(),
        })?;
        if !pct.is_finite() || !(0.0..=100.0).contains(&pct) {
            return Err(S2Error::Query {
                domain: ns.to_owned(),
                message: format!("percentage `{raw}` out of range for `{ns}`"),
                hint: "Expected a percentage between `0%` and `100%`.".into(),
            });
        }
        pct / 100.0
    } else {
        let f: f64 = trimmed.parse().map_err(|_| S2Error::Query {
            domain: ns.to_owned(),
            message: format!("invalid float `{raw}` for `{ns}`"),
            hint: "Expected a float in `0.0..=1.0` (e.g. `0.5`) or percentage (`50%`).".into(),
        })?;
        if !f.is_finite() || !(0.0..=1.0).contains(&f) {
            return Err(S2Error::Query {
                domain: ns.to_owned(),
                message: format!("value `{raw}` out of range for `{ns}`"),
                hint: "Expected a float in `0.0..=1.0` (e.g. `0.0`, `0.5`, `1.0`) or `0%..=100%`."
                    .into(),
            });
        }
        f
    };
    Ok((val * 1000.0).round() / 1000.0)
}

/// Parses a mute boolean token (`true|false|on|off|1|0|yes|no|toggle`).
pub(crate) fn parse_mute_token(ns: &str, raw: &str, current: bool) -> Result<bool, S2Error> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        "toggle" => Ok(!current),
        _ => Err(S2Error::Query {
            domain: ns.to_owned(),
            message: format!("invalid mute value `{raw}` for `{ns}`"),
            hint: "Expected `true`, `false`, `on`, `off`, or `toggle`.".into(),
        }),
    }
}

/// Converts an OS audio device friendly name into a clean, deterministic, shell-safe ASCII slug.
pub(crate) fn slugify_device_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut prev_dash = true;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "audio-device".into()
    } else {
        out
    }
}

/// Assigns deterministic deduplicated slugs (`foo`, `foo-2`, `foo-3`, ...) across a sequence of names.
pub(crate) fn deduplicate_slugs<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut base_counts: HashMap<String, usize> = HashMap::new();
    let mut used: HashSet<String> = HashSet::new();
    let mut out = Vec::new();

    for name in names {
        let base = slugify_device_name(name);
        let count = base_counts.entry(base.clone()).or_insert(0);
        *count += 1;

        let mut candidate = if *count == 1 {
            base.clone()
        } else {
            format!("{base}-{count}")
        };
        while !used.insert(candidate.clone()) {
            *count += 1;
            candidate = format!("{base}-{count}");
        }
        out.push(candidate);
    }
    out
}

/// CLSID_CPolicyConfigClient `{870af99c-171d-4f9e-af0d-e63df40c2bc9}`
const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
/// IID_IPolicyConfig `{f8679f50-850a-41cf-9c72-430f290290c8}`
const IID_POLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);

/// Minimal COM vtable for Windows `IPolicyConfig` exposing `SetDefaultEndpoint` at slot 13.
#[repr(C)]
struct IPolicyConfigVtbl {
    _query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    _add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    // Slots 3..=12: GetMixFormat, GetDeviceFormat, ResetDeviceFormat, SetDeviceFormat,
    // GetProcessingPeriod, SetProcessingPeriod, GetShareMode, SetShareMode,
    // GetPropertyValue, SetPropertyValue.
    _reserved: [*const c_void; 10],
    // Slot 13: SetDefaultEndpoint(PCWSTR wszDeviceId, ERole eRole) -> HRESULT
    set_default_endpoint: unsafe extern "system" fn(*mut c_void, PCWSTR, ERole) -> HRESULT,
}

struct OwnedPolicyConfig(*mut *const IPolicyConfigVtbl);

impl Drop for OwnedPolicyConfig {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is a valid COM interface pointer obtained from `QueryInterface`.
            unsafe {
                let vtbl = &**self.0;
                (vtbl.release)(self.0.cast());
            }
        }
    }
}

/// RAII COM thread initialization guard handling `RPC_E_CHANGED_MODE` safely.
struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init() -> Result<Self, S2Error> {
        // SAFETY: Calling `CoInitializeEx` on the current thread is always safe.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            // Thread already initialized COM in STA mode; reuse it without uninitializing.
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(S2Error::Adapter(format!(
                "CoInitializeEx failed with HRESULT 0x{:08x}",
                hr.0 as u32
            )))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: Matched 1-to-1 with a successful `CoInitializeEx` on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

fn create_enumerator() -> Result<IMMDeviceEnumerator, S2Error> {
    // SAFETY: COM is initialized on the calling thread via `ComGuard`.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
        .map_err(|e| S2Error::Adapter(format!("CoCreateInstance(MMDeviceEnumerator): {e}")))
}

fn read_device_id(dev: &IMMDevice) -> Result<String, S2Error> {
    // SAFETY: `GetId` allocates a CoTaskMem UTF-16 string; we copy and free it immediately.
    unsafe {
        let pwstr = dev
            .GetId()
            .map_err(|e| S2Error::Adapter(format!("IMMDevice::GetId failed: {e}")))?;
        let id = from_pwstr(pwstr);
        CoTaskMemFree(Some(pwstr.0.cast()));
        Ok(id)
    }
}

fn read_device_friendly_name(dev: &IMMDevice) -> Option<String> {
    // SAFETY: `OpenPropertyStore` and `GetValue` are standard COM calls; `PROPVARIANT` clears on drop.
    unsafe {
        let store = dev.OpenPropertyStore(STGM_READ).ok()?;
        let prop = store.GetValue(&PKEY_Device_FriendlyName).ok()?;
        let s = prop.to_string();
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    }
}

fn read_endpoint_volume_and_mute(dev: &IMMDevice) -> (f64, bool) {
    // SAFETY: `Activate` returns a COM `IAudioEndpointVolume` pointer managed by `windows-rs`.
    let Ok(ep_vol) = (unsafe { dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) }) else {
        return (0.0, false);
    };
    // SAFETY: `ep_vol` is a valid COM interface.
    let scalar = unsafe { ep_vol.GetMasterVolumeLevelScalar() }.unwrap_or(0.0);
    let volume = (f64::from(scalar).clamp(0.0, 1.0) * 1000.0).round() / 1000.0;
    let muted = unsafe { ep_vol.GetMute() }
        .map(|b| b.as_bool())
        .unwrap_or(false);
    (volume, muted)
}

fn activate_endpoint_volume_by_id(
    enumerator: &IMMDeviceEnumerator,
    native_id: &str,
) -> Result<IAudioEndpointVolume, S2Error> {
    let wide_id = to_wide(native_id);
    // SAFETY: `wide_id` is NUL-terminated UTF-16; `enumerator` is valid under active COM.
    let dev = unsafe { enumerator.GetDevice(PCWSTR(wide_id.as_ptr())) }.map_err(|e| {
        S2Error::Adapter(format!(
            "IMMDeviceEnumerator::GetDevice(`{native_id}`): {e}"
        ))
    })?;
    // SAFETY: `dev` is a valid `IMMDevice`.
    unsafe { dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) }.map_err(|e| {
        S2Error::Adapter(format!(
            "IMMDevice::Activate(IAudioEndpointVolume) for `{native_id}`: {e}"
        ))
    })
}

fn activate_default_playback_volume(
    enumerator: &IMMDeviceEnumerator,
) -> Result<(String, IAudioEndpointVolume), S2Error> {
    // SAFETY: `enumerator` is valid under active COM.
    let dev = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }.map_err(|e| {
        S2Error::Adapter(format!(
            "no active default playback audio endpoint found: {e}"
        ))
    })?;
    let native_id = read_device_id(&dev)?;
    // SAFETY: `dev` is a valid `IMMDevice`.
    let ep_vol = unsafe { dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) }
        .map_err(|e| S2Error::Adapter(format!("IMMDevice::Activate(IAudioEndpointVolume): {e}")))?;
    Ok((native_id, ep_vol))
}

fn read_endpoint_mix_format(dev: &IMMDevice) -> (u8, String, u32) {
    let fallback = || (2u8, "stereo".to_owned(), 48_000u32);
    // SAFETY: `Activate` returns a COM `IAudioClient` managed by `windows-rs`.
    let Ok(client) = (unsafe { dev.Activate::<IAudioClient>(CLSCTX_ALL, None) }) else {
        return fallback();
    };
    // SAFETY: `GetMixFormat` allocates a `WAVEFORMATEX` freed on drop by `OwnedWaveFormat`.
    let Ok(raw_fmt) = (unsafe { client.GetMixFormat() }) else {
        return fallback();
    };
    if raw_fmt.is_null() {
        return fallback();
    }
    let owned = OwnedWaveFormat(raw_fmt);
    // SAFETY: `owned` is non-null and valid; `read_unaligned` handles `packed(1)` safely.
    let fmt = unsafe { owned.as_ptr().read_unaligned() };
    let channels = if fmt.nChannels == 0 {
        2u8
    } else {
        fmt.nChannels.min(u8::MAX as u16) as u8
    };
    let sample_rate_hz = if fmt.nSamplesPerSec == 0 {
        48_000
    } else {
        fmt.nSamplesPerSec
    };
    let layout = AudioChannelLayout::from_channel_count(channels)
        .as_str()
        .to_owned();
    (channels, layout, sample_rate_hz)
}

struct RawAudioEndpoint {
    native_id: String,
    name: String,
    direction: AudioDirection,
    is_default: bool,
    volume: f64,
    muted: bool,
    channels: u8,
    layout: String,
    sample_rate_hz: u32,
}

fn enumerate_flow(
    enumerator: &IMMDeviceEnumerator,
    flow: EDataFlow,
    direction: AudioDirection,
) -> Result<Vec<RawAudioEndpoint>, S2Error> {
    let default_id = unsafe { enumerator.GetDefaultAudioEndpoint(flow, eConsole) }
        .ok()
        .and_then(|d| read_device_id(&d).ok());

    // SAFETY: `enumerator` is valid under active COM.
    let collection = unsafe { enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) }
        .map_err(|e| S2Error::Adapter(format!("IMMDeviceEnumerator::EnumAudioEndpoints: {e}")))?;
    // SAFETY: `collection` is a valid `IMMDeviceCollection`.
    let count = unsafe { collection.GetCount() }
        .map_err(|e| S2Error::Adapter(format!("IMMDeviceCollection::GetCount: {e}")))?;

    let mut raw_entries = Vec::with_capacity(count as usize);
    for i in 0..count {
        // SAFETY: `i < count`.
        let Ok(dev) = (unsafe { collection.Item(i) }) else {
            continue;
        };
        let Ok(native_id) = read_device_id(&dev) else {
            continue;
        };
        let name = read_device_friendly_name(&dev).unwrap_or_else(|| native_id.clone());
        let (volume, muted) = read_endpoint_volume_and_mute(&dev);
        let (channels, layout, sample_rate_hz) = read_endpoint_mix_format(&dev);
        let is_default = default_id
            .as_deref()
            .is_some_and(|d| d.eq_ignore_ascii_case(&native_id));
        raw_entries.push(RawAudioEndpoint {
            native_id,
            name,
            direction,
            is_default,
            volume,
            muted,
            channels,
            layout,
            sample_rate_hz,
        });
    }
    Ok(raw_entries)
}

/// Query WASAPI session state without opening a capture client or reading PCM.
pub(crate) fn recording_active() -> Option<bool> {
    use windows::Win32::Media::Audio::{AudioSessionStateActive, IAudioSessionManager2};
    let _com = ComGuard::init().ok()?;
    let enumerator = create_enumerator().ok()?;
    // SAFETY: All COM interfaces live on this initialized thread. Both
    // enumerators supply their own bounds, and no interface escapes the guard.
    unsafe {
        let devices = enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE).ok()?;
        for i in 0..devices.GetCount().ok()? {
            let device = devices.Item(i).ok()?;
            let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None).ok()?;
            let sessions = manager.GetSessionEnumerator().ok()?;
            for j in 0..sessions.GetCount().ok()? {
                if sessions.GetSession(j).ok()?.GetState().ok()? == AudioSessionStateActive {
                    return Some(true);
                }
            }
        }
    }
    Some(false)
}

pub fn collect_audio_devices() -> Result<Vec<AudioDeviceRecord>, S2Error> {
    let _com = ComGuard::init()?;
    let enumerator = create_enumerator()?;

    let mut raw = Vec::new();
    raw.extend(enumerate_flow(
        &enumerator,
        eRender,
        AudioDirection::Playback,
    )?);
    raw.extend(enumerate_flow(
        &enumerator,
        eCapture,
        AudioDirection::Recording,
    )?);

    let slugs = deduplicate_slugs(raw.iter().map(|ep| ep.name.as_str()));
    let records = raw
        .into_iter()
        .zip(slugs)
        .map(|(ep, id)| AudioDeviceRecord {
            id,
            native_id: ep.native_id,
            name: ep.name,
            direction: ep.direction,
            is_default: ep.is_default,
            connected: true,
            volume: ep.volume,
            muted: ep.muted,
            channels: ep.channels,
            layout: ep.layout,
            sample_rate_hz: ep.sample_rate_hz,
        })
        .collect();
    Ok(records)
}

fn find_device<'a>(
    devices: &'a [AudioDeviceRecord],
    direction: Option<AudioDirection>,
    query: &str,
) -> Option<&'a AudioDeviceRecord> {
    let filtered = || {
        devices
            .iter()
            .filter(|d| direction.is_none_or(|dir| d.direction == dir))
    };
    filtered()
        .find(|d| d.id.eq_ignore_ascii_case(query))
        .or_else(|| filtered().find(|d| d.native_id.eq_ignore_ascii_case(query)))
        .or_else(|| filtered().find(|d| d.name.eq_ignore_ascii_case(query)))
}

fn set_default_endpoint_com(native_id: &str) -> Result<(), S2Error> {
    let _com = ComGuard::init()?;
    // SAFETY: COM is initialized; we request `IUnknown` then `QueryInterface` for `IID_POLICY_CONFIG`.
    let unk: IUnknown = unsafe { CoCreateInstance(&CLSID_POLICY_CONFIG, None, CLSCTX_ALL) }
        .map_err(|e| {
            S2Error::Adapter(format!("CoCreateInstance(CPolicyConfigClient) failed: {e}"))
        })?;

    let mut raw_ptr: *mut c_void = std::ptr::null_mut();
    // SAFETY: `unk` is a valid `IUnknown`; `QueryInterface` writes `raw_ptr` on `S_OK`.
    let hr = unsafe { unk.query(&IID_POLICY_CONFIG, &mut raw_ptr) };
    if hr.is_err() || raw_ptr.is_null() {
        return Err(S2Error::Adapter(format!(
            "QueryInterface(IPolicyConfig) failed: HRESULT 0x{:08x}",
            hr.0 as u32
        )));
    }
    let policy = OwnedPolicyConfig(raw_ptr.cast::<*const IPolicyConfigVtbl>());
    let wide_id = to_wide(native_id);

    for role in [eConsole, eMultimedia, eCommunications] {
        // SAFETY: `policy.0` is a valid `IPolicyConfig` COM object; slot 13 is `SetDefaultEndpoint`.
        let hr = unsafe {
            let vtbl = &**policy.0;
            (vtbl.set_default_endpoint)(policy.0.cast(), PCWSTR(wide_id.as_ptr()), role)
        };
        if hr.is_err() {
            return Err(S2Error::Adapter(format!(
                "IPolicyConfig::SetDefaultEndpoint(`{native_id}`, role={}) failed: HRESULT 0x{:08x}",
                role.0, hr.0 as u32
            )));
        }
    }
    Ok(())
}

pub fn get_audio_subtree() -> Result<NamespaceReadReport, S2Error> {
    let devices = collect_audio_devices()?;
    let default_playback = devices
        .iter()
        .find(|d| d.direction == AudioDirection::Playback && d.is_default);
    let default_recording = devices
        .iter()
        .find(|d| d.direction == AudioDirection::Recording && d.is_default);
    let playback_count = devices
        .iter()
        .filter(|d| d.direction == AudioDirection::Playback)
        .count();
    let recording_count = devices
        .iter()
        .filter(|d| d.direction == AudioDirection::Recording)
        .count();

    let mut entries = BTreeMap::new();
    entries.insert(
        "volume".into(),
        default_playback
            .map(|d| serde_json::json!(d.volume))
            .unwrap_or(serde_json::Value::Null),
    );
    entries.insert(
        "muted".into(),
        default_playback
            .map(|d| serde_json::json!(d.muted))
            .unwrap_or(serde_json::Value::Null),
    );
    entries.insert(
        "playback".into(),
        default_playback
            .map(|d| serde_json::json!(d.id))
            .unwrap_or(serde_json::Value::Null),
    );
    entries.insert(
        "recording".into(),
        default_recording
            .map(|d| serde_json::json!(d.id))
            .unwrap_or(serde_json::Value::Null),
    );
    entries.insert("playback_count".into(), serde_json::json!(playback_count));
    entries.insert("recording_count".into(), serde_json::json!(recording_count));

    Ok(NamespaceReadReport {
        namespace: "system.audio".into(),
        kind: NamespaceKind::Subtree,
        access: NamespaceAccess::Ro,
        sensitivity: NamespaceSensitivity::Control,
        backend: AUDIO_BACKEND.into(),
        value: NamespaceValue::Subtree { entries },
    })
}

pub fn get_default_volume() -> Result<NamespaceReadReport, S2Error> {
    let _com = ComGuard::init()?;
    let enumerator = create_enumerator()?;
    let (_, ep_vol) = activate_default_playback_volume(&enumerator)?;
    // SAFETY: `ep_vol` is a valid `IAudioEndpointVolume`.
    let scalar = unsafe { ep_vol.GetMasterVolumeLevelScalar() }
        .map_err(|e| S2Error::Adapter(format!("GetMasterVolumeLevelScalar failed: {e}")))?;
    let volume = (f64::from(scalar).clamp(0.0, 1.0) * 1000.0).round() / 1000.0;
    Ok(NamespaceReadReport {
        namespace: "system.audio.playback.volume".into(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Rw,
        sensitivity: NamespaceSensitivity::Control,
        backend: AUDIO_BACKEND.into(),
        value: NamespaceValue::Float { value: volume },
    })
}

pub fn get_default_muted() -> Result<NamespaceReadReport, S2Error> {
    let _com = ComGuard::init()?;
    let enumerator = create_enumerator()?;
    let (_, ep_vol) = activate_default_playback_volume(&enumerator)?;
    // SAFETY: `ep_vol` is a valid `IAudioEndpointVolume`.
    let muted = unsafe { ep_vol.GetMute() }
        .map(|b| b.as_bool())
        .map_err(|e| S2Error::Adapter(format!("GetMute failed: {e}")))?;
    Ok(NamespaceReadReport {
        namespace: "system.audio.playback.muted".into(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Rw,
        sensitivity: NamespaceSensitivity::Control,
        backend: AUDIO_BACKEND.into(),
        value: NamespaceValue::Bool { value: muted },
    })
}

pub fn get_default_device(dir: AudioDirection) -> Result<NamespaceReadReport, S2Error> {
    let devices = collect_audio_devices()?;
    let ns = match dir {
        AudioDirection::Playback => "system.audio.playback.default",
        AudioDirection::Recording => "system.audio.recording.default",
    };
    let id = devices
        .into_iter()
        .find(|d| d.direction == dir && d.is_default)
        .map(|d| d.id)
        .unwrap_or_default();
    Ok(NamespaceReadReport {
        namespace: ns.into(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Rw,
        sensitivity: NamespaceSensitivity::Control,
        backend: AUDIO_BACKEND.into(),
        value: NamespaceValue::String { value: id },
    })
}

pub fn get_audio_device_item(
    path: &NamespacePath,
    col: &str,
    item_key: &str,
) -> Result<NamespaceReadReport, S2Error> {
    let dir = match col {
        "system.audio.playback" => Some(AudioDirection::Playback),
        "system.audio.recording" => Some(AudioDirection::Recording),
        _ => None,
    };
    let devices = collect_audio_devices()?;
    let dev = find_device(&devices, dir, item_key).ok_or_else(|| S2Error::NotFound {
        domain: col.to_owned(),
        id: item_key.to_owned(),
    })?;

    match path.member.as_deref() {
        None => {
            let mut entries = BTreeMap::new();
            entries.insert("id".into(), serde_json::json!(dev.id));
            entries.insert("native_id".into(), serde_json::json!(dev.native_id));
            entries.insert("name".into(), serde_json::json!(dev.name));
            entries.insert("direction".into(), serde_json::json!(dev.direction));
            entries.insert("is_default".into(), serde_json::json!(dev.is_default));
            entries.insert("connected".into(), serde_json::json!(dev.connected));
            entries.insert("volume".into(), serde_json::json!(dev.volume));
            entries.insert("muted".into(), serde_json::json!(dev.muted));
            entries.insert("channels".into(), serde_json::json!(dev.channels));
            entries.insert("layout".into(), serde_json::json!(dev.layout));
            entries.insert(
                "sample_rate_hz".into(),
                serde_json::json!(dev.sample_rate_hz),
            );
            Ok(NamespaceReadReport {
                namespace: path.canonical.clone(),
                kind: NamespaceKind::Subtree,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend: AUDIO_BACKEND.into(),
                value: NamespaceValue::Subtree { entries },
            })
        }
        Some("volume") => Ok(NamespaceReadReport {
            namespace: path.canonical.clone(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend: AUDIO_BACKEND.into(),
            value: NamespaceValue::Float { value: dev.volume },
        }),
        Some("muted") => Ok(NamespaceReadReport {
            namespace: path.canonical.clone(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend: AUDIO_BACKEND.into(),
            value: NamespaceValue::Bool { value: dev.muted },
        }),
        Some(other) => Err(S2Error::CapabilityUnavailable {
            namespace: path.canonical.clone(),
            host: HOST_LABEL.into(),
            reason: format!(
                "audio device item `{item_key}` does not expose property `{other}` (supported: volume, muted)"
            ),
            siblings: Vec::new(),
        }),
    }
}

pub fn set_default_volume(args: &[String], dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
    let t0 = Instant::now();
    let raw_val = args.first().ok_or_else(|| S2Error::Parse {
        message: "missing volume level for `system.audio.playback.volume`".into(),
        hint: "Example: `s2 set audio.volume 0.5` or `s2 set audio.volume 50%`".into(),
    })?;
    let level = parse_volume_level("system.audio.playback.volume", raw_val)?;

    let _com = ComGuard::init()?;
    let enumerator = create_enumerator()?;
    let (native_id, ep_vol) = activate_default_playback_volume(&enumerator)?;
    // SAFETY: `ep_vol` is valid under active COM.
    let prev_scalar = unsafe { ep_vol.GetMasterVolumeLevelScalar() }.unwrap_or(0.0);
    let prev = (f64::from(prev_scalar).clamp(0.0, 1.0) * 1000.0).round() / 1000.0;

    if !dry_run {
        // SAFETY: `ep_vol` is valid; null event context GUID is permitted by WASAPI.
        unsafe { ep_vol.SetMasterVolumeLevelScalar(level as f32, std::ptr::null()) }
            .map_err(|e| S2Error::Adapter(format!("SetMasterVolumeLevelScalar failed: {e}")))?;
    }

    Ok(NamespaceReceipt {
        namespace: "system.audio.playback.volume".into(),
        verb: "set".into(),
        dry_run,
        outcome: if dry_run {
            "planned_dry_run"
        } else {
            "applied"
        }
        .into(),
        backend: AUDIO_BACKEND.into(),
        elevation_required: false,
        elapsed_ms: elapsed_ms(t0),
        previous: Some(serde_json::json!(prev)),
        current: Some(serde_json::json!(level)),
        message: format!(
            "{} master audio volume -> {level:.3}",
            if dry_run {
                "Dry-run plan: would set"
            } else {
                "Set"
            }
        ),
        native_action: Some(format!(
            "IAudioEndpointVolume::SetMasterVolumeLevelScalar({native_id}, {level:.3})"
        )),
        inspect_cmd: Some("s2 get system.audio.playback.volume".into()),
    })
}

pub fn set_default_muted(args: &[String], dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
    let t0 = Instant::now();
    let raw_val = args.first().ok_or_else(|| S2Error::Parse {
        message: "missing mute state for `system.audio.playback.muted`".into(),
        hint: "Example: `s2 set audio.muted true` (accepts true|false|on|off|toggle)".into(),
    })?;

    let _com = ComGuard::init()?;
    let enumerator = create_enumerator()?;
    let (native_id, ep_vol) = activate_default_playback_volume(&enumerator)?;
    // SAFETY: `ep_vol` is valid under active COM.
    let prev = unsafe { ep_vol.GetMute() }
        .map(|b| b.as_bool())
        .unwrap_or(false);
    let target = parse_mute_token("system.audio.playback.muted", raw_val, prev)?;

    if !dry_run {
        // SAFETY: `ep_vol` is valid; null event context GUID is permitted by WASAPI.
        unsafe { ep_vol.SetMute(target, std::ptr::null()) }
            .map_err(|e| S2Error::Adapter(format!("SetMute failed: {e}")))?;
    }

    Ok(NamespaceReceipt {
        namespace: "system.audio.playback.muted".into(),
        verb: "set".into(),
        dry_run,
        outcome: if dry_run {
            "planned_dry_run"
        } else {
            "applied"
        }
        .into(),
        backend: AUDIO_BACKEND.into(),
        elevation_required: false,
        elapsed_ms: elapsed_ms(t0),
        previous: Some(serde_json::json!(prev)),
        current: Some(serde_json::json!(target)),
        message: format!(
            "{} master audio mute -> {target}",
            if dry_run {
                "Dry-run plan: would set"
            } else {
                "Set"
            }
        ),
        native_action: Some(format!(
            "IAudioEndpointVolume::SetMute({native_id}, {target})"
        )),
        inspect_cmd: Some("s2 get system.audio.playback.muted".into()),
    })
}

pub fn set_audio_device_item(
    path: &NamespacePath,
    col: &str,
    item_key: &str,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let t0 = Instant::now();
    let dir = match col {
        "system.audio.playback" => Some(AudioDirection::Playback),
        "system.audio.recording" => Some(AudioDirection::Recording),
        _ => None,
    };
    let devices = collect_audio_devices()?;
    let dev = find_device(&devices, dir, item_key)
        .ok_or_else(|| S2Error::NotFound {
            domain: col.to_owned(),
            id: item_key.to_owned(),
        })?
        .clone();

    let raw_val = args.first().ok_or_else(|| S2Error::Parse {
        message: format!("missing value for `set {}`", path.canonical),
        hint: format!("Example: `s2 set {} 0.5`", path.canonical),
    })?;

    match path.member.as_deref() {
        Some("volume") => {
            let level = parse_volume_level(&path.canonical, raw_val)?;
            if !dry_run {
                let _com = ComGuard::init()?;
                let enumerator = create_enumerator()?;
                let ep_vol = activate_endpoint_volume_by_id(&enumerator, &dev.native_id)?;
                // SAFETY: `ep_vol` is valid under active COM.
                unsafe { ep_vol.SetMasterVolumeLevelScalar(level as f32, std::ptr::null()) }
                    .map_err(|e| {
                        S2Error::Adapter(format!("SetMasterVolumeLevelScalar failed: {e}"))
                    })?;
            }
            Ok(NamespaceReceipt {
                namespace: path.canonical.clone(),
                verb: "set".into(),
                dry_run,
                outcome: if dry_run {
                    "planned_dry_run"
                } else {
                    "applied"
                }
                .into(),
                backend: AUDIO_BACKEND.into(),
                elevation_required: false,
                elapsed_ms: elapsed_ms(t0),
                previous: Some(serde_json::json!(dev.volume)),
                current: Some(serde_json::json!(level)),
                message: format!(
                    "{} volume for `{}` ({}) -> {level:.3}",
                    if dry_run {
                        "Dry-run plan: would set"
                    } else {
                        "Set"
                    },
                    dev.id,
                    dev.name
                ),
                native_action: Some(format!(
                    "IAudioEndpointVolume::SetMasterVolumeLevelScalar({}, {level:.3})",
                    dev.native_id
                )),
                inspect_cmd: Some(format!("s2 get {}", path.canonical)),
            })
        }
        Some("muted") => {
            let target = parse_mute_token(&path.canonical, raw_val, dev.muted)?;
            if !dry_run {
                let _com = ComGuard::init()?;
                let enumerator = create_enumerator()?;
                let ep_vol = activate_endpoint_volume_by_id(&enumerator, &dev.native_id)?;
                // SAFETY: `ep_vol` is valid under active COM.
                unsafe { ep_vol.SetMute(target, std::ptr::null()) }
                    .map_err(|e| S2Error::Adapter(format!("SetMute failed: {e}")))?;
            }
            Ok(NamespaceReceipt {
                namespace: path.canonical.clone(),
                verb: "set".into(),
                dry_run,
                outcome: if dry_run {
                    "planned_dry_run"
                } else {
                    "applied"
                }
                .into(),
                backend: AUDIO_BACKEND.into(),
                elevation_required: false,
                elapsed_ms: elapsed_ms(t0),
                previous: Some(serde_json::json!(dev.muted)),
                current: Some(serde_json::json!(target)),
                message: format!(
                    "{} mute state for `{}` ({}) -> {target}",
                    if dry_run {
                        "Dry-run plan: would set"
                    } else {
                        "Set"
                    },
                    dev.id,
                    dev.name
                ),
                native_action: Some(format!(
                    "IAudioEndpointVolume::SetMute({}, {target})",
                    dev.native_id
                )),
                inspect_cmd: Some(format!("s2 get {}", path.canonical)),
            })
        }
        _ => Err(S2Error::CapabilityUnavailable {
            namespace: path.canonical.clone(),
            host: HOST_LABEL.into(),
            reason: "only `.volume` and `.muted` are writable on audio device items".into(),
            siblings: Vec::new(),
        }),
    }
}

pub fn set_default_device(
    dir: AudioDirection,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let t0 = Instant::now();
    let (ns, col) = match dir {
        AudioDirection::Playback => (
            "system.audio.playback.default",
            "system.audio.playback",
        ),
        AudioDirection::Recording => (
            "system.audio.recording.default",
            "system.audio.recording",
        ),
    };
    let target_query = args.first().ok_or_else(|| S2Error::Parse {
        message: format!("missing target device id for `{ns}`"),
        hint: format!("List valid IDs with `s2 {col} select id,name`."),
    })?;

    let devices = collect_audio_devices()?;
    let prev_id = devices
        .iter()
        .find(|d| d.direction == dir && d.is_default)
        .map(|d| d.id.clone());
    let target = find_device(&devices, Some(dir), target_query)
        .ok_or_else(|| S2Error::NotFound {
            domain: col.to_owned(),
            id: target_query.to_owned(),
        })?
        .clone();

    if !dry_run {
        set_default_endpoint_com(&target.native_id)?;
    }

    Ok(NamespaceReceipt {
        namespace: ns.into(),
        verb: "set".into(),
        dry_run,
        outcome: if dry_run {
            "planned_dry_run"
        } else {
            "applied"
        }
        .into(),
        backend: AUDIO_BACKEND.into(),
        elevation_required: false,
        elapsed_ms: elapsed_ms(t0),
        previous: prev_id.map(|id| serde_json::json!(id)),
        current: Some(serde_json::json!(target.id)),
        message: format!(
            "{} default {} device -> `{}` ({})",
            if dry_run {
                "Dry-run plan: would set"
            } else {
                "Set"
            },
            dir.as_str(),
            target.id,
            target.name
        ),
        native_action: Some(format!(
            "IPolicyConfig::SetDefaultEndpoint({}, eConsole|eMultimedia|eCommunications)",
            target.native_id
        )),
        inspect_cmd: Some(format!("s2 get {ns}")),
    })
}
