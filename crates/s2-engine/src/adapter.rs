pub use crate::display::DisplayCaptureSession;
use crate::display::{EncodedDisplayImage, RawDisplayImage};
use crate::dsp::{AudioCaptureInfo, RawAudioChunk};
pub use crate::pipeline::{
    AudioEncoderSession, EncodedAudioChunk, EncodedVideoChunk, VideoEncoderSession,
};
use crate::S2Response;
use s2_spec::{
    AdapterInfo, AnomalyFinding, AnomalySeverity, AudioDeviceRecord, AudioDirection, BusFamily,
    CanonicalDomain, CapabilityPolicy, CapabilityStatus, CardHealth, CardMode, CardTrust,
    ClipboardMimeEntry, ConsoleScreen, ConsoleVtRecord, CoverageState, DependencyRelation, DeviceClass, DeviceExport,
    DeviceRecord, DisplayCaptureOptions, DisplayColorMode, DisplayMonitorRecord, DoctorReport,
    ElevationLevel, FleetFailureKind, HostSnapshot, KoiSpaceSummary, MachineCard, MemoryMedium,
    MemoryPool, MetricSample, MutationReceipt, NamespaceAccess, NamespaceDescriptor, NamespaceKind,
    NamespacePath, NamespaceReadReport, NamespaceReceipt, NamespaceSensitivity, NamespaceValue,
    ObservationCoverage, PackageManagerInfo, PackageParadigm, PackageRecord, PolicyDenial,
    PolicyVerb, PortForm, PowerStatus, ProcessRecord, RawDeviceAtom, RawMemoryPoolAtom,
    RawProcessAtom, RawServiceAtom, RawSocketAtom, RawStorageVolumeAtom, ReceiptOutcome,
    ServiceDependency, ServiceExposure, ServiceKind, ServiceRecord, ServiceRecoveryAction,
    ServiceStartMode, ServiceStatus, ServiceVerb, SessionEntry, SessionOverview, SetupCategory,
    SetupCheckItem, SetupItemStatus, SetupReport, SocketBinding, SocketProto, SocketState,
    SourceObservation, StorageVolume, SystemUpdateStatus, ThisRollup, TrustRing, UpdateScope,
    VersionedWireQuery, WIRE_QUERY_PROTOCOL_VERSION, WolNicInfo, console_descriptors,
    display_namespace_descriptors, normalize_color_token, packages_namespace_descriptors,
    plan_service_impact, power_namespace_descriptors, round_ratio, session_namespace_descriptors,
    substrate_namespace_descriptors, system_events_descriptor, system_name_descriptor,
    update_namespace_descriptors, validate_hostname, validate_package_name,
    wave1_namespace_descriptors,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use thiserror::Error;
use tokio::sync::broadcast;

#[derive(Debug, Error, Clone, Serialize, Deserialize)]
pub enum S2Error {
    #[error("parse error: {message} (hint: {hint})")]
    Parse { message: String, hint: String },

    #[error("query error on `{domain}`: {message} (hint: {hint})")]
    Query {
        domain: String,
        message: String,
        hint: String,
    },

    #[error("unknown domain `{requested}` — available domains: this, card, lan, doctor, capabilities, memory, storage, devices, services, processes, sockets, metrics (try `s2 describe`)")]
    UnknownDomain { requested: String },

    #[error("entity `{id}` not found in domain `{domain}`")]
    NotFound { domain: String, id: String },

    #[error("capability `{namespace}` is unavailable on `{host}`: {reason}")]
    CapabilityUnavailable {
        namespace: String,
        host: String,
        reason: String,
        #[serde(skip_serializing_if = "Vec::is_empty", default)]
        siblings: Vec<String>,
    },

    #[error("policy denied `{}` on `{}`: {} (hint: {})", .0.verb, .0.namespace, .0.message, .0.hint)]
    PolicyDenied(Box<PolicyDenial>),

    #[error("adapter error: {0}")]
    Adapter(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HostFacts {
    pub hostname: String,
    pub os_family: String,
    pub os_version: String,
    pub kernel_build: String,
    pub arch: String,
    pub cpu_brand: String,
    pub physical_cores: u32,
    pub logical_cpus: u32,
    pub cpu_usage_ratio: f64,
    pub uptime_secs: u64,
}

/// Hardware video encoder acceleration preference (`hw=auto|on|off`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HardwareAccel {
    #[default]
    Auto,
    On,
    Off,
}

impl HardwareAccel {
    pub fn parse_str(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "on" | "true" | "hw" | "gpu" | "1" => Ok(Self::On),
            "off" | "false" | "sw" | "cpu" | "0" => Ok(Self::Off),
            other => Err(format!("unsupported hardware acceleration value `{other}`")),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::On => "on",
            Self::Off => "off",
        }
    }
}

impl std::fmt::Display for HardwareAccel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Options passed when opening an OS/hardware H.264 video encoder session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct VideoEncodeOptions {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: Option<u32>,
    pub hw: HardwareAccel,
}

/// Probed media container / file stream metadata returned by [`PlatformAdapter::probe_media_file`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MediaFileProbe {
    pub has_video: bool,
    pub has_audio: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub fps: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub sample_rate_hz: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub channels: Option<u16>,
    pub backend: String,
}

/// Options passed when opening a local audio/video file reader via [`PlatformAdapter::open_media_file`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaFileOpenOptions {
    pub path: String,
    pub want_video: bool,
    pub want_audio: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub target_width: Option<u32>,
    #[serde(default)]
    pub color_mode: DisplayColorMode,
    #[serde(default)]
    pub loop_media: bool,
}

/// Decoded video frame or audio PCM chunk yielded by [`MediaFileReaderSession::next_packet`].
#[derive(Clone, Debug)]
pub enum MediaFilePacket {
    VideoFrame {
        image: RawDisplayImage,
        pts_ms: u64,
    },
    AudioChunk(RawAudioChunk),
    EndOfStream,
}

/// Stateful streaming demuxer/decoder session for local media files (`.wav`, `.mp4`, `.mkv`, `.mp3`, ...).
pub trait MediaFileReaderSession: Send {
    fn probe(&self) -> &MediaFileProbe;
    fn next_packet(&mut self) -> Result<MediaFilePacket, S2Error>;
}

/// OS Adapter seam implemented per platform (`s2-adapter-windows`, future `s2-adapter-linux`).
pub trait PlatformAdapter: Send + Sync + 'static {
    /// Cold, zero-hardware-wakeup capability & caller identity lookup.
    fn info(&self) -> AdapterInfo;

    fn host_facts(&self) -> Result<HostFacts, S2Error>;
    fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error>;
    fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error>;
    fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error>;
    fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error>;
    fn service_dependencies(&self) -> Result<Vec<ServiceDependency>, S2Error> {
        Ok(Vec::new())
    }
    fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error>;
    fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error>;
    fn metrics(&self) -> Result<Vec<MetricSample>, S2Error>;

    fn service_verb(
        &self,
        id: &str,
        verb: ServiceVerb,
        dry_run: bool,
    ) -> Result<MutationReceipt, S2Error>;

    /// Waits up to `timeout` for a native service state change notification (or sleeps `timeout`).
    /// Returns `true` if woken early by an OS event notification.
    fn wait_service_event(&self, timeout: Duration) -> bool {
        std::thread::sleep(timeout);
        false
    }

    /// Blocks up to `timeout` waiting for an OS-pushed state/topology change on a monitored
    /// Tier-0 namespace (e.g. `"system.audio.devices"`, `"system.display.monitors"`,
    /// `"system.appearance"`, `"system.clipboard"`).
    ///
    /// Returns `true` if an OS notification arrived before `timeout`, or `false` if the wait
    /// timed out (or no native event hook is available on this platform).
    fn wait_namespace_event(&self, _namespace: &str, timeout: Duration) -> bool {
        std::thread::sleep(timeout);
        false
    }

    /// Subscribes to native OS-pushed system events (e.g. Win32 `IMMNotificationClient`
    /// audio hot-plug, `RegNotifyChangeKeyValue` appearance changes, Linux `pactl subscribe`).
    ///
    /// Returns `None` if this adapter relies solely on S²'s topology/domain diffing.
    fn subscribe_system_events(
        &self,
    ) -> Option<tokio::sync::broadcast::Receiver<s2_spec::SystemEventRecord>> {
        None
    }

    /// Cold catalog of active Tier-0 `system.*` capability namespace descriptors on this host.
    fn namespace_capabilities(&self) -> Vec<NamespaceDescriptor> {
        Vec::new()
    }

    /// Reads a capability namespace subtree, property, or slash-keyed collection item.
    fn namespace_get(
        &self,
        path: &NamespacePath,
        _mime_hint: Option<&str>,
    ) -> Result<NamespaceReadReport, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: path.canonical.clone(),
            host: self.info().adapter_id,
            reason: "capability namespace is not supported by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Lists audio playback and recording endpoints backing `system.audio.devices*`.
    fn namespace_audio_devices(&self) -> Result<Vec<AudioDeviceRecord>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.audio.devices".into(),
            host: self.info().adapter_id,
            reason: "audio device enumeration is not supported by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Lists MIME formats currently offered by the host clipboard (`system.clipboard.mime`).
    fn namespace_clipboard_mimes(&self) -> Result<Vec<ClipboardMimeEntry>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.clipboard.mime".into(),
            host: self.info().adapter_id,
            reason: "clipboard MIME inspection is not supported by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Mutates a writable capability property or slash-keyed collection item property.
    fn namespace_set(
        &self,
        path: &NamespacePath,
        _args: &[String],
        _blob: Option<(&str, &[u8])>,
        _dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: path.canonical.clone(),
            host: self.info().adapter_id,
            reason: "capability mutation is not supported by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Invokes an executable capability action (e.g. `system.clock.sync`, `system.clipboard.clear`).
    fn namespace_run(
        &self,
        path: &NamespacePath,
        _args: &[String],
        _dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: path.canonical.clone(),
            host: self.info().adapter_id,
            reason: "capability action is not supported by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Starts a demand-activated OS audio PCM capture thread feeding `tx` until `stop` becomes `true`.
    fn start_audio_capture(
        &self,
        device_key: Option<&str>,
        direction: AudioDirection,
        _tx: broadcast::Sender<Arc<RawAudioChunk>>,
        _stop: Arc<AtomicBool>,
    ) -> Result<(AudioCaptureInfo, JoinHandle<()>), S2Error> {
        let namespace = match (device_key, direction) {
            (Some(id), AudioDirection::Playback) => {
                format!("system.audio.devices.playback/{id}.spectrum")
            }
            (Some(id), AudioDirection::Recording) => {
                format!("system.audio.devices.recording/{id}.spectrum")
            }
            (None, AudioDirection::Recording) => "system.audio.devices.recording".into(),
            (None, AudioDirection::Playback) => "system.audio.spectrum".into(),
        };
        Err(S2Error::CapabilityUnavailable {
            namespace,
            host: self.info().adapter_id,
            reason: "real-time audio spectrum capture is not supported by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Lists connected display monitors backing `system.display.monitors`.
    fn namespace_display_monitors(&self) -> Result<Vec<DisplayMonitorRecord>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.display.monitors".into(),
            host: self.info().adapter_id,
            reason: "display monitor enumeration is not supported by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Lists discovered kernel virtual consoles backing `system.console.vts`.
    fn namespace_console_vts(&self) -> Result<Vec<ConsoleVtRecord>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.console.vts".into(),
            host: self.info().adapter_id,
            reason: "kernel virtual consoles are not supported on this host OS".into(),
            siblings: Vec::new(),
        })
    }

    /// Reads host power status, reboot-required indicators, WoL NIC inventory, and pending actions (`system.power`).
    fn power_status(&self) -> Result<PowerStatus, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.power".into(),
            host: self.info().adapter_id,
            reason: "power status inspection is not implemented by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Executes or dry-run plans a host power action (`reboot`, `shutdown`, `suspend`, `cancel`).
    fn power_action(
        &self,
        action: &str,
        _delay_secs: u64,
        _dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: format!("system.power.{action}"),
            host: self.info().adapter_id,
            reason: format!("power action `{action}` is not supported by this host adapter"),
            siblings: Vec::new(),
        })
    }

    /// Reads active interactive sessions and `session.uptime` (`system.session`).
    fn session_overview(&self) -> Result<SessionOverview, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.session".into(),
            host: self.info().adapter_id,
            reason: "interactive session inspection is not implemented by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Locks the active interactive workstation session (`system.session.lock`).
    fn session_lock(&self, _dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.session.lock".into(),
            host: self.info().adapter_id,
            reason: "interactive session locking is not supported on this host".into(),
            siblings: Vec::new(),
        })
    }

    /// Reports the detected init supervisor managing the S² daemon and whether `substrate.restart` is supported.
    fn substrate_supervisor(&self) -> (String, bool) {
        ("foreground".into(), false)
    }

    /// Restarts the S² substrate daemon cleanly via its OS supervisor (`system.substrate.restart`).
    fn substrate_restart(&self, _dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.substrate.restart".into(),
            host: self.info().adapter_id,
            reason: "S² is running in foreground mode without a managed OS supervisor".into(),
            siblings: Vec::new(),
        })
    }

    /// Detects available OS package managers and their paradigm (`system.packages.managers`).
    fn package_managers(&self) -> Result<Vec<PackageManagerInfo>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.packages.managers".into(),
            host: self.info().adapter_id,
            reason: "package manager introspection is not implemented by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Enumerates installed software packages (`system.packages`).
    fn namespace_packages(&self) -> Result<Vec<PackageRecord>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.packages".into(),
            host: self.info().adapter_id,
            reason: "software package inventory is not implemented by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Enumerates pending software package upgrades (`system.packages.updates`, strictly read-only).
    fn namespace_package_updates(&self) -> Result<Vec<PackageRecord>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.packages.updates".into(),
            host: self.info().adapter_id,
            reason: "pending package update enumeration is not implemented by this host adapter"
                .into(),
            siblings: Vec::new(),
        })
    }

    /// Executes or dry-run plans a package manager action (`refresh`, `upgrade`, `install`, `remove`).
    fn package_action(
        &self,
        action: &str,
        _args: &[String],
        _dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: format!("system.packages.{action}"),
            host: self.info().adapter_id,
            reason: format!("package action `{action}` is not supported by this host adapter"),
            siblings: Vec::new(),
        })
    }

    /// Reads whole-machine auto-update status, firmware/software counts, and active job (`system.update`).
    fn system_update_status(&self) -> Result<SystemUpdateStatus, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.update".into(),
            host: self.info().adapter_id,
            reason: "system update orchestration is not implemented by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Checks for pending software & firmware updates without mutating installed state (`system.update.check`).
    fn system_update_check(&self, _dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.update.check".into(),
            host: self.info().adapter_id,
            reason: "system update check is not implemented by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Triggers or dry-run plans an asynchronous whole-machine software + firmware update (`system.update.run`).
    fn system_update_run(
        &self,
        _scope: UpdateScope,
        _auto_reboot: bool,
        _dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.update.run".into(),
            host: self.info().adapter_id,
            reason: "system update execution is not implemented by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Reads the live text-mode screen buffer of the active virtual console (`vt_key == None`)
    /// or a specific VT such as `"tty1"` / `"1"` (`system.console` / `system.console/<id>`).
    fn namespace_console_screen(&self, vt_key: Option<&str>) -> Result<ConsoleScreen, S2Error> {
        let ns = match vt_key {
            Some(k) => format!("system.console/{k}"),
            None => "system.console".to_owned(),
        };
        Err(S2Error::CapabilityUnavailable {
            namespace: ns,
            host: self.info().adapter_id,
            reason: "kernel virtual console screen capture is not supported on this host OS".into(),
            siblings: Vec::new(),
        })
    }

    /// Optional persistent display capture session hook for high-FPS streaming
    /// (e.g. Windows DXGI Desktop Duplication kept alive across frames).
    ///
    /// Returning `None` tells [`crate::display::DisplayCaptureHub`] to fall back cleanly
    /// to [`PlatformAdapter::capture_display_screenshot`].
    fn open_display_session(
        &self,
        _monitor_key: Option<&str>,
        _opts: DisplayCaptureOptions,
    ) -> Option<Result<Box<dyn DisplayCaptureSession>, S2Error>> {
        None
    }

    /// Captures an RGB24 frame of the primary display or a specific monitor (`monitor_key`).
    fn capture_display_screenshot(
        &self,
        monitor_key: Option<&str>,
        _opts: DisplayCaptureOptions,
    ) -> Result<RawDisplayImage, S2Error> {
        let namespace = match monitor_key {
            Some(id) => format!("system.display.capture/{id}"),
            None => "system.display.capture".into(),
        };
        Err(S2Error::CapabilityUnavailable {
            namespace,
            host: self.info().adapter_id,
            reason: "display capture is not supported by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Advertises display image encoders available on this host adapter (ordered by preference).
    fn display_encoders(&self) -> Vec<String> {
        vec!["rust/deflate-png".into(), "rust/raw-png".into()]
    }

    /// Optional OS-native display image encoder hook (e.g. Windows WIC PNG/JPEG or Linux encoder).
    ///
    /// Returns `None` to fall back cleanly to S²'s pure-Rust fast deflate PNG (`rust/deflate-png`).
    fn encode_display_image(
        &self,
        _img: &RawDisplayImage,
        _opts: DisplayCaptureOptions,
        _prefer_jpeg: bool,
    ) -> Option<EncodedDisplayImage> {
        None
    }

    /// Advertises audio/video media codecs and muxers available on this host adapter.
    fn media_codecs(&self) -> Vec<String> {
        vec!["rust/wav".into(), "rust/fmp4-muxer".into()]
    }

    /// Decodes a local image file on disk into tightly packed RGB24 [`RawDisplayImage`].
    ///
    /// The portable default decodes binary `.ppm` (P6) images; platform adapters override
    /// this with OS-native decoders (Windows WIC / Linux `ffmpeg` or `convert`) for
    /// `.jpg`, `.png`, `.bmp`, and `.webp`.
    fn decode_image_file(&self, path: &str) -> Result<RawDisplayImage, S2Error> {
        let normalized = crate::pipeline::normalize_file_path(path);
        let is_ppm_ext = normalized.to_ascii_lowercase().ends_with(".ppm");
        if is_ppm_ext {
            return crate::pipeline::decode_ppm_p6_file(&normalized);
        }
        if let Ok(bytes) = std::fs::read(&normalized)
            && bytes.starts_with(b"P6")
        {
            return crate::pipeline::decode_ppm_p6_bytes(&normalized, &bytes);
        }
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.file.read".into(),
            host: self.info().adapter_id,
            reason: format!(
                "native image file decoding for `{normalized}` is not available on this host adapter (portable fallback supports `.ppm` P6; Windows WIC or Linux ffmpeg/ImageMagick is required for JPEG/PNG/BMP/WebP)"
            ),
            siblings: vec!["system.display.capture".into()],
        })
    }

    /// Opens an OS/hardware H.264 video encoder session (`video/mp4` fMP4 streams).
    fn open_h264_encoder(
        &self,
        _width: u32,
        _height: u32,
        _fps: u32,
    ) -> Result<Box<dyn VideoEncoderSession>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "media.codec.h264".into(),
            host: self.info().adapter_id,
            reason: "H.264 video encoder is not available on this host adapter; try sibling formats `multipart/x-mixed-replace` (`as mjpeg`), `image/png` (`as png`), or `image/jpeg` (`as jpeg`)".into(),
            siblings: vec![
                "multipart/x-mixed-replace".into(),
                "image/png".into(),
                "image/jpeg".into(),
            ],
        })
    }

    /// Opens an OS/hardware H.264 video encoder session with explicit bitrate and hardware acceleration options.
    fn open_h264_encoder_with_options(
        &self,
        opts: VideoEncodeOptions,
    ) -> Result<Box<dyn VideoEncoderSession>, S2Error> {
        self.open_h264_encoder(opts.width, opts.height, opts.fps)
    }

    /// Probes a local media file on disk to discover its video/audio streams and parameters.
    ///
    /// The portable default handles `.wav` files in-process; platform adapters override this
    /// with OS-native demuxers (Windows Media Foundation / Linux `ffmpeg` or `ffprobe`).
    fn probe_media_file(&self, path: &str) -> Result<MediaFileProbe, S2Error> {
        let normalized = crate::pipeline::normalize_file_path(path);
        if crate::pipeline::is_wav_file_candidate(&normalized) {
            return crate::pipeline::probe_wav_file(&normalized);
        }
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.file.read".into(),
            host: self.info().adapter_id,
            reason: format!(
                "OS media file demuxer for `{normalized}` is not available on this host adapter (portable fallback supports `.wav`; Windows Media Foundation or Linux ffmpeg is required for MP4/MKV/MP3/FLAC/WebM)"
            ),
            siblings: vec![
                "system.display.capture".into(),
                "system.audio.spectrum".into(),
            ],
        })
    }

    /// Opens a streaming local media file reader yielding decoded video frames and/or PCM audio chunks.
    ///
    /// The portable default handles `.wav` files in-process; platform adapters override this
    /// with OS-native demuxers/decoders (Windows Media Foundation / Linux `ffmpeg`).
    fn open_media_file(
        &self,
        opts: MediaFileOpenOptions,
    ) -> Result<Box<dyn MediaFileReaderSession>, S2Error> {
        let normalized = crate::pipeline::normalize_file_path(&opts.path);
        if crate::pipeline::is_wav_file_candidate(&normalized) {
            return crate::pipeline::open_wav_media_reader(MediaFileOpenOptions {
                path: normalized,
                ..opts
            });
        }
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.file.read".into(),
            host: self.info().adapter_id,
            reason: format!(
                "OS media file demuxer for `{normalized}` is not available on this host adapter (portable fallback supports `.wav`; Windows Media Foundation or Linux ffmpeg is required for MP4/MKV/MP3/FLAC/WebM)"
            ),
            siblings: vec![
                "system.display.capture".into(),
                "system.audio.spectrum".into(),
            ],
        })
    }

    /// Opens an OS/hardware AAC-LC audio encoder session (`audio/aac` and `video/mp4` audio tracks).
    fn open_aac_encoder(
        &self,
        _sample_rate: u32,
        _channels: u16,
    ) -> Result<Box<dyn AudioEncoderSession>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "media.codec.aac".into(),
            host: self.info().adapter_id,
            reason: "AAC audio encoder is not available on this host adapter; try sibling format `audio/wav` (`as wav`)".into(),
            siblings: vec!["audio/wav".into()],
        })
    }

    /// Opens an MP3 audio encoder session (`audio/mpeg`).
    fn open_mp3_encoder(
        &self,
        _sample_rate: u32,
        _channels: u16,
    ) -> Result<Box<dyn AudioEncoderSession>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "media.codec.mp3".into(),
            host: self.info().adapter_id,
            reason: "MP3 audio encoder is not available on this host adapter; try `as wav`, `as aac`, or install `ffmpeg` on PATH".into(),
            siblings: vec!["audio/wav".into(), "audio/aac".into()],
        })
    }

    /// Runs a read-only OS-aware setup, firewall, privilege, and readiness inspection.
    ///
    /// Platform adapters override this to report exact host-specific prerequisites (for example,
    /// NixOS declarative `firewall.service`, `ufw`/`firewalld`, `pf`/`ipfw`, Windows Defender
    /// Firewall, `sudo`/`doas`/UAC elevation, optional `ffmpeg`, and daemon/autostart units).
    fn setup_check(&self) -> Result<SetupReport, S2Error> {
        let info = self.info();
        let facts = self.host_facts()?;
        let init = infer_init_system(&info, &facts.os_family);
        Ok(SetupReport::from_items(
            facts.hostname,
            facts.os_family,
            facts.os_version,
            init,
            info.adapter_id,
            info.caller_user,
            info.elevation == ElevationLevel::elevated,
            Vec::new(),
        ))
    }
}

/// Classifies an [`S2Error`] into a structured [`FleetFailureKind`] for fleet outcomes.
pub fn classify_s2_error_for_fleet(err: &S2Error) -> FleetFailureKind {
    match err {
        S2Error::PolicyDenied(_) => FleetFailureKind::PolicyDenied,
        S2Error::CapabilityUnavailable { .. } => FleetFailureKind::CapabilityUnavailable,
        S2Error::Parse { .. }
        | S2Error::Query { .. }
        | S2Error::UnknownDomain { .. }
        | S2Error::NotFound { .. } => FleetFailureKind::QueryError,
        S2Error::Adapter(msg) => {
            let low = msg.to_ascii_lowercase();
            if low.contains("unsupported_version") || low.contains("http 426") {
                FleetFailureKind::UnsupportedVersion
            } else if low.contains("policy_denied")
                || low.contains("http 403")
                || low.contains("read-only")
                || low.contains("read_only")
            {
                FleetFailureKind::PolicyDenied
            } else if low.contains("timed out")
                || low.contains("timeout")
                || low.contains("http 408")
                || low.contains("http 504")
            {
                FleetFailureKind::Timeout
            } else if low.contains("capability_unavailable") || low.contains("http 501") {
                FleetFailureKind::CapabilityUnavailable
            } else if low.contains("connection refused")
                || low.contains("failed to connect")
                || low.contains("failed to resolve")
                || low.contains("unreachable")
            {
                FleetFailureKind::Unreachable
            } else if low.contains("invalid json") {
                FleetFailureKind::InvalidResponse
            } else {
                FleetFailureKind::TransportError
            }
        }
    }
}

/// Fleet discovery & Gear-2 remote execution seam (mDNS `lan cards` + HTTP `lan/<target>` fan-out).
pub trait FleetProvider: Send + Sync + 'static {
    /// Gear-1 zero-TCP discovery of peer [`MachineCard`]s (e.g. via mDNS TXT records).
    fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error>;

    /// Gear-2 targeted remote execution of an S² command against a discovered peer.
    fn remote_exec(&self, peer: &MachineCard, cmd: &str) -> Result<S2Response, S2Error>;

    /// Returns `true` when this provider supports versioned structured [`VersionedWireQuery`]
    /// execution via [`FleetProvider::remote_wire_query`].
    fn supports_wire_query(&self) -> bool {
        false
    }

    /// Gear-2 targeted remote execution of a versioned structured [`VersionedWireQuery`]
    /// against a discovered peer, returning explicit [`FleetFailureKind`] classifications on error.
    fn remote_wire_query(
        &self,
        peer: &MachineCard,
        _req: &VersionedWireQuery,
    ) -> Result<S2Response, (FleetFailureKind, String)> {
        Err((
            FleetFailureKind::TransportError,
            format!(
                "fleet provider for peer `{}` does not support structured wire_query execution",
                peer.id
            ),
        ))
    }

    /// Optional opportunistic Koi horizontal space summary (certmesh roster, local routes, HTTPS URL).
    fn koi_space_summary(&self) -> Option<KoiSpaceSummary> {
        None
    }

    /// Optional Koi horizontal route/service trace payload for `s2 explain <target>`.
    fn koi_explain(&self, _target: &str) -> Option<serde_json::Value> {
        None
    }

    /// Optional last known telemetry observation timestamp (Unix ms) for a discovered peer.
    /// Used when a live workload evidence refresh fails or times out so stale age is preserved honestly.
    fn peer_last_observed_ms(&self, _peer: &MachineCard) -> Option<u64> {
        None
    }
}

/// Default no-op fleet provider used when LAN discovery is disabled or unconfigured.
pub struct NoopFleetProvider;

impl FleetProvider for NoopFleetProvider {
    fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
        Ok(Vec::new())
    }

    fn remote_exec(&self, peer: &MachineCard, _cmd: &str) -> Result<S2Response, S2Error> {
        Err(S2Error::Adapter(format!(
            "fleet provider is not configured to reach peer `{}` ({}:{})",
            peer.id, peer.address, peer.port
        )))
    }
}

fn map_rule_severity(severity: linqr::policy::RuleSeverity, elevated_warn: bool) -> AnomalySeverity {
    match severity {
        linqr::policy::RuleSeverity::Must => AnomalySeverity::warning,
        linqr::policy::RuleSeverity::Warn if elevated_warn => AnomalySeverity::warning,
        linqr::policy::RuleSeverity::Warn => AnomalySeverity::advisory,
    }
}

/// Outcome of observing and auditing one required host domain.
#[derive(Clone, Debug, PartialEq)]
pub struct DomainAuditResult {
    pub observation: SourceObservation,
    pub findings: Vec<AnomalyFinding>,
}

impl DomainAuditResult {
    pub fn available(
        domain: impl Into<String>,
        source: impl Into<String>,
        checks_evaluated: usize,
        observed_at_ms: u64,
        revision: Option<u64>,
        findings: Vec<AnomalyFinding>,
    ) -> Self {
        Self {
            observation: SourceObservation::available(
                domain,
                source,
                checks_evaluated,
                observed_at_ms,
                revision,
            ),
            findings,
        }
    }

    pub fn stale(
        domain: impl Into<String>,
        source: impl Into<String>,
        checks_evaluated: usize,
        observed_at_ms: u64,
        revision: Option<u64>,
        reason: impl Into<String>,
        findings: Vec<AnomalyFinding>,
    ) -> Self {
        Self {
            observation: SourceObservation::stale(
                domain,
                source,
                checks_evaluated,
                observed_at_ms,
                revision,
                reason,
            ),
            findings,
        }
    }

    pub fn unavailable(
        domain: impl Into<String>,
        source: impl Into<String>,
        observed_at_ms: u64,
        revision: Option<u64>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            observation: SourceObservation::unavailable(
                domain,
                source,
                observed_at_ms,
                revision,
                reason,
            ),
            findings: Vec::new(),
        }
    }
}

/// Complete single-pass host observation bundle shared by `doctor`, `this`, `card`, and `snapshot`.
#[derive(Clone, Debug)]
pub struct HostAuditBundle {
    pub info: AdapterInfo,
    pub facts: HostFacts,
    pub memory: Vec<MemoryPool>,
    pub storage: Vec<StorageVolume>,
    pub devices: Vec<DeviceRecord>,
    pub sockets: Vec<SocketBinding>,
    pub services: Vec<ServiceRecord>,
    pub doctor: DoctorReport,
}

pub(crate) fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64)
}

/// Pure aggregation rule shared by `doctor`, `this`, and `card`.
///
/// - Counts `total_checks_evaluated` **only** across completed (`state != unavailable`) domains.
/// - Preserves usable `findings` from every completed or stale domain even when others fail.
/// - Applies [`CardHealth::from_audit`]: a required source that failed, expired, or was never
///   observed can never yield [`CardHealth::Ok`].
pub fn aggregate_doctor_report(hostname: &str, results: Vec<DomainAuditResult>) -> DoctorReport {
    let mut findings = Vec::new();
    let mut observations = Vec::with_capacity(results.len());
    let mut total_checks = 0usize;

    for res in results {
        if res.observation.state != CoverageState::Unavailable {
            total_checks = total_checks.saturating_add(res.observation.checks_evaluated);
            findings.extend(res.findings);
        }
        observations.push(res.observation);
    }

    let coverage = ObservationCoverage::from_sources(observations);
    let health = CardHealth::from_audit(findings.len(), &coverage);
    let anomaly_count = findings.len();

    DoctorReport {
        hostname: hostname.to_owned(),
        health,
        coverage,
        total_checks_evaluated: total_checks,
        anomaly_count,
        findings,
    }
}

fn audit_memory_domain(
    memory: &[MemoryPool],
    source: &str,
    observed_at_ms: u64,
    revision: Option<u64>,
) -> DomainAuditResult {
    use linqr::prelude::*;
    match memory.audit(&MemoryPool::policy()).run() {
        Ok(mem_violations) => {
            let mut findings = Vec::new();
            for (row, violations) in mem_violations {
                for v in violations {
                    let severity = if row.usage_ratio >= 0.95 {
                        AnomalySeverity::critical
                    } else {
                        map_rule_severity(v.severity, false)
                    };
                    findings.push(AnomalyFinding {
                        code: v.code,
                        severity,
                        domain: "memory".into(),
                        entity_id: row.id.clone(),
                        summary: format!(
                            "Memory pool `{}` ({:?}) is at {:.1}% capacity ({} MiB free of {} MiB)",
                            row.name,
                            row.medium,
                            row.usage_ratio * 100.0,
                            row.available_mb,
                            row.total_mb
                        ),
                        inspect_cmd: format!("s2 memory {}", row.id),
                    });
                }
            }
            DomainAuditResult::available(
                "memory",
                source,
                memory.len(),
                observed_at_ms,
                revision,
                findings,
            )
        }
        Err(err) => DomainAuditResult::unavailable(
            "memory",
            source,
            observed_at_ms,
            revision,
            format!("memory policy rule evaluation failed: {err}"),
        ),
    }
}

fn audit_storage_domain(
    storage: &[StorageVolume],
    source: &str,
    observed_at_ms: u64,
    revision: Option<u64>,
) -> DomainAuditResult {
    use linqr::prelude::*;
    match storage.audit(&StorageVolume::policy()).run() {
        Ok(st_violations) => {
            let mut findings = Vec::new();
            for (row, violations) in st_violations {
                for v in violations {
                    let severity = if row.usage_ratio >= 0.95 {
                        AnomalySeverity::critical
                    } else {
                        map_rule_severity(v.severity, false)
                    };
                    findings.push(AnomalyFinding {
                        code: v.code,
                        severity,
                        domain: "storage".into(),
                        entity_id: row.id.clone(),
                        summary: format!(
                            "Volume `{}` ({}) is {:.1}% full ({} MiB free)",
                            row.mount,
                            row.filesystem,
                            row.usage_ratio * 100.0,
                            row.available_mb
                        ),
                        inspect_cmd: format!("s2 storage {}", row.id),
                    });
                }
            }
            DomainAuditResult::available(
                "storage",
                source,
                storage.len(),
                observed_at_ms,
                revision,
                findings,
            )
        }
        Err(err) => DomainAuditResult::unavailable(
            "storage",
            source,
            observed_at_ms,
            revision,
            format!("storage policy rule evaluation failed: {err}"),
        ),
    }
}

fn audit_devices_domain(
    devices: &[DeviceRecord],
    source: &str,
    observed_at_ms: u64,
    revision: Option<u64>,
) -> DomainAuditResult {
    use linqr::prelude::*;
    match devices.audit(&DeviceRecord::policy()).run() {
        Ok(dev_violations) => {
            let mut findings = Vec::new();
            for (row, violations) in dev_violations {
                for v in violations {
                    if v.code == "DEVICE_DRIVER_HEALTHY" {
                        findings.push(AnomalyFinding {
                            code: v.code,
                            severity: map_rule_severity(v.severity, false),
                            domain: "devices".into(),
                            entity_id: row.id.clone(),
                            summary: format!(
                                "Device `{}` has degraded driver binding (Win32 problem_code={}: {})",
                                row.name, row.problem_code, row.problem_reason
                            ),
                            inspect_cmd: format!("s2 device {}", row.id),
                        });
                    } else if v.code == "DEVICE_LINK_FULL_SPEED" {
                        let detail_suffix = row
                            .link_detail
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                            .map(|d| format!(" [{d}]"))
                            .unwrap_or_default();
                        findings.push(AnomalyFinding {
                            code: v.code,
                            severity: map_rule_severity(v.severity, true),
                            domain: "devices".into(),
                            entity_id: row.id.clone(),
                            summary: format!(
                                "Device `{}` on {:?} negotiated {} Mbps below rated {} Mbps{}",
                                row.name,
                                row.port.connector,
                                row.bus.speed_mbps.unwrap_or(0),
                                row.bus.max_mbps.unwrap_or(0),
                                detail_suffix
                            ),
                            inspect_cmd: "s2 devices where bus.bottlenecked".into(),
                        });
                    }
                }
            }
            DomainAuditResult::available(
                "devices",
                source,
                devices.len(),
                observed_at_ms,
                revision,
                findings,
            )
        }
        Err(err) => DomainAuditResult::unavailable(
            "devices",
            source,
            observed_at_ms,
            revision,
            format!("devices policy rule evaluation failed: {err}"),
        ),
    }
}

fn audit_sockets_domain(
    sockets: &[SocketBinding],
    source: &str,
    observed_at_ms: u64,
    revision: Option<u64>,
) -> DomainAuditResult {
    use linqr::prelude::*;
    match sockets.audit(&SocketBinding::policy()).run() {
        Ok(sock_violations) => {
            let mut findings = Vec::new();
            for (row, violations) in sock_violations {
                for v in violations {
                    let pid_label = row
                        .pid
                        .map_or_else(|| "unprivileged".to_owned(), |p| p.to_string());
                    findings.push(AnomalyFinding {
                        code: v.code,
                        severity: map_rule_severity(v.severity, true),
                        domain: "sockets".into(),
                        entity_id: row.id.clone(),
                        summary: format!(
                            "Sensitive port {}/{:?} ({}, pid {}) is exposed on {:?} ({})",
                            row.port,
                            row.protocol,
                            row.process_name,
                            pid_label,
                            row.exposure,
                            row.local_addr
                        ),
                        inspect_cmd: format!("s2 sockets where port={}", row.port),
                    });
                }
            }
            DomainAuditResult::available(
                "sockets",
                source,
                sockets.len(),
                observed_at_ms,
                revision,
                findings,
            )
        }
        Err(err) => DomainAuditResult::unavailable(
            "sockets",
            source,
            observed_at_ms,
            revision,
            format!("sockets policy rule evaluation failed: {err}"),
        ),
    }
}

fn audit_services_domain(
    services: &[ServiceRecord],
    source: &str,
    observed_at_ms: u64,
    revision: Option<u64>,
) -> DomainAuditResult {
    use linqr::prelude::*;
    match services.audit(&ServiceRecord::policy()).run() {
        Ok(svc_violations) => {
            let mut findings = Vec::new();
            for (row, violations) in svc_violations {
                for v in violations {
                    let meaning_suffix = if row.exit_code_meaning.trim().is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", row.exit_code_meaning)
                    };
                    findings.push(AnomalyFinding {
                        code: v.code,
                        severity: map_rule_severity(v.severity, false),
                        domain: "services".into(),
                        entity_id: row.id.clone(),
                        summary: format!(
                            "Autostart service `{}` ({}) is down with non-zero exit_code={}{}",
                            row.id, row.display_name, row.exit_code, meaning_suffix
                        ),
                        inspect_cmd: format!("s2 service {}", row.id),
                    });
                }
            }
            DomainAuditResult::available(
                "services",
                source,
                services.len(),
                observed_at_ms,
                revision,
                findings,
            )
        }
        Err(err) => DomainAuditResult::unavailable(
            "services",
            source,
            observed_at_ms,
            revision,
            format!("services policy rule evaluation failed: {err}"),
        ),
    }
}

/// Compute `DoctorReport` using compiled `LinqR` `#[rules]` policies with explicit source
/// provenance and observation timestamp.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_doctor_with_provenance(
    hostname: &str,
    source: &str,
    observed_at_ms: u64,
    revision: Option<u64>,
    memory: &[MemoryPool],
    storage: &[StorageVolume],
    devices: &[DeviceRecord],
    sockets: &[SocketBinding],
    services: &[ServiceRecord],
) -> DoctorReport {
    let results = vec![
        audit_memory_domain(memory, source, observed_at_ms, revision),
        audit_storage_domain(storage, source, observed_at_ms, revision),
        audit_devices_domain(devices, source, observed_at_ms, revision),
        audit_sockets_domain(sockets, source, observed_at_ms, revision),
        audit_services_domain(services, source, observed_at_ms, revision),
    ];
    aggregate_doctor_report(hostname, results)
}

/// Compute `DoctorReport` using compiled `LinqR` `#[rules]` policies across all host domains.
pub fn evaluate_doctor(
    hostname: &str,
    memory: &[MemoryPool],
    storage: &[StorageVolume],
    devices: &[DeviceRecord],
    sockets: &[SocketBinding],
    services: &[ServiceRecord],
) -> DoctorReport {
    evaluate_doctor_with_provenance(
        hostname,
        "linqr/rules",
        now_epoch_ms(),
        None,
        memory,
        storage,
        devices,
        sockets,
        services,
    )
}

/// Collects all five required host domains independently, preserving usable findings and reporting
/// any acquisition or rule-evaluation failure as an explicit coverage gap rather than fabricating
/// empty healthy results.
pub fn collect_host_audit(adapter: &dyn PlatformAdapter) -> Result<HostAuditBundle, S2Error> {
    let info = adapter.info();
    let facts = adapter.host_facts()?;
    let source = info.adapter_id.as_str();

    let mut results = Vec::with_capacity(5);

    let mem_ts = now_epoch_ms();
    let memory = match adapter.memory_pools() {
        Ok(rows) => {
            results.push(audit_memory_domain(&rows, source, mem_ts, None));
            rows
        }
        Err(err) => {
            results.push(DomainAuditResult::unavailable(
                "memory",
                source,
                mem_ts,
                None,
                err.to_string(),
            ));
            Vec::new()
        }
    };

    let stor_ts = now_epoch_ms();
    let storage = match adapter.storage_volumes() {
        Ok(rows) => {
            results.push(audit_storage_domain(&rows, source, stor_ts, None));
            rows
        }
        Err(err) => {
            results.push(DomainAuditResult::unavailable(
                "storage",
                source,
                stor_ts,
                None,
                err.to_string(),
            ));
            Vec::new()
        }
    };

    let dev_ts = now_epoch_ms();
    let devices = match adapter.devices() {
        Ok((rows, _)) => {
            results.push(audit_devices_domain(&rows, source, dev_ts, None));
            rows
        }
        Err(err) => {
            results.push(DomainAuditResult::unavailable(
                "devices",
                source,
                dev_ts,
                None,
                err.to_string(),
            ));
            Vec::new()
        }
    };

    let sock_ts = now_epoch_ms();
    let sockets = match adapter.sockets() {
        Ok(rows) => {
            results.push(audit_sockets_domain(&rows, source, sock_ts, None));
            rows
        }
        Err(err) => {
            results.push(DomainAuditResult::unavailable(
                "sockets",
                source,
                sock_ts,
                None,
                err.to_string(),
            ));
            Vec::new()
        }
    };

    let svc_ts = now_epoch_ms();
    let services = match adapter.services(None) {
        Ok(rows) => {
            results.push(audit_services_domain(&rows, source, svc_ts, None));
            rows
        }
        Err(err) => {
            results.push(DomainAuditResult::unavailable(
                "services",
                source,
                svc_ts,
                None,
                err.to_string(),
            ));
            Vec::new()
        }
    };

    let doctor = aggregate_doctor_report(&facts.hostname, results);

    Ok(HostAuditBundle {
        info,
        facts,
        memory,
        storage,
        devices,
        sockets,
        services,
        doctor,
    })
}

pub fn assemble_this_rollup(adapter: &dyn PlatformAdapter) -> Result<ThisRollup, S2Error> {
    let bundle = collect_host_audit(adapter)?;
    let processes = adapter.processes().unwrap_or_default();
    let HostAuditBundle {
        info,
        facts,
        memory,
        storage,
        devices,
        sockets,
        services,
        doctor,
    } = bundle;

    let dram = memory.iter().find(|m| m.medium == MemoryMedium::dram);
    let dram_total_mb = dram.map_or(0, |m| m.total_mb);
    let dram_available_mb = dram.map_or(0, |m| m.available_mb);
    let dram_usage_ratio = dram.map_or(0.0, |m| m.usage_ratio);

    let vram_pools: Vec<&MemoryPool> = memory
        .iter()
        .filter(|m| m.medium == MemoryMedium::vram)
        .collect();
    let vram_total_mb: u64 = vram_pools.iter().map(|m| m.total_mb).sum();
    let vram_available_mb: u64 = vram_pools.iter().map(|m| m.available_mb).sum();

    let gpus: Vec<&DeviceRecord> = devices
        .iter()
        .filter(|d| d.class == DeviceClass::gpu)
        .collect();
    let gpu_primary = gpus
        .iter()
        .max_by_key(|g| g.vram_mb.unwrap_or(0))
        .map(|g| g.name.clone());

    let storage_total_mb: u64 = storage.iter().map(|s| s.total_mb).sum();
    let storage_avail_mb: u64 = storage.iter().map(|s| s.available_mb).sum();

    let services_up = services
        .iter()
        .filter(|s| s.status == ServiceStatus::up)
        .count();
    let listening_sockets = sockets
        .iter()
        .filter(|s| s.state == SocketState::listen)
        .count();
    let wildcard_sockets = sockets
        .iter()
        .filter(|s| s.state == SocketState::listen && s.exposure == s2_spec::ExposureScope::wildcard)
        .count();

    let mut top_anomalies = doctor.findings;
    top_anomalies.truncate(5);

    Ok(ThisRollup {
        target: "this".into(),
        hostname: facts.hostname,
        os_family: facts.os_family,
        os_version: facts.os_version,
        kernel_build: facts.kernel_build,
        arch: facts.arch,
        cpu_brand: facts.cpu_brand,
        physical_cores: facts.physical_cores,
        logical_cpus: facts.logical_cpus,
        cpu_usage_ratio: facts.cpu_usage_ratio,
        uptime_secs: facts.uptime_secs,
        caller_user: info.caller_user,
        elevation: info.elevation,
        capabilities: info.capabilities,
        dram_total_mb,
        dram_available_mb,
        dram_usage_ratio,
        gpu_count: gpus.len(),
        gpu_primary,
        vram_total_mb,
        vram_available_mb,
        storage_volumes: storage.len(),
        storage_total_gb: ((storage_total_mb as f64) / 1024.0 * 10.0).round() / 10.0,
        storage_available_gb: ((storage_avail_mb as f64) / 1024.0 * 10.0).round() / 10.0,
        services_up,
        services_total: services.len(),
        processes_total: processes.len(),
        listening_sockets,
        wildcard_sockets,
        health: doctor.health,
        coverage: doctor.coverage,
        anomaly_count: doctor.anomaly_count,
        top_anomalies,
    })
}

fn infer_init_system(info: &AdapterInfo, os_family: &str) -> String {
    if info.capabilities.iter().any(|c| c == "win32_scm") {
        "scm".to_owned()
    } else if info.capabilities.iter().any(|c| c == "systemd") {
        "systemd".to_owned()
    } else if info.capabilities.iter().any(|c| c == "openrc") {
        "openrc".to_owned()
    } else if info.capabilities.iter().any(|c| c == "runit") {
        "runit".to_owned()
    } else if info.capabilities.iter().any(|c| c == "rc_d") {
        "rc.d".to_owned()
    } else if os_family.eq_ignore_ascii_case("windows") {
        "scm".to_owned()
    } else {
        "unknown".to_owned()
    }
}

fn setup_item_priority(status: SetupItemStatus) -> u8 {
    match status {
        SetupItemStatus::action_needed => 0,
        SetupItemStatus::manual_declarative => 1,
        SetupItemStatus::optional => 2,
        SetupItemStatus::satisfied => 3,
    }
}

fn setup_item_matches_descriptor(desc: &NamespaceDescriptor, item: &SetupCheckItem) -> bool {
    if item.status == SetupItemStatus::satisfied {
        return false;
    }
    let ns_low = desc.namespace.to_ascii_lowercase();
    let id_low = item.id.to_ascii_lowercase();
    let title_low = item.title.to_ascii_lowercase();
    let unlocks_low = item.unlocks.to_ascii_lowercase();

    let is_console_item = id_low == "priv-tty-console"
        || id_low.contains("tty")
        || id_low.contains("console")
        || title_low.contains("console")
        || title_low.contains("vcsa")
        || unlocks_low.contains("system.console");
    let is_clipboard_item = id_low.contains("clipboard") || title_low.contains("clipboard");
    let is_audio_item = id_low.starts_with("audio")
        || id_low.contains("audio")
        || id_low.contains("pipewire")
        || id_low.contains("pulse")
        || id_low.contains("oss")
        || title_low.contains("audio")
        || title_low.contains("pipewire")
        || title_low.contains("pulseaudio")
        || unlocks_low.contains("audio")
        || unlocks_low.contains("aac");
    let is_display_media_item = (id_low.starts_with("media")
        || id_low.contains("ffmpeg")
        || id_low.contains("display")
        || id_low.contains("screen")
        || id_low.contains("desktop")
        || item.category == SetupCategory::media_desktop)
        && !is_clipboard_item
        && !is_console_item
        && !(id_low.starts_with("audio")
            || id_low.contains("pipewire")
            || id_low.contains("pulse")
            || id_low.contains("oss"));
    let is_priv_item = (item.category == SetupCategory::privileges
        || id_low.starts_with("priv")
        || id_low.contains("sudo")
        || id_low.contains("doas")
        || id_low.contains("polkit")
        || id_low.contains("elevation")
        || id_low.contains("uac"))
        && !is_console_item;

    if ns_low.starts_with("system.console") && is_console_item {
        return true;
    }
    if ns_low.starts_with("system.clipboard") && is_clipboard_item {
        return true;
    }
    if ns_low.starts_with("system.audio") && is_audio_item {
        return true;
    }
    if ns_low.starts_with("system.display") && is_display_media_item {
        return true;
    }
    if desc.elevation_required && is_priv_item {
        return true;
    }
    false
}

fn find_applicable_setup_item_id(
    desc: &NamespaceDescriptor,
    setup: Option<&SetupReport>,
) -> Option<String> {
    let report = setup?;
    report
        .items
        .iter()
        .filter(|item| setup_item_matches_descriptor(desc, item))
        .min_by_key(|item| setup_item_priority(item.status))
        .map(|item| item.id.clone())
}

/// Reconciles adapter [`NamespaceDescriptor`]s against active capability policy, caller trust ring,
/// read-only clamp, read-only `setup --check` prerequisites (never auto-applying setup), and
/// backend hardware/session cues so `describe`, `capabilities`, `setup --check`, and `MachineCard`
/// present one consistent truth.
pub fn reconcile_namespace_descriptors(
    mut descriptors: Vec<NamespaceDescriptor>,
    policy: &CapabilityPolicy,
    setup: Option<&SetupReport>,
    caller_ring: TrustRing,
    read_only: bool,
) -> Vec<NamespaceDescriptor> {
    for desc in &mut descriptors {
        // 1. Recompute exposure summary under active policy + read_only clamp.
        desc.exposure = policy.effective_exposure_summary(
            &desc.namespace,
            desc.access,
            desc.kind == NamespaceKind::Stream,
            read_only,
        );

        // 2. Backend hardware / session / implementation cues already present on the descriptor.
        let backend_low = desc.backend.to_ascii_lowercase();
        if backend_low.contains("unsupported") {
            desc.availability.implemented = false;
            if desc.availability.unavailable_reason.is_none() {
                desc.availability.unavailable_reason = Some(format!(
                    "capability `{}` is unsupported by backend `{}`",
                    desc.namespace, desc.backend
                ));
            }
        }
        if backend_low.contains("none") || backend_low.contains("absent") {
            desc.availability.hardware_present = false;
            if desc.availability.unavailable_reason.is_none() {
                desc.availability.unavailable_reason = Some(format!(
                    "backing hardware for `{}` is absent (backend `{}`)",
                    desc.namespace, desc.backend
                ));
            }
        }
        if backend_low.contains("headless") || backend_low.contains("unavailable") {
            desc.availability.session_available = false;
            if desc.availability.unavailable_reason.is_none() {
                desc.availability.unavailable_reason = Some(format!(
                    "interactive session is unavailable for `{}` (backend `{}`)",
                    desc.namespace, desc.backend
                ));
            }
        }

        // 3. Policy evaluation for the descriptor's primary verb (Stream / Run / Read).
        let primary_verb = if desc.kind == NamespaceKind::Stream {
            PolicyVerb::Stream
        } else if desc.access == NamespaceAccess::Exec {
            PolicyVerb::Run
        } else {
            PolicyVerb::Read
        };
        let mut policy_denial_reason = None;
        if let Err(denial) = policy.check(&desc.namespace, primary_verb, caller_ring, read_only) {
            desc.availability.caller_permitted = false;
            policy_denial_reason = Some(denial.message);
        } else if desc.access == NamespaceAccess::Rw
            && let Err(denial) = policy.check(&desc.namespace, PolicyVerb::Read, caller_ring, read_only)
        {
            desc.availability.caller_permitted = false;
            policy_denial_reason = Some(denial.message);
        }

        // 4. Link applicable non-satisfied read-only setup item ID (never auto-applying setup).
        if desc.availability.setup_item_id.is_none() {
            desc.availability.setup_item_id = find_applicable_setup_item_id(desc, setup);
        }

        // 5. Recompute status from the four orthogonal axes and align unavailable_reason.
        desc.availability.recompute_status();
        match desc.availability.status {
            CapabilityStatus::Available => {
                desc.availability.unavailable_reason = None;
            }
            CapabilityStatus::PermissionDenied => {
                if let Some(msg) = policy_denial_reason {
                    desc.availability.unavailable_reason = Some(msg);
                } else if desc.availability.unavailable_reason.is_none() {
                    desc.availability.unavailable_reason = Some(format!(
                        "caller in `{}` ring is not permitted to access `{}`",
                        caller_ring.as_str(),
                        desc.namespace
                    ));
                }
            }
            CapabilityStatus::SessionUnavailable => {
                if desc.availability.unavailable_reason.is_none() {
                    desc.availability.unavailable_reason = Some(format!(
                        "interactive session is unavailable for `{}` (backend `{}`)",
                        desc.namespace, desc.backend
                    ));
                }
            }
            CapabilityStatus::HardwareAbsent => {
                if desc.availability.unavailable_reason.is_none() {
                    desc.availability.unavailable_reason = Some(format!(
                        "backing hardware for `{}` is absent (backend `{}`)",
                        desc.namespace, desc.backend
                    ));
                }
            }
            CapabilityStatus::Unsupported => {
                if desc.availability.unavailable_reason.is_none() {
                    desc.availability.unavailable_reason = Some(format!(
                        "capability `{}` is unsupported on this host",
                        desc.namespace
                    ));
                }
            }
        }
    }
    descriptors
}

/// Assembles a compact, mDNS-TXT-compatible [`MachineCard`] for the local host using default policy.
pub fn assemble_machine_card(
    adapter: &dyn PlatformAdapter,
    mode: CardMode,
    port: u64,
) -> Result<MachineCard, S2Error> {
    let default_policy = CapabilityPolicy::default();
    assemble_machine_card_with_policy(adapter, mode, port, &default_policy)
}

/// Assembles a compact, mDNS-TXT-compatible [`MachineCard`] reconciled against `policy` and
/// read-only `setup --check` prerequisites so advertised `caps` never contradict `capabilities`.
pub fn assemble_machine_card_with_policy(
    adapter: &dyn PlatformAdapter,
    mode: CardMode,
    port: u64,
    policy: &CapabilityPolicy,
) -> Result<MachineCard, S2Error> {
    let HostAuditBundle {
        info,
        facts,
        memory,
        storage,
        devices,
        doctor,
        ..
    } = collect_host_audit(adapter)?;

    let dram_mb = memory
        .iter()
        .find(|m| m.medium == MemoryMedium::dram)
        .map_or(0, |m| m.total_mb);
    let vram_mb: u64 = memory
        .iter()
        .filter(|m| m.medium == MemoryMedium::vram)
        .map(|m| m.total_mb)
        .sum();
    let gpu = devices
        .iter()
        .filter(|d| d.class == DeviceClass::gpu)
        .max_by_key(|g| g.vram_mb.unwrap_or(0))
        .map_or_else(|| "none".to_owned(), |g| g.name.clone());

    let storage_total_mb: u64 = storage.iter().map(|s| s.total_mb).sum();
    let storage_gb = ((storage_total_mb as f64) / 1024.0).round() as u64;

    let buses: BTreeSet<String> = storage.iter().map(|s| format!("{:?}", s.bus)).collect();
    let storage_buses = buses.into_iter().collect::<Vec<_>>().join(",");
    let init = infer_init_system(&info, &facts.os_family);
    let mut cap_entries: Vec<String> = Vec::new();
    let mut cap_seen: BTreeSet<String> = BTreeSet::new();
    for c in &info.capabilities {
        let trimmed = c.trim();
        if !trimmed.is_empty() && cap_seen.insert(trimmed.to_owned()) {
            cap_entries.push(trimmed.to_owned());
        }
    }

    let setup = adapter.setup_check().ok();
    let reconciled = reconcile_namespace_descriptors(
        adapter.namespace_capabilities(),
        policy,
        setup.as_ref(),
        TrustRing::Local,
        false,
    );
    let mut ns_roots: BTreeSet<String> = BTreeSet::new();
    for desc in reconciled {
        if desc.availability.status == CapabilityStatus::Available
            && let Ok(parsed) = NamespacePath::parse(&desc.namespace)
            && let Some(root) = parsed.top_level_namespace()
        {
            ns_roots.insert(root);
        }
    }
    for root in ns_roots {
        if cap_seen.insert(root.clone()) {
            cap_entries.push(root);
        }
    }
    let caps = cap_entries.join(",");
    let anomalies = doctor.anomaly_count as u64;
    let health = doctor.health;
    let coverage = doctor.coverage.state;

    Ok(MachineCard {
        id: facts.hostname,
        address: "127.0.0.1".to_owned(),
        port,
        os: facts.os_family,
        distro: facts.os_version,
        arch: facts.arch,
        init,
        mode,
        cpu_brand: facts.cpu_brand,
        cpu_cores: u64::from(facts.physical_cores),
        cpu_threads: u64::from(facts.logical_cpus),
        dram_mb,
        gpu,
        vram_mb,
        storage_gb,
        storage_buses,
        caps,
        health,
        anomalies,
        coverage,
        trust: CardTrust::Local,
        https_url: String::new(),
    })
}

/// Enriches a locally assembled [`MachineCard`] with cryptographic trust and MeshHttps URL
/// when an active Koi horizontal space summary recognizes this host.
pub fn enrich_machine_card_with_koi(card: &mut MachineCard, koi: &KoiSpaceSummary) {
    if !koi.connected {
        return;
    }
    let is_verified = koi.verified_machines.iter().any(|m| {
        m.eq_ignore_ascii_case(&card.id)
            || (!koi.machine_name.is_empty() && m.eq_ignore_ascii_case(&koi.machine_name))
    });
    if is_verified {
        card.trust = CardTrust::Verified;
    }
    if let Some(ref url) = koi.s2_https_url
        && !url.trim().is_empty()
    {
        card.https_url = url.clone();
    }
}

/// Captures a point-in-time [`HostSnapshot`] for drift comparison via `s2 diff <path>`.
pub fn capture_host_snapshot(adapter: &dyn PlatformAdapter) -> Result<HostSnapshot, S2Error> {
    let HostAuditBundle {
        facts,
        memory,
        sockets,
        services,
        doctor,
        ..
    } = collect_host_audit(adapter)?;
    let processes = adapter.processes().unwrap_or_default();

    let timestamp_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64);

    let dram_used_mb = memory
        .iter()
        .find(|m| m.medium == MemoryMedium::dram)
        .map_or(0, |m| m.used_mb);
    let vram_used_mb: u64 = memory
        .iter()
        .filter(|m| m.medium == MemoryMedium::vram)
        .map(|m| m.used_mb)
        .sum();

    let socket_set: BTreeSet<String> = sockets
        .iter()
        .map(|s| {
            format!(
                "{:?} {}:{} ({})",
                s.protocol, s.local_addr, s.port, s.process_name
            )
        })
        .collect();
    let sockets_list: Vec<String> = socket_set.into_iter().collect();

    let services_map: BTreeMap<String, String> = services
        .into_iter()
        .map(|s| (s.id, format!("{:?}", s.status)))
        .collect();

    let process_names: BTreeMap<u64, String> = processes
        .into_iter()
        .map(|p| (p.id, p.name))
        .collect();

    let anomaly_set: BTreeSet<String> = doctor
        .findings
        .into_iter()
        .map(|f| format!("{}:{}:{}", f.domain, f.code, f.entity_id))
        .collect();
    let anomaly_keys: Vec<String> = anomaly_set.into_iter().collect();

    Ok(HostSnapshot {
        timestamp_ms,
        hostname: facts.hostname,
        dram_used_mb,
        vram_used_mb,
        sockets: sockets_list,
        services: services_map,
        process_names,
        anomaly_keys,
    })
}

static FIXTURE_DISPLAY_FRAME: AtomicU64 = AtomicU64::new(0);

/// Deterministic Stage-1 hardware fixture adapter for unit and conformance tests.
pub struct FixtureAdapter;

impl PlatformAdapter for FixtureAdapter {
    fn info(&self) -> AdapterInfo {
        AdapterInfo {
            adapter_id: "fixture/windows-sim".into(),
            os_family: "windows".into(),
            arch: "x86_64".into(),
            caller_user: "leo".into(),
            elevation: ElevationLevel::standard,
            capabilities: vec![
                "dxgi_vram".into(),
                "win32_scm".into(),
                "setupapi_topology".into(),
                "iphelper_sockets".into(),
                "ntfs_vss".into(),
            ],
        }
    }

    fn host_facts(&self) -> Result<HostFacts, S2Error> {
        Ok(HostFacts {
            hostname: "node-zero".into(),
            os_family: "windows".into(),
            os_version: "Windows 11 Pro".into(),
            kernel_build: "26100".into(),
            arch: "x86_64".into(),
            cpu_brand: "AMD Ryzen 9 7950X".into(),
            physical_cores: 16,
            logical_cpus: 32,
            cpu_usage_ratio: 0.14,
            uptime_secs: 86_400,
        })
    }

    fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
        Ok(vec![
            MemoryPool::from_atom(RawMemoryPoolAtom {
                id: "dram-system".into(),
                name: "System Physical DRAM".into(),
                medium: MemoryMedium::dram,
                adapter: "system".into(),
                total_mb: 65_536,
                used_mb: 24_576,
                available_mb: 40_960,
            }),
            MemoryPool::from_atom(RawMemoryPoolAtom {
                id: "vram-gpu-0".into(),
                name: "NVIDIA GeForce RTX 4090 Dedicated VRAM".into(),
                medium: MemoryMedium::vram,
                adapter: "NVIDIA GeForce RTX 4090".into(),
                total_mb: 24_576,
                used_mb: 4_096,
                available_mb: 20_480,
            }),
            MemoryPool::from_atom(RawMemoryPoolAtom {
                id: "shared-gpu-0".into(),
                name: "NVIDIA GeForce RTX 4090 Shared System Aperture".into(),
                medium: MemoryMedium::shared_gpu,
                adapter: "NVIDIA GeForce RTX 4090".into(),
                total_mb: 32_768,
                used_mb: 512,
                available_mb: 32_256,
            }),
        ])
    }

    fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
        Ok(vec![StorageVolume::from_atom(RawStorageVolumeAtom {
            id: "c".into(),
            mount: "C:\\".into(),
            label: "System".into(),
            filesystem: "NTFS".into(),
            bus: BusFamily::nvme,
            removable: false,
            readonly: false,
            total_mb: 1_953_514,
            available_mb: 912_400,
        })])
    }

    fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
        let devs = vec![
            DeviceRecord::from_atom(RawDeviceAtom {
                id: "gpu-0".into(),
                parent_id: None,
                name: "NVIDIA GeForce RTX 4090".into(),
                class: DeviceClass::gpu,
                vendor: "NVIDIA".into(),
                bus_family: BusFamily::pci,
                port_form: PortForm::card_edge,
                present_driver: true,
                problem_code: 0,
                speed_mbps: Some(32_000),
                max_mbps: Some(32_000),
                link_detail: Some("PCIe Gen4 x16".into()),
                vram_mb: Some(24_576),
                driver_service: Some("nvlddmkm".into()),
                driver_version: Some("32.0.15.6636".into()),
                driver_date: Some("2025-12-03".into()),
                export_target: Some("memory/vram-gpu-0".into()),
                native_instance_id: "PCI\\VEN_10DE&DEV_2684".into(),
            }),
            DeviceRecord::from_atom(RawDeviceAtom {
                id: "disk-ctrl-0".into(),
                parent_id: None,
                name: "Standard NVM Express Controller".into(),
                class: DeviceClass::storage,
                vendor: "Samsung".into(),
                bus_family: BusFamily::nvme,
                port_form: PortForm::m2,
                present_driver: true,
                problem_code: 0,
                speed_mbps: Some(64_000),
                max_mbps: Some(64_000),
                link_detail: Some("PCIe Gen4 x4".into()),
                vram_mb: None,
                driver_service: Some("stornvme".into()),
                driver_version: Some("10.0.26100.1882".into()),
                driver_date: Some("2024-06-21".into()),
                export_target: None,
                native_instance_id: "PCI\\VEN_144D&DEV_A80C".into(),
            }),
            DeviceRecord::from_atom(RawDeviceAtom {
                id: "disk-1".into(),
                parent_id: Some("disk-ctrl-0".into()),
                name: "Samsung SSD 990 PRO 2TB".into(),
                class: DeviceClass::storage,
                vendor: "Samsung".into(),
                bus_family: BusFamily::nvme,
                port_form: PortForm::m2,
                present_driver: true,
                problem_code: 0,
                speed_mbps: Some(64_000),
                max_mbps: Some(64_000),
                link_detail: Some("PCIe Gen4 x4".into()),
                vram_mb: None,
                driver_service: Some("disk".into()),
                driver_version: Some("10.0.26100.1882".into()),
                driver_date: Some("2024-06-21".into()),
                export_target: Some("storage/c".into()),
                native_instance_id: "SCSI\\DISK&VEN_NVME&PROD_SAMSUNG_SSD_990".into(),
            }),
            DeviceRecord::from_atom(RawDeviceAtom {
                id: "usb-ssd-1".into(),
                parent_id: None,
                name: "Portable NVMe USB-C Enclosure".into(),
                class: DeviceClass::storage,
                vendor: "Realtek".into(),
                bus_family: BusFamily::usb,
                port_form: PortForm::type_c,
                present_driver: true,
                problem_code: 0,
                speed_mbps: Some(480),
                max_mbps: Some(10_000),
                link_detail: Some("USB 2.0 (480 / 10000 Mbps)".into()),
                vram_mb: None,
                driver_service: Some("USBSTOR".into()),
                driver_version: Some("10.0.26100.1882".into()),
                driver_date: Some("2024-06-21".into()),
                export_target: Some("storage/e".into()),
                native_instance_id: "USB\\VID_0BDA&PID_9210".into(),
            }),
            DeviceRecord::from_atom(RawDeviceAtom {
                id: "net-0".into(),
                parent_id: None,
                name: "Realtek PCIe 2.5GbE Family Controller".into(),
                class: DeviceClass::net,
                vendor: "Realtek".into(),
                bus_family: BusFamily::pci,
                port_form: PortForm::card_edge,
                present_driver: true,
                problem_code: 0,
                speed_mbps: Some(1_000),
                max_mbps: Some(2_500),
                link_detail: Some("1000 / 2500 Mbps".into()),
                vram_mb: None,
                driver_service: Some("rt25cx21".into()),
                driver_version: Some("1125.16.1123.2024".into()),
                driver_date: Some("2024-11-23".into()),
                export_target: None,
                native_instance_id: "PCI\\VEN_10EC&DEV_8125".into(),
            }),
        ];
        let exports = vec![
            DeviceExport {
                id: "exp-0".into(),
                device_id: "gpu-0".into(),
                domain: "memory".into(),
                target_id: "vram-gpu-0".into(),
            },
            DeviceExport {
                id: "exp-1".into(),
                device_id: "disk-1".into(),
                domain: "storage".into(),
                target_id: "c".into(),
            },
            DeviceExport {
                id: "exp-2".into(),
                device_id: "usb-ssd-1".into(),
                domain: "storage".into(),
                target_id: "e".into(),
            },
        ];
        Ok((devs, exports))
    }

    fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
        let all = vec![
            ServiceRecord::from_atom(RawServiceAtom {
                id: "RpcSs".into(),
                display_name: "Remote Procedure Call (RPC)".into(),
                description: "The RPCSS service is the Service Control Manager for COM and DCOM servers.".into(),
                status: ServiceStatus::up,
                start_mode: ServiceStartMode::auto,
                service_kind: ServiceKind::shared_process,
                pid: Some(980),
                can_stop: false,
                exit_code: 0,
                exit_code_meaning: String::new(),
                trigger_started: false,
                recovery_action: ServiceRecoveryAction::reboot,
                depends_on_count: 0,
                dependents_running: 1,
                working_set_mb: 28,
                listening_ports: 1,
                exposure: ServiceExposure::wildcard,
                binary_path: "C:\\Windows\\System32\\svchost.exe -k rpcss -p".into(),
                account: "NT AUTHORITY\\NetworkService".into(),
                caller_elevated: false,
            }),
            ServiceRecord::from_atom(RawServiceAtom {
                id: "EventLog".into(),
                display_name: "Windows Event Log".into(),
                description: "Manages system and structured operational event logs.".into(),
                status: ServiceStatus::up,
                start_mode: ServiceStartMode::auto,
                service_kind: ServiceKind::shared_process,
                pid: Some(1420),
                can_stop: true,
                exit_code: 0,
                exit_code_meaning: String::new(),
                trigger_started: false,
                recovery_action: ServiceRecoveryAction::restart,
                depends_on_count: 0,
                dependents_running: 0,
                working_set_mb: 34,
                listening_ports: 0,
                exposure: ServiceExposure::none,
                binary_path: "C:\\Windows\\System32\\svchost.exe -k LocalServiceNetworkRestricted".into(),
                account: "NT AUTHORITY\\LocalService".into(),
                caller_elevated: false,
            }),
            ServiceRecord::from_atom(RawServiceAtom {
                id: "Dhcp".into(),
                display_name: "DHCP Client".into(),
                description: "Registers and updates IP addresses and DNS records for this host.".into(),
                status: ServiceStatus::up,
                start_mode: ServiceStartMode::auto,
                service_kind: ServiceKind::shared_process,
                pid: Some(1512),
                can_stop: true,
                exit_code: 0,
                exit_code_meaning: String::new(),
                trigger_started: false,
                recovery_action: ServiceRecoveryAction::restart,
                depends_on_count: 1,
                dependents_running: 0,
                working_set_mb: 18,
                listening_ports: 1,
                exposure: ServiceExposure::lan,
                binary_path: "C:\\Windows\\System32\\svchost.exe -k LocalServiceNetworkRestricted".into(),
                account: "NT AUTHORITY\\LocalService".into(),
                caller_elevated: false,
            }),
            ServiceRecord::from_atom(RawServiceAtom {
                id: "Spooler".into(),
                display_name: "Print Spooler".into(),
                description: "Spools print jobs and handles interaction with the printer.".into(),
                status: ServiceStatus::down,
                start_mode: ServiceStartMode::auto,
                service_kind: ServiceKind::own_process,
                pid: None,
                can_stop: false,
                exit_code: 1067,
                exit_code_meaning: "ERROR_PROCESS_ABORTED: The process terminated unexpectedly".into(),
                trigger_started: false,
                recovery_action: ServiceRecoveryAction::restart,
                depends_on_count: 1,
                dependents_running: 0,
                working_set_mb: 0,
                listening_ports: 0,
                exposure: ServiceExposure::none,
                binary_path: "C:\\Windows\\System32\\spoolsv.exe".into(),
                account: "LocalSystem".into(),
                caller_elevated: false,
            }),
        ];
        if let Some(k) = point_key {
            Ok(all
                .into_iter()
                .filter(|s| s.id.eq_ignore_ascii_case(k))
                .collect())
        } else {
            Ok(all)
        }
    }

    fn service_dependencies(&self) -> Result<Vec<ServiceDependency>, S2Error> {
        Ok(vec![
            ServiceDependency {
                id: "dep-0".into(),
                service_id: "Dhcp".into(),
                target_id: "RpcSs".into(),
                relation: DependencyRelation::Required,
            },
            ServiceDependency {
                id: "dep-1".into(),
                service_id: "Spooler".into(),
                target_id: "RpcSs".into(),
                relation: DependencyRelation::Required,
            },
        ])
    }

    fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
        Ok(vec![ProcessRecord::from_atom(RawProcessAtom {
            pid: 4242,
            parent_pid: 1000,
            name: "s2.exe".into(),
            working_set_mb: 12,
            private_mb: 8,
            threads: 4,
            exe_path: "E:\\repo\\github\\sylin-org\\s2\\target\\debug\\s2.exe".into(),
            host_total_dram_mb: 65_536,
        })])
    }

    fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
        Ok(vec![
            SocketBinding::from_atom(RawSocketAtom {
                protocol: SocketProto::tcp,
                local_addr: "127.0.0.1".into(),
                port: 7722,
                state: SocketState::listen,
                pid: Some(4242),
                process_name: "s2.exe".into(),
            }),
            SocketBinding::from_atom(RawSocketAtom {
                protocol: SocketProto::tcp,
                local_addr: "0.0.0.0".into(),
                port: 5432,
                state: SocketState::listen,
                pid: Some(8800),
                process_name: "postgres.exe".into(),
            }),
        ])
    }

    fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
        Ok(vec![
            MetricSample::new("cpu.total", "compute", 0.14, 14.0, 100.0, "%", "16C/32T active compute load"),
            MetricSample::new(
                "memory.dram",
                "memory",
                round_ratio(24_576, 65_536),
                24_576.0,
                65_536.0,
                "MiB",
                "Physical DRAM utilization",
            ),
            MetricSample::new(
                "gpu.vram",
                "gpu",
                round_ratio(4_096, 24_576),
                4_096.0,
                24_576.0,
                "MiB",
                "Primary GPU dedicated VRAM utilization",
            ),
        ])
    }

    fn service_verb(
        &self,
        id: &str,
        verb: ServiceVerb,
        dry_run: bool,
    ) -> Result<MutationReceipt, S2Error> {
        let svcs = self.services(Some(id))?;
        let Some(svc) = svcs.first() else {
            return Err(S2Error::NotFound {
                domain: "services".into(),
                id: id.to_owned(),
            });
        };
        let expected = verb.expected_post_state_label().to_owned();
        let pre_status = match verb {
            ServiceVerb::enable | ServiceVerb::disable => format!("{:?}", svc.start_mode),
            ServiceVerb::start | ServiceVerb::stop | ServiceVerb::restart => {
                format!("{:?}", svc.status)
            }
        };
        let native_action = match verb {
            ServiceVerb::start => format!("sc.exe start {}", svc.id),
            ServiceVerb::stop => format!("sc.exe stop {}", svc.id),
            ServiceVerb::restart => format!("sc.exe stop {} && sc.exe start {}", svc.id, svc.id),
            ServiceVerb::enable => format!("sc.exe config {} start= auto", svc.id),
            ServiceVerb::disable => format!("sc.exe config {} start= disabled", svc.id),
        };
        let inspect_native = format!("sc.exe qc {}", svc.id);

        let impact = if matches!(
            verb,
            ServiceVerb::stop | ServiceVerb::restart | ServiceVerb::disable
        ) {
            match (self.services(None), self.service_dependencies()) {
                (Ok(all_services), Ok(deps)) => {
                    plan_service_impact(&svc.id, verb, &all_services, Ok(&deps))
                }
                (Err(err), _) | (_, Err(err)) => {
                    plan_service_impact(&svc.id, verb, &[], Err(err.to_string()))
                }
            }
        } else {
            plan_service_impact(&svc.id, verb, &[], Ok(&[]))
        };
        let blast_radius: Vec<String> = impact.primary_confirmed().to_vec();
        let blast_radius_count = blast_radius.len();
        let blast_suffix = impact
            .summary_clause()
            .map(|clause| format!("; {clause}"))
            .unwrap_or_default();

        if dry_run {
            return Ok(MutationReceipt {
                domain: "services".into(),
                entity_id: svc.id.clone(),
                verb: verb.as_str().into(),
                dry_run: true,
                outcome: ReceiptOutcome::planned_dry_run,
                converged: false,
                backend: "fixture/win32-scm".into(),
                elevation_required: svc.elevation_required,
                pre_status: pre_status.clone(),
                post_status: pre_status,
                expected_status: expected,
                elapsed_ms: 0,
                blast_radius_count,
                blast_radius,
                impact: Some(impact),
                horizontal_routes: Vec::new(),
                message: format!(
                    "Dry-run plan: would invoke Win32 SCM `{}` on `{}` ({}){}",
                    verb.as_str(),
                    svc.id,
                    if svc.elevation_required {
                        "requires administrator elevation"
                    } else {
                        "authorized under current token"
                    },
                    blast_suffix
                ),
                native_action,
                inspect_native,
            });
        }
        Ok(MutationReceipt {
            domain: "services".into(),
            entity_id: svc.id.clone(),
            verb: verb.as_str().into(),
            dry_run: false,
            outcome: ReceiptOutcome::elevation_required,
            converged: false,
            backend: "fixture/win32-scm".into(),
            elevation_required: true,
            pre_status: pre_status.clone(),
            post_status: pre_status,
            expected_status: expected,
            elapsed_ms: 1,
            blast_radius_count,
            blast_radius,
            impact: Some(impact),
            horizontal_routes: Vec::new(),
            message: format!(
                "Caller is running with standard token; mutating Win32 SCM system services requires elevation.{blast_suffix}"
            ),
            native_action,
            inspect_native,
        })
    }

    fn namespace_capabilities(&self) -> Vec<NamespaceDescriptor> {
        let mut caps = wave1_namespace_descriptors(
            "fixture/wasapi",
            "fixture/win32-dwm",
            "fixture/win32-w32time",
            "fixture/win32-clipboard",
        );
        caps.extend(display_namespace_descriptors("fixture/display"));
        caps.extend(console_descriptors("fixture/vcsa+vcsu", true, None, None));
        caps.push(system_name_descriptor("fixture/hostname"));
        caps.extend(power_namespace_descriptors("fixture/power", true));
        caps.extend(session_namespace_descriptors("fixture/session", true));
        caps.extend(substrate_namespace_descriptors("fixture/substrate", true));
        caps.extend(packages_namespace_descriptors("fixture/packages", true, true));
        caps.extend(update_namespace_descriptors("fixture/update", true));
        caps.push(system_events_descriptor("fixture/events"));
        caps
    }

    fn power_status(&self) -> Result<PowerStatus, S2Error> {
        Ok(PowerStatus {
            reboot_required: true,
            reboot_reasons: vec!["Pending fixture kernel update (6.12 -> 6.13)".into()],
            supports_suspend: true,
            wol_nics: vec![WolNicInfo {
                interface: "eth0".into(),
                mac: "aa:bb:cc:dd:ee:01".into(),
                ipv4_broadcast: Some("192.168.1.255".into()),
                wol_capable: Some(true),
                wol_enabled: Some(true),
                detail: Some("Wake-on: g (MagicPacket)".into()),
            }],
            pending_action: None,
        })
    }

    fn power_action(
        &self,
        action: &str,
        delay_secs: u64,
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let native = match action {
            "reboot" => format!("fixture-reboot --delay={delay_secs}s"),
            "shutdown" => format!("fixture-shutdown --delay={delay_secs}s"),
            "suspend" => "fixture-suspend".into(),
            "cancel" => "fixture-cancel".into(),
            other => {
                return Err(S2Error::CapabilityUnavailable {
                    namespace: format!("system.power.{other}"),
                    host: "node-zero".into(),
                    reason: format!("unknown power action `{other}`"),
                    siblings: Vec::new(),
                });
            }
        };
        Ok(NamespaceReceipt {
            namespace: format!("system.power.{action}"),
            verb: "run".into(),
            dry_run,
            outcome: if dry_run {
                "planned_dry_run".into()
            } else {
                "applied".into()
            },
            backend: "fixture/power".into(),
            elevation_required: matches!(action, "reboot" | "shutdown" | "cancel"),
            elapsed_ms: 0,
            previous: None,
            current: Some(serde_json::json!({ "action": action, "delay_secs": delay_secs })),
            message: if dry_run {
                format!("[dry-run] Would execute `{action}` (delay={delay_secs}s) on `node-zero`.")
            } else {
                format!("Scheduled `{action}` (delay={delay_secs}s) on `node-zero`.")
            },
            native_action: Some(native),
            inspect_cmd: Some("s2 get power".into()),
        })
    }

    fn session_overview(&self) -> Result<SessionOverview, S2Error> {
        Ok(SessionOverview {
            active_count: 1,
            primary_user: Some("alice".into()),
            uptime_secs: Some(3_720),
            started_at_ms: Some(1_700_000_000_000),
            locked: Some(false),
            lock_supported: true,
            sessions: vec![SessionEntry {
                id: "1".into(),
                user: "alice".into(),
                session_type: "desktop".into(),
                seat: Some("seat0".into()),
                tty: Some("tty2".into()),
                state: "active".into(),
                uptime_secs: 3_720,
                started_at_ms: Some(1_700_000_000_000),
                locked: Some(false),
                remote: false,
            }],
        })
    }

    fn session_lock(&self, dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        Ok(NamespaceReceipt {
            namespace: "system.session.lock".into(),
            verb: "run".into(),
            dry_run,
            outcome: if dry_run {
                "planned_dry_run".into()
            } else {
                "applied".into()
            },
            backend: "fixture/session".into(),
            elevation_required: false,
            elapsed_ms: 0,
            previous: Some(serde_json::json!(false)),
            current: Some(serde_json::json!(true)),
            message: if dry_run {
                "[dry-run] Would lock active desktop session for `alice`.".into()
            } else {
                "Locked active desktop session for `alice`.".into()
            },
            native_action: Some("fixture-lock-session".into()),
            inspect_cmd: Some("s2 get session".into()),
        })
    }

    fn substrate_supervisor(&self) -> (String, bool) {
        ("fixture-supervisor (s2)".into(), true)
    }

    fn substrate_restart(&self, dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        Ok(NamespaceReceipt {
            namespace: "system.substrate.restart".into(),
            verb: "run".into(),
            dry_run,
            outcome: if dry_run {
                "planned_dry_run".into()
            } else {
                "applied".into()
            },
            backend: "fixture/substrate".into(),
            elevation_required: true,
            elapsed_ms: 0,
            previous: None,
            current: Some(serde_json::json!({ "supervisor": "fixture-supervisor (s2)" })),
            message: if dry_run {
                "[dry-run] Would restart S² substrate via `fixture-supervisor (s2)`.".into()
            } else {
                "Scheduled S² substrate restart via `fixture-supervisor (s2)`.".into()
            },
            native_action: Some("fixture-supervisor restart s2".into()),
            inspect_cmd: Some("s2 get substrate".into()),
        })
    }

    fn package_managers(&self) -> Result<Vec<PackageManagerInfo>, S2Error> {
        Ok(vec![PackageManagerInfo {
            name: "apt".into(),
            paradigm: PackageParadigm::Imperative,
            supports_query: true,
            supports_updates_check: true,
            supports_upgrade: true,
            supports_install_remove: true,
            detail: Some("Fixture imperative package manager".into()),
        }])
    }

    fn namespace_packages(&self) -> Result<Vec<PackageRecord>, S2Error> {
        Ok(vec![
            PackageRecord {
                id: "apt:openssl".into(),
                name: "openssl".into(),
                version: "3.0.13-1ubuntu3.4".into(),
                available_version: Some("3.0.13-1ubuntu3.5".into()),
                manager: "apt".into(),
                arch: "amd64".into(),
                summary: "Secure Sockets Layer toolkit".into(),
                update_available: true,
                security: true,
                origin: "system".into(),
            },
            PackageRecord {
                id: "apt:ripgrep".into(),
                name: "ripgrep".into(),
                version: "14.1.0-1".into(),
                available_version: None,
                manager: "apt".into(),
                arch: "amd64".into(),
                summary: "Recursively searches directories for a regex pattern".into(),
                update_available: false,
                security: false,
                origin: "explicit".into(),
            },
        ])
    }

    fn namespace_package_updates(&self) -> Result<Vec<PackageRecord>, S2Error> {
        Ok(self
            .namespace_packages()?
            .into_iter()
            .filter(|p| p.update_available)
            .collect())
    }

    fn package_action(
        &self,
        action: &str,
        args: &[String],
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let pkg_arg = match action {
            "install" | "remove" => {
                let raw = args.first().map(String::as_str).unwrap_or("");
                Some(validate_package_name(raw).map_err(|message| S2Error::Parse {
                    message,
                    hint: format!("Example: `s2 run packages.{action} ripgrep --dry-run`."),
                })?)
            }
            "refresh" | "upgrade" => None,
            other => {
                return Err(S2Error::CapabilityUnavailable {
                    namespace: format!("system.packages.{other}"),
                    host: "node-zero".into(),
                    reason: format!("unknown package action `{other}`"),
                    siblings: Vec::new(),
                });
            }
        };
        let native = match (action, pkg_arg.as_deref()) {
            ("refresh", _) => "apt-get update".into(),
            ("upgrade", _) => "apt-get -y upgrade".into(),
            ("install", Some(p)) => format!("apt-get -y install {p}"),
            ("remove", Some(p)) => format!("apt-get -y remove {p}"),
            _ => unreachable!(),
        };
        Ok(NamespaceReceipt {
            namespace: format!("system.packages.{action}"),
            verb: "run".into(),
            dry_run,
            outcome: if dry_run {
                "planned_dry_run".into()
            } else {
                "applied".into()
            },
            backend: "fixture/packages".into(),
            elevation_required: true,
            elapsed_ms: 0,
            previous: None,
            current: Some(serde_json::json!({ "action": action, "package": pkg_arg })),
            message: if dry_run {
                format!("[dry-run] Would execute `{native}` on `node-zero`.")
            } else {
                format!("Executed `{native}` on `node-zero`.")
            },
            native_action: Some(native),
            inspect_cmd: Some("s2 packages.updates".into()),
        })
    }

    fn system_update_status(&self) -> Result<SystemUpdateStatus, S2Error> {
        Ok(SystemUpdateStatus {
            auto_update_enabled: Some(true),
            auto_update_schedule: Some("apt-daily-upgrade.timer (daily)".into()),
            state: "idle".into(),
            last_run_at_ms: Some(1_700_000_000_000),
            last_outcome: "ok".into(),
            tracks: vec!["os".into(), "packages".into(), "firmware".into()],
            pending_software_count: 1,
            pending_security_count: 1,
            pending_firmware_count: 0,
            firmware_updates: Vec::new(),
            reboot_required: true,
            supports_run: true,
            detail: Some("Fixture update orchestrator ready".into()),
            active_job: None,
        })
    }

    fn system_update_check(&self, dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        Ok(NamespaceReceipt {
            namespace: "system.update.check".into(),
            verb: "run".into(),
            dry_run,
            outcome: if dry_run {
                "planned_dry_run".into()
            } else {
                "applied".into()
            },
            backend: "fixture/update".into(),
            elevation_required: false,
            elapsed_ms: 0,
            previous: None,
            current: Some(serde_json::json!({
                "pending_software_count": 1,
                "pending_security_count": 1,
                "pending_firmware_count": 0
            })),
            message: if dry_run {
                "[dry-run] Would check software and firmware update feeds on `node-zero`.".into()
            } else {
                "Checked software and firmware update feeds: 1 software (1 security), 0 firmware pending."
                    .into()
            },
            native_action: Some("apt-get update && fwupdmgr get-updates --json".into()),
            inspect_cmd: Some("s2 get update".into()),
        })
    }

    fn system_update_run(
        &self,
        scope: UpdateScope,
        auto_reboot: bool,
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        Ok(NamespaceReceipt {
            namespace: "system.update.run".into(),
            verb: "run".into(),
            dry_run,
            outcome: if dry_run {
                "planned_dry_run".into()
            } else {
                "started".into()
            },
            backend: "fixture/update".into(),
            elevation_required: true,
            elapsed_ms: 0,
            previous: None,
            current: Some(serde_json::json!({
                "job_id": "upd-fixture-1",
                "scope": scope.as_str(),
                "auto_reboot": auto_reboot,
                "state": if dry_run { "idle" } else { "applying" }
            })),
            message: if dry_run {
                format!(
                    "[dry-run] Would start async system update (scope={}, reboot={}) on `node-zero`.",
                    scope.as_str(),
                    if auto_reboot { "if_needed" } else { "never" }
                )
            } else {
                format!(
                    "Started async system update job `upd-fixture-1` (scope={}); follow with `s2 watch update`.",
                    scope.as_str()
                )
            },
            native_action: Some(format!("fixture-update --scope={}", scope.as_str())),
            inspect_cmd: Some("s2 watch update".into()),
        })
    }

    fn namespace_console_vts(&self) -> Result<Vec<ConsoleVtRecord>, S2Error> {
        Ok(vec![
            ConsoleVtRecord {
                id: "tty1".into(),
                index: 1,
                active: true,
                cols: 80,
                rows: 25,
                cursor_x: 17,
                cursor_y: 4,
                unicode: true,
                readable: true,
                device_path: "/dev/vcsa1".into(),
            },
            ConsoleVtRecord {
                id: "tty2".into(),
                index: 2,
                active: false,
                cols: 80,
                rows: 25,
                cursor_x: 0,
                cursor_y: 1,
                unicode: true,
                readable: true,
                device_path: "/dev/vcsa2".into(),
            },
        ])
    }

    fn namespace_console_screen(&self, vt_key: Option<&str>) -> Result<ConsoleScreen, S2Error> {
        let target = vt_key.map(|k| k.trim().to_ascii_lowercase());
        match target.as_deref() {
            None | Some("tty1") | Some("1") => Ok(ConsoleScreen {
                id: "tty1".into(),
                index: 1,
                active: true,
                cols: 80,
                rows: 25,
                cursor_x: 17,
                cursor_y: 4,
                unicode: true,
                has_color: true,
                lines: vec![
                    "┌────────────────────────────────────────────────────────────┐".into(),
                    "│  node-zero • S² Semantic Substrate Console (tty1)          │".into(),
                    "└────────────────────────────────────────────────────────────┘".into(),
                    "[ OK ] Started s2d.service — Semantic Substrate Daemon.".into(),
                    "node-zero login: ".into(),
                ],
                ansi_lines: vec![
                    "\x1b[96;40m┌────────────────────────────────────────────────────────────┐\x1b[0m".into(),
                    "\x1b[96;40m│\x1b[0m  node-zero • S² Semantic Substrate Console (tty1)          \x1b[96;40m│\x1b[0m".into(),
                    "\x1b[96;40m└────────────────────────────────────────────────────────────┘\x1b[0m".into(),
                    "[\x1b[92;40m OK \x1b[0m] Started s2d.service — Semantic Substrate Daemon.".into(),
                    "\x1b[97;40mnode-zero login: \x1b[0m".into(),
                ],
                observed_at_ms: now_epoch_ms(),
            }),
            Some("tty2") | Some("2") => Ok(ConsoleScreen {
                id: "tty2".into(),
                index: 2,
                active: false,
                cols: 80,
                rows: 25,
                cursor_x: 0,
                cursor_y: 1,
                unicode: true,
                has_color: false,
                lines: vec![
                    "node-zero tty2 — idle getty".into(),
                    String::new(),
                ],
                ansi_lines: Vec::new(),
                observed_at_ms: now_epoch_ms(),
            }),
            Some(_) => Err(S2Error::NotFound {
                domain: "system.console.vts".into(),
                id: vt_key.unwrap_or("").to_owned(),
            }),
        }
    }

    fn namespace_display_monitors(&self) -> Result<Vec<DisplayMonitorRecord>, S2Error> {
        Ok(vec![
            DisplayMonitorRecord {
                id: "mon-1".into(),
                native_id: "\\\\.\\DISPLAY1".into(),
                name: "Dell U2723QE (Primary)".into(),
                width: 1920,
                height: 1080,
                x: 0,
                y: 0,
                refresh_hz: 144,
                scale: 1.0,
                primary: true,
            },
            DisplayMonitorRecord {
                id: "mon-2".into(),
                native_id: "\\\\.\\DISPLAY2".into(),
                name: "LG UltraGear 27GP850".into(),
                width: 2560,
                height: 1440,
                x: 1920,
                y: 0,
                refresh_hz: 60,
                scale: 1.25,
                primary: false,
            },
        ])
    }

    fn capture_display_screenshot(
        &self,
        monitor_key: Option<&str>,
        opts: DisplayCaptureOptions,
    ) -> Result<RawDisplayImage, S2Error> {
        let monitors = self.namespace_display_monitors()?;
        let mon = if let Some(key) = monitor_key {
            monitors
                .into_iter()
                .find(|m| m.id.eq_ignore_ascii_case(key))
                .ok_or_else(|| S2Error::NotFound {
                    domain: "system.display.monitors".into(),
                    id: key.to_owned(),
                })?
        } else {
            monitors
                .into_iter()
                .find(|m| m.primary)
                .ok_or_else(|| S2Error::NotFound {
                    domain: "system.display.monitors".into(),
                    id: "primary".into(),
                })?
        };

        let (w, h) = if let Some(target_w) = opts.width {
            let valid_w = DisplayCaptureOptions::validate_width(target_w).map_err(|message| {
                S2Error::Parse {
                    message,
                    hint: "Specify width between 32 and 3840 pixels (e.g. `width=320`).".into(),
                }
            })?;
            let dst_h = ((u64::from(valid_w) * u64::from(mon.height) + u64::from(mon.width) / 2)
                / u64::from(mon.width))
            .max(1) as u32;
            (valid_w, dst_h)
        } else {
            (640, 360)
        };

        let frame_idx = FIXTURE_DISPLAY_FRAME.fetch_add(1, Ordering::Relaxed);
        let shift = ((frame_idx.wrapping_mul(29)) % 256) as u32;
        let mon_seed: u32 = if mon.id == "mon-2" { 96 } else { 24 };

        let mut rgb = Vec::with_capacity((w as usize) * (h as usize) * 3);
        let w_denom = w.max(1);
        let h_denom = h.max(1);
        for y in 0..h {
            for x in 0..w {
                let checker = (((x + shift) / 16) + ((y + shift / 2) / 16)).is_multiple_of(2);
                let r = (((x * 255) / w_denom + shift) % 256) as u8;
                let g = (((y * 255) / h_denom + if checker { 64 } else { 0 }) % 256) as u8;
                let b = ((mon_seed + shift * 2 + if checker { 32 } else { 0 }) % 256) as u8;
                rgb.push(r);
                rgb.push(g);
                rgb.push(b);
            }
        }

        Ok(RawDisplayImage {
            monitor_id: mon.id,
            width: w,
            height: h,
            native_width: mon.width,
            native_height: mon.height,
            rgb,
        })
    }

    fn namespace_audio_devices(&self) -> Result<Vec<AudioDeviceRecord>, S2Error> {
        Ok(vec![
            AudioDeviceRecord {
                id: "speakers-realtek".into(),
                native_id: "{0.0.0.00000000}.{11111111-1111-1111-1111-111111111111}".into(),
                name: "Speakers (Realtek USB Audio)".into(),
                direction: AudioDirection::Playback,
                is_default: true,
                connected: true,
                volume: 0.72,
                muted: false,
                channels: 2,
                layout: "stereo".into(),
                sample_rate_hz: 48_000,
            },
            AudioDeviceRecord {
                id: "hdmi-display".into(),
                native_id: "{0.0.0.00000000}.{22222222-2222-2222-2222-222222222222}".into(),
                name: "AMD High Definition Audio Device (HDMI)".into(),
                direction: AudioDirection::Playback,
                is_default: false,
                connected: true,
                volume: 0.50,
                muted: false,
                channels: 6,
                layout: "5.1".into(),
                sample_rate_hz: 48_000,
            },
            AudioDeviceRecord {
                id: "stereo-mix".into(),
                native_id: "{0.0.0.00000000}.{33333333-3333-3333-3333-333333333333}".into(),
                name: "Stereo Mix (Realtek Virtual)".into(),
                direction: AudioDirection::Playback,
                is_default: false,
                connected: true,
                volume: 0.65,
                muted: false,
                channels: 2,
                layout: "stereo".into(),
                sample_rate_hz: 48_000,
            },
            AudioDeviceRecord {
                id: "usb-mic-shure".into(),
                native_id: "{0.0.1.00000000}.{44444444-4444-4444-4444-444444444444}".into(),
                name: "Shure MV7 USB Microphone".into(),
                direction: AudioDirection::Recording,
                is_default: true,
                connected: true,
                volume: 0.85,
                muted: false,
                channels: 1,
                layout: "mono".into(),
                sample_rate_hz: 48_000,
            },
            AudioDeviceRecord {
                id: "webcam-mic".into(),
                native_id: "{0.0.1.00000000}.{55555555-5555-5555-5555-555555555555}".into(),
                name: "Logitech Brio Microphone".into(),
                direction: AudioDirection::Recording,
                is_default: false,
                connected: false,
                volume: 0.60,
                muted: true,
                channels: 2,
                layout: "stereo".into(),
                sample_rate_hz: 48_000,
            },
        ])
    }

    fn namespace_clipboard_mimes(&self) -> Result<Vec<ClipboardMimeEntry>, S2Error> {
        Ok(vec![
            ClipboardMimeEntry {
                mime: "text/plain;charset=utf-8".into(),
                kind: "text".into(),
                bytes: 39,
            },
            ClipboardMimeEntry {
                mime: "text/html".into(),
                kind: "text".into(),
                bytes: 72,
            },
            ClipboardMimeEntry {
                mime: "image/png".into(),
                kind: "image".into(),
                bytes: 4096,
            },
        ])
    }

    fn namespace_get(
        &self,
        path: &NamespacePath,
        mime_hint: Option<&str>,
    ) -> Result<NamespaceReadReport, S2Error> {
        // Slash-keyed collection items: `system.audio.devices[.playback|.recording]/<key>[.<member>]`
        if let (Some(col), Some(item_key)) = (&path.collection, &path.item_key)
            && matches!(
                col.as_str(),
                "system.audio.devices"
                    | "system.audio.devices.playback"
                    | "system.audio.devices.recording"
            )
        {
            let devices = self.namespace_audio_devices()?;
            let dev = devices
                .into_iter()
                .find(|d| {
                    let dir_ok = match col.as_str() {
                        "system.audio.devices.playback" => d.direction == AudioDirection::Playback,
                        "system.audio.devices.recording" => {
                            d.direction == AudioDirection::Recording
                        }
                        _ => true,
                    };
                    dir_ok && d.id.eq_ignore_ascii_case(item_key)
                })
                .ok_or_else(|| S2Error::NotFound {
                    domain: col.clone(),
                    id: item_key.clone(),
                })?;

            return match path.member.as_deref() {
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
                    Ok(NamespaceReadReport {
                        namespace: path.canonical.clone(),
                        kind: NamespaceKind::Subtree,
                        access: NamespaceAccess::Ro,
                        sensitivity: NamespaceSensitivity::Public,
                        backend: "fixture/wasapi".into(),
                        value: NamespaceValue::Subtree { entries },
                    })
                }
                Some("volume") => Ok(NamespaceReadReport {
                    namespace: path.canonical.clone(),
                    kind: NamespaceKind::Property,
                    access: NamespaceAccess::Rw,
                    sensitivity: NamespaceSensitivity::Control,
                    backend: "fixture/wasapi".into(),
                    value: NamespaceValue::Float { value: dev.volume },
                }),
                Some("muted") => Ok(NamespaceReadReport {
                    namespace: path.canonical.clone(),
                    kind: NamespaceKind::Property,
                    access: NamespaceAccess::Rw,
                    sensitivity: NamespaceSensitivity::Control,
                    backend: "fixture/wasapi".into(),
                    value: NamespaceValue::Bool { value: dev.muted },
                }),
                Some(other) => Err(S2Error::CapabilityUnavailable {
                    namespace: path.canonical.clone(),
                    host: "node-zero".into(),
                    reason: format!(
                        "audio device item `{item_key}` does not expose property `{other}` (supported: volume, muted)"
                    ),
                    siblings: Vec::new(),
                }),
            };
        }

        // Slash-keyed virtual consoles: `system.console/<vt_key>`
        if path.collection.as_deref() == Some("system.console")
            && path.member.is_none()
            && let Some(vt_key) = path.item_key.as_deref()
        {
            let screen = self.namespace_console_screen(Some(vt_key))?;
            return Ok(NamespaceReadReport {
                namespace: path.canonical.clone(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Secret,
                backend: "fixture/vcsa+vcsu".into(),
                value: NamespaceValue::ConsoleScreen(screen),
            });
        }

        match path.canonical.as_str() {
            "system.name" => {
                let current_name = self
                    .host_facts()
                    .map(|f| f.hostname)
                    .unwrap_or_else(|_| "node-zero".into());
                Ok(NamespaceReadReport {
                    namespace: "system.name".into(),
                    kind: NamespaceKind::Property,
                    access: NamespaceAccess::Rw,
                    sensitivity: NamespaceSensitivity::Privileged,
                    backend: "fixture/hostname".into(),
                    value: NamespaceValue::String {
                        value: current_name,
                    },
                })
            }
            "system.console" => {
                let screen = self.namespace_console_screen(None)?;
                Ok(NamespaceReadReport {
                    namespace: "system.console".into(),
                    kind: NamespaceKind::Property,
                    access: NamespaceAccess::Ro,
                    sensitivity: NamespaceSensitivity::Secret,
                    backend: "fixture/vcsa+vcsu".into(),
                    value: NamespaceValue::ConsoleScreen(screen),
                })
            }
            "system.audio" => {
                let mut entries = BTreeMap::new();
                entries.insert("volume".into(), serde_json::json!(0.72));
                entries.insert("muted".into(), serde_json::json!(false));
                entries.insert(
                    "device.playback".into(),
                    serde_json::json!("speakers-realtek"),
                );
                entries.insert(
                    "device.recording".into(),
                    serde_json::json!("usb-mic-shure"),
                );
                entries.insert("devices_count".into(), serde_json::json!(5));
                Ok(NamespaceReadReport {
                    namespace: "system.audio".into(),
                    kind: NamespaceKind::Subtree,
                    access: NamespaceAccess::Ro,
                    sensitivity: NamespaceSensitivity::Control,
                    backend: "fixture/wasapi".into(),
                    value: NamespaceValue::Subtree { entries },
                })
            }
            "system.audio.volume" => Ok(NamespaceReadReport {
                namespace: "system.audio.volume".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend: "fixture/wasapi".into(),
                value: NamespaceValue::Float { value: 0.72 },
            }),
            "system.audio.muted" => Ok(NamespaceReadReport {
                namespace: "system.audio.muted".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend: "fixture/wasapi".into(),
                value: NamespaceValue::Bool { value: false },
            }),
            "system.audio.device.playback" => Ok(NamespaceReadReport {
                namespace: "system.audio.device.playback".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend: "fixture/wasapi".into(),
                value: NamespaceValue::String {
                    value: "speakers-realtek".into(),
                },
            }),
            "system.audio.device.recording" => Ok(NamespaceReadReport {
                namespace: "system.audio.device.recording".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend: "fixture/wasapi".into(),
                value: NamespaceValue::String {
                    value: "usb-mic-shure".into(),
                },
            }),
            "system.appearance" => {
                let mut entries = BTreeMap::new();
                entries.insert("theme".into(), serde_json::json!("dark"));
                entries.insert(
                    "background.image".into(),
                    serde_json::json!({"value": "C:\\Users\\leo\\Pictures\\wallpaper.jpg", "fit": "cover"}),
                );
                entries.insert("background.color".into(), serde_json::json!("#1e1e2e"));
                entries.insert("foreground.color".into(), serde_json::json!("#cdd6f4"));
                Ok(NamespaceReadReport {
                    namespace: "system.appearance".into(),
                    kind: NamespaceKind::Subtree,
                    access: NamespaceAccess::Ro,
                    sensitivity: NamespaceSensitivity::Control,
                    backend: "fixture/win32-dwm".into(),
                    value: NamespaceValue::Subtree { entries },
                })
            }
            "system.appearance.theme" => Ok(NamespaceReadReport {
                namespace: "system.appearance.theme".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend: "fixture/win32-dwm".into(),
                value: NamespaceValue::String {
                    value: "dark".into(),
                },
            }),
            "system.appearance.background.image" => Ok(NamespaceReadReport {
                namespace: "system.appearance.background.image".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend: "fixture/win32-dwm".into(),
                value: NamespaceValue::Path {
                    value: "C:\\Users\\leo\\Pictures\\wallpaper.jpg".into(),
                    fit: Some("cover".into()),
                },
            }),
            "system.appearance.background.color" => Ok(NamespaceReadReport {
                namespace: "system.appearance.background.color".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend: "fixture/win32-dwm".into(),
                value: NamespaceValue::Color {
                    value: "#1e1e2e".into(),
                },
            }),
            "system.appearance.foreground.color" => Ok(NamespaceReadReport {
                namespace: "system.appearance.foreground.color".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend: "fixture/win32-dwm".into(),
                value: NamespaceValue::Color {
                    value: "#cdd6f4".into(),
                },
            }),
            "system.clock" => {
                let mut entries = BTreeMap::new();
                entries.insert("utc".into(), serde_json::json!("2026-04-17T12:00:00Z"));
                entries.insert(
                    "local".into(),
                    serde_json::json!("2026-04-17T08:00:00-04:00"),
                );
                entries.insert("timezone".into(), serde_json::json!("America/New_York"));
                entries.insert("ntp.synced".into(), serde_json::json!(true));
                entries.insert("ntp.server".into(), serde_json::json!("time.windows.com"));
                Ok(NamespaceReadReport {
                    namespace: "system.clock".into(),
                    kind: NamespaceKind::Subtree,
                    access: NamespaceAccess::Ro,
                    sensitivity: NamespaceSensitivity::Public,
                    backend: "fixture/win32-w32time".into(),
                    value: NamespaceValue::Subtree { entries },
                })
            }
            "system.clock.utc" => Ok(NamespaceReadReport {
                namespace: "system.clock.utc".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend: "fixture/win32-w32time".into(),
                value: NamespaceValue::DateTime {
                    value: "2026-04-17T12:00:00Z".into(),
                },
            }),
            "system.clock.local" => Ok(NamespaceReadReport {
                namespace: "system.clock.local".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend: "fixture/win32-w32time".into(),
                value: NamespaceValue::DateTime {
                    value: "2026-04-17T08:00:00-04:00".into(),
                },
            }),
            "system.clock.timezone" => Ok(NamespaceReadReport {
                namespace: "system.clock.timezone".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Privileged,
                backend: "fixture/win32-w32time".into(),
                value: NamespaceValue::String {
                    value: "America/New_York".into(),
                },
            }),
            "system.clock.ntp.synced" => Ok(NamespaceReadReport {
                namespace: "system.clock.ntp.synced".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend: "fixture/win32-w32time".into(),
                value: NamespaceValue::Bool { value: true },
            }),
            "system.clock.ntp.server" => Ok(NamespaceReadReport {
                namespace: "system.clock.ntp.server".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend: "fixture/win32-w32time".into(),
                value: NamespaceValue::String {
                    value: "time.windows.com".into(),
                },
            }),
            "system.clipboard" => {
                let requested = mime_hint.unwrap_or("text/plain;charset=utf-8");
                let low = requested.trim().to_ascii_lowercase();
                if low == "image/png" {
                    let raw_bytes = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
                    Ok(NamespaceReadReport {
                        namespace: "system.clipboard".into(),
                        kind: NamespaceKind::Property,
                        access: NamespaceAccess::Rw,
                        sensitivity: NamespaceSensitivity::Secret,
                        backend: "fixture/win32-clipboard".into(),
                        value: NamespaceValue::Blob {
                            mime: "image/png".into(),
                            bytes: 4096,
                            text: None,
                            preview: "<image/png, 4096 bytes>".into(),
                            raw_bytes,
                        },
                    })
                } else if low == "text/html" {
                    let html = "<p><strong>S2 Semantic Substrate</strong> fixture clipboard payload</p>";
                    Ok(NamespaceReadReport {
                        namespace: "system.clipboard".into(),
                        kind: NamespaceKind::Property,
                        access: NamespaceAccess::Rw,
                        sensitivity: NamespaceSensitivity::Secret,
                        backend: "fixture/win32-clipboard".into(),
                        value: NamespaceValue::Blob {
                            mime: "text/html".into(),
                            bytes: html.len() as u64,
                            text: Some(html.into()),
                            preview: html.into(),
                            raw_bytes: html.as_bytes().to_vec(),
                        },
                    })
                } else if low == "text/plain" || low == "text/plain;charset=utf-8" {
                    let text = "S2 Semantic Substrate clipboard fixture";
                    Ok(NamespaceReadReport {
                        namespace: "system.clipboard".into(),
                        kind: NamespaceKind::Property,
                        access: NamespaceAccess::Rw,
                        sensitivity: NamespaceSensitivity::Secret,
                        backend: "fixture/win32-clipboard".into(),
                        value: NamespaceValue::Blob {
                            mime: "text/plain;charset=utf-8".into(),
                            bytes: text.len() as u64,
                            text: Some(text.into()),
                            preview: text.into(),
                            raw_bytes: text.as_bytes().to_vec(),
                        },
                    })
                } else {
                    Err(S2Error::NotFound {
                        domain: "system.clipboard.mime".into(),
                        id: requested.to_owned(),
                    })
                }
            }
            "system.clipboard.mime" => Ok(NamespaceReadReport {
                namespace: "system.clipboard.mime".into(),
                kind: NamespaceKind::Collection,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Secret,
                backend: "fixture/win32-clipboard".into(),
                value: NamespaceValue::MimeList {
                    entries: self.namespace_clipboard_mimes()?,
                },
            }),
            other => Err(S2Error::CapabilityUnavailable {
                namespace: other.to_owned(),
                host: "node-zero".into(),
                reason: format!("capability `{other}` is not available on this host"),
                siblings: Vec::new(),
            }),
        }
    }

    fn namespace_set(
        &self,
        path: &NamespacePath,
        args: &[String],
        blob: Option<(&str, &[u8])>,
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let outcome = if dry_run {
            "planned_dry_run"
        } else {
            "applied"
        };

        // Slash-keyed audio device item property mutations
        if let (Some(col), Some(item_key)) = (&path.collection, &path.item_key)
            && matches!(
                col.as_str(),
                "system.audio.devices"
                    | "system.audio.devices.playback"
                    | "system.audio.devices.recording"
            )
        {
            let devices = self.namespace_audio_devices()?;
            let dev = devices
                .into_iter()
                .find(|d| {
                    let dir_ok = match col.as_str() {
                        "system.audio.devices.playback" => d.direction == AudioDirection::Playback,
                        "system.audio.devices.recording" => {
                            d.direction == AudioDirection::Recording
                        }
                        _ => true,
                    };
                    dir_ok && d.id.eq_ignore_ascii_case(item_key)
                })
                .ok_or_else(|| S2Error::NotFound {
                    domain: col.clone(),
                    id: item_key.clone(),
                })?;

            let raw_val = args.first().ok_or_else(|| S2Error::Parse {
                message: format!("missing value for `set {}`", path.canonical),
                hint: format!("Example: `s2 set {} 0.5`", path.canonical),
            })?;

            return match path.member.as_deref() {
                Some("volume") => {
                    let level = parse_unit_float(&path.canonical, raw_val)?;
                    Ok(NamespaceReceipt {
                        namespace: path.canonical.clone(),
                        verb: "set".into(),
                        dry_run,
                        outcome: outcome.into(),
                        backend: "fixture/wasapi".into(),
                        elevation_required: false,
                        elapsed_ms: 1,
                        previous: Some(serde_json::json!(dev.volume)),
                        current: Some(serde_json::json!(level)),
                        message: format!(
                            "{} volume for `{}` ({}) -> {:.2}",
                            if dry_run { "Dry-run plan: would set" } else { "Set" },
                            dev.id,
                            dev.name,
                            level
                        ),
                        native_action: Some(format!(
                            "IAudioEndpointVolume::SetMasterVolumeLevelScalar({}, {:.2})",
                            dev.native_id, level
                        )),
                        inspect_cmd: Some(format!("s2 get {}", path.canonical)),
                    })
                }
                Some("muted") => {
                    let muted = parse_bool_token(&path.canonical, raw_val)?;
                    Ok(NamespaceReceipt {
                        namespace: path.canonical.clone(),
                        verb: "set".into(),
                        dry_run,
                        outcome: outcome.into(),
                        backend: "fixture/wasapi".into(),
                        elevation_required: false,
                        elapsed_ms: 1,
                        previous: Some(serde_json::json!(dev.muted)),
                        current: Some(serde_json::json!(muted)),
                        message: format!(
                            "{} mute state for `{}` ({}) -> {muted}",
                            if dry_run { "Dry-run plan: would set" } else { "Set" },
                            dev.id,
                            dev.name
                        ),
                        native_action: Some(format!(
                            "IAudioEndpointVolume::SetMute({}, {muted})",
                            dev.native_id
                        )),
                        inspect_cmd: Some(format!("s2 get {}", path.canonical)),
                    })
                }
                _ => Err(S2Error::CapabilityUnavailable {
                    namespace: path.canonical.clone(),
                    host: "node-zero".into(),
                    reason: "only `.volume` and `.muted` are writable on audio device items".into(),
                    siblings: Vec::new(),
                }),
            };
        }

        match path.canonical.as_str() {
            "system.name" => {
                if args.is_empty() {
                    return Err(S2Error::Parse {
                        message: "missing hostname value for `system.name`".into(),
                        hint: "Example: `s2 set system.name node-01 --dry-run`".into(),
                    });
                }
                if args.len() > 1 {
                    return Err(S2Error::Query {
                        domain: "system.name".into(),
                        message: format!(
                            "invalid hostname `{}`: expected a single RFC-1123 label without whitespace",
                            args.join(" ")
                        ),
                        hint: "Use a single RFC-1123 label (1..=63 ASCII letters, digits, and `-`, e.g. `node-01`).".into(),
                    });
                }
                let target = validate_hostname(&args[0]).map_err(|msg| S2Error::Query {
                    domain: "system.name".into(),
                    message: msg,
                    hint: "Use a single RFC-1123 label (1..=63 ASCII letters, digits, and `-`, e.g. `node-01`).".into(),
                })?;
                let current_name = self
                    .host_facts()
                    .map(|f| f.hostname)
                    .unwrap_or_else(|_| "node-zero".into());
                let is_noop = current_name == target;
                let final_outcome = if dry_run {
                    "planned_dry_run"
                } else if is_noop {
                    "no_op"
                } else {
                    "applied"
                };
                let message = if dry_run && is_noop {
                    format!(
                        "Dry-run plan: host is already named `{target}`; no change required (mDNS/Koi identity unchanged)"
                    )
                } else if dry_run {
                    format!(
                        "Dry-run plan: would rename host `{current_name}` -> `{target}` (requires elevation; restart S² daemon / Koi to re-register mDNS & mesh identity)"
                    )
                } else if is_noop {
                    format!("Host is already named `{target}`; no change required.")
                } else {
                    format!(
                        "Renamed host `{current_name}` -> `{target}` (restart S² daemon / Koi to re-register mDNS & mesh identity)"
                    )
                };
                Ok(NamespaceReceipt {
                    namespace: "system.name".into(),
                    verb: "set".into(),
                    dry_run,
                    outcome: final_outcome.into(),
                    backend: "fixture/hostname".into(),
                    elevation_required: true,
                    elapsed_ms: if dry_run { 0 } else { 1 },
                    previous: Some(serde_json::json!(current_name)),
                    current: Some(serde_json::json!(target)),
                    message,
                    native_action: Some(format!(
                        "SetComputerNameExW(ComputerNamePhysicalDnsHostname, \"{target}\")"
                    )),
                    inspect_cmd: Some("s2 get system.name".into()),
                })
            }
            "system.audio.volume" => {
                let raw_val = args.first().ok_or_else(|| S2Error::Parse {
                    message: "missing float level for `system.audio.volume`".into(),
                    hint: "Example: `s2 set audio.volume 0.5`".into(),
                })?;
                let level = parse_unit_float("system.audio.volume", raw_val)?;
                Ok(NamespaceReceipt {
                    namespace: "system.audio.volume".into(),
                    verb: "set".into(),
                    dry_run,
                    outcome: outcome.into(),
                    backend: "fixture/wasapi".into(),
                    elevation_required: false,
                    elapsed_ms: 1,
                    previous: Some(serde_json::json!(0.72)),
                    current: Some(serde_json::json!(level)),
                    message: format!(
                        "{} master audio volume -> {:.2}",
                        if dry_run { "Dry-run plan: would set" } else { "Set" },
                        level
                    ),
                    native_action: Some(format!(
                        "IAudioEndpointVolume::SetMasterVolumeLevelScalar(default, {level:.2})"
                    )),
                    inspect_cmd: Some("s2 get system.audio.volume".into()),
                })
            }
            "system.audio.muted" => {
                let raw_val = args.first().ok_or_else(|| S2Error::Parse {
                    message: "missing boolean for `system.audio.muted`".into(),
                    hint: "Example: `s2 set audio.muted true`".into(),
                })?;
                let muted = parse_bool_token("system.audio.muted", raw_val)?;
                Ok(NamespaceReceipt {
                    namespace: "system.audio.muted".into(),
                    verb: "set".into(),
                    dry_run,
                    outcome: outcome.into(),
                    backend: "fixture/wasapi".into(),
                    elevation_required: false,
                    elapsed_ms: 1,
                    previous: Some(serde_json::json!(false)),
                    current: Some(serde_json::json!(muted)),
                    message: format!(
                        "{} master audio mute -> {muted}",
                        if dry_run { "Dry-run plan: would set" } else { "Set" }
                    ),
                    native_action: Some(format!("IAudioEndpointVolume::SetMute(default, {muted})")),
                    inspect_cmd: Some("s2 get system.audio.muted".into()),
                })
            }
            "system.audio.device.playback" => {
                let target = args.first().ok_or_else(|| S2Error::Parse {
                    message: "missing playback device id".into(),
                    hint: "List IDs with `s2 audio.devices.playback select id,name`.".into(),
                })?;
                Ok(NamespaceReceipt {
                    namespace: "system.audio.device.playback".into(),
                    verb: "set".into(),
                    dry_run,
                    outcome: outcome.into(),
                    backend: "fixture/wasapi".into(),
                    elevation_required: false,
                    elapsed_ms: 1,
                    previous: Some(serde_json::json!("speakers-realtek")),
                    current: Some(serde_json::json!(target)),
                    message: format!(
                        "{} default playback device -> `{target}`",
                        if dry_run { "Dry-run plan: would set" } else { "Set" }
                    ),
                    native_action: Some(format!("IPolicyConfig::SetDefaultEndpoint({target}, eConsole)")),
                    inspect_cmd: Some("s2 get system.audio.device.playback".into()),
                })
            }
            "system.audio.device.recording" => {
                let target = args.first().ok_or_else(|| S2Error::Parse {
                    message: "missing recording device id".into(),
                    hint: "List IDs with `s2 audio.devices.recording select id,name`.".into(),
                })?;
                Ok(NamespaceReceipt {
                    namespace: "system.audio.device.recording".into(),
                    verb: "set".into(),
                    dry_run,
                    outcome: outcome.into(),
                    backend: "fixture/wasapi".into(),
                    elevation_required: false,
                    elapsed_ms: 1,
                    previous: Some(serde_json::json!("usb-mic-shure")),
                    current: Some(serde_json::json!(target)),
                    message: format!(
                        "{} default recording device -> `{target}`",
                        if dry_run { "Dry-run plan: would set" } else { "Set" }
                    ),
                    native_action: Some(format!("IPolicyConfig::SetDefaultEndpoint({target}, eCommunications)")),
                    inspect_cmd: Some("s2 get system.audio.device.recording".into()),
                })
            }
            "system.appearance.theme" => {
                let raw_val = args.first().ok_or_else(|| S2Error::Parse {
                    message: "missing theme value for `system.appearance.theme`".into(),
                    hint: "Valid values: `dark` | `light`.".into(),
                })?;
                let theme = raw_val.trim().to_ascii_lowercase();
                if !matches!(theme.as_str(), "dark" | "light") {
                    return Err(S2Error::Query {
                        domain: "system.appearance.theme".into(),
                        message: format!("invalid theme `{raw_val}`"),
                        hint: "Valid values for `system.appearance.theme`: dark | light".into(),
                    });
                }
                Ok(NamespaceReceipt {
                    namespace: "system.appearance.theme".into(),
                    verb: "set".into(),
                    dry_run,
                    outcome: outcome.into(),
                    backend: "fixture/win32-dwm".into(),
                    elevation_required: false,
                    elapsed_ms: 1,
                    previous: Some(serde_json::json!("dark")),
                    current: Some(serde_json::json!(theme)),
                    message: format!(
                        "{} desktop theme -> `{theme}`",
                        if dry_run { "Dry-run plan: would set" } else { "Set" }
                    ),
                    native_action: Some(format!("HKCU\\...\\Personalize AppsUseLightTheme={}", if theme == "light" { 1 } else { 0 })),
                    inspect_cmd: Some("s2 get system.appearance.theme".into()),
                })
            }
            "system.appearance.background.image" => {
                let img_path = args.first().ok_or_else(|| S2Error::Parse {
                    message: "missing image path for `system.appearance.background.image`".into(),
                    hint: "Example: `s2 set appearance.background.image wallpaper.jpg cover`".into(),
                })?;
                let fit = args
                    .get(1)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .unwrap_or_else(|| "cover".to_owned());
                if !matches!(
                    fit.as_str(),
                    "cover" | "contain" | "fill" | "tile" | "center" | "span"
                ) {
                    return Err(S2Error::Query {
                        domain: "system.appearance.background.image".into(),
                        message: format!("invalid wallpaper fit mode `{fit}`"),
                        hint: "Valid fit values: cover | contain | fill | tile | center | span"
                            .into(),
                    });
                }
                Ok(NamespaceReceipt {
                    namespace: "system.appearance.background.image".into(),
                    verb: "set".into(),
                    dry_run,
                    outcome: outcome.into(),
                    backend: "fixture/win32-dwm".into(),
                    elevation_required: false,
                    elapsed_ms: 2,
                    previous: Some(serde_json::json!({
                        "value": "C:\\Users\\leo\\Pictures\\wallpaper.jpg",
                        "fit": "cover"
                    })),
                    current: Some(serde_json::json!({
                        "value": img_path,
                        "fit": fit
                    })),
                    message: format!(
                        "{} wallpaper image -> `{img_path}` (fit={fit})",
                        if dry_run { "Dry-run plan: would set" } else { "Set" }
                    ),
                    native_action: Some(format!(
                        "SystemParametersInfoW(SPI_SETDESKWALLPAPER, `{img_path}`, fit={fit})"
                    )),
                    inspect_cmd: Some("s2 get system.appearance.background.image".into()),
                })
            }
            "system.appearance.background.color" => {
                let raw_color = args.first().ok_or_else(|| S2Error::Parse {
                    message: "missing color value for `system.appearance.background.color`".into(),
                    hint: "Example: `s2 set appearance.background.color 1e1e2e`".into(),
                })?;
                let hex = normalize_color_token(raw_color).map_err(|msg| S2Error::Query {
                    domain: "system.appearance.background.color".into(),
                    message: msg,
                    hint: "Pass 6-digit hex (`ffffff`), 3-digit hex (`fff`), or CSS color name (`slate`).".into(),
                })?;
                Ok(NamespaceReceipt {
                    namespace: "system.appearance.background.color".into(),
                    verb: "set".into(),
                    dry_run,
                    outcome: outcome.into(),
                    backend: "fixture/win32-dwm".into(),
                    elevation_required: false,
                    elapsed_ms: 1,
                    previous: Some(serde_json::json!("#1e1e2e")),
                    current: Some(serde_json::json!(hex)),
                    message: format!(
                        "{} desktop background color -> `{hex}`",
                        if dry_run { "Dry-run plan: would set" } else { "Set" }
                    ),
                    native_action: Some(format!("SetSysColors(COLOR_DESKTOP, {hex})")),
                    inspect_cmd: Some("s2 get system.appearance.background.color".into()),
                })
            }
            "system.appearance.foreground.color" => {
                let raw_color = args.first().ok_or_else(|| S2Error::Parse {
                    message: "missing color value for `system.appearance.foreground.color`".into(),
                    hint: "Example: `s2 set appearance.foreground.color ffffff`".into(),
                })?;
                let hex = normalize_color_token(raw_color).map_err(|msg| S2Error::Query {
                    domain: "system.appearance.foreground.color".into(),
                    message: msg,
                    hint: "Pass 6-digit hex (`ffffff`), 3-digit hex (`fff`), or CSS color name (`white`).".into(),
                })?;
                Ok(NamespaceReceipt {
                    namespace: "system.appearance.foreground.color".into(),
                    verb: "set".into(),
                    dry_run,
                    outcome: outcome.into(),
                    backend: "fixture/win32-dwm".into(),
                    elevation_required: false,
                    elapsed_ms: 1,
                    previous: Some(serde_json::json!("#cdd6f4")),
                    current: Some(serde_json::json!(hex)),
                    message: format!(
                        "{} desktop foreground color -> `{hex}`",
                        if dry_run { "Dry-run plan: would set" } else { "Set" }
                    ),
                    native_action: Some(format!("DWM AccentColor={hex}")),
                    inspect_cmd: Some("s2 get system.appearance.foreground.color".into()),
                })
            }
            "system.clock.timezone" => {
                let tz = args.first().ok_or_else(|| S2Error::Parse {
                    message: "missing timezone value for `system.clock.timezone`".into(),
                    hint: "Example: `s2 set clock.timezone UTC --dry-run`".into(),
                })?;
                Ok(NamespaceReceipt {
                    namespace: "system.clock.timezone".into(),
                    verb: "set".into(),
                    dry_run,
                    outcome: outcome.into(),
                    backend: "fixture/win32-w32time".into(),
                    elevation_required: true,
                    elapsed_ms: 1,
                    previous: Some(serde_json::json!("America/New_York")),
                    current: Some(serde_json::json!(tz)),
                    message: format!(
                        "{} host timezone -> `{tz}` (requires elevation)",
                        if dry_run { "Dry-run plan: would set" } else { "Set" }
                    ),
                    native_action: Some(format!("SetDynamicTimeZoneInformation({tz})")),
                    inspect_cmd: Some("s2 get system.clock.timezone".into()),
                })
            }
            "system.clipboard" => {
                let (mime, byte_len, preview) = if let Some((m, data)) = blob {
                    let text_preview = std::str::from_utf8(data)
                        .ok()
                        .filter(|_| m.starts_with("text/") || m.contains("json"))
                        .map(|s| s.chars().take(64).collect::<String>())
                        .unwrap_or_else(|| format!("<{m}, {} bytes>", data.len()));
                    (m.to_owned(), data.len() as u64, text_preview)
                } else {
                    let payload = args.first().ok_or_else(|| S2Error::Parse {
                        message: "missing value or blob payload for `system.clipboard`".into(),
                        hint: "Example: `s2 set clipboard \"hello\" [text/plain]`".into(),
                    })?;
                    let m = args
                        .get(1)
                        .cloned()
                        .unwrap_or_else(|| "text/plain;charset=utf-8".into());
                    (m, payload.len() as u64, payload.chars().take(64).collect())
                };
                Ok(NamespaceReceipt {
                    namespace: "system.clipboard".into(),
                    verb: "set".into(),
                    dry_run,
                    outcome: outcome.into(),
                    backend: "fixture/win32-clipboard".into(),
                    elevation_required: false,
                    elapsed_ms: 1,
                    previous: Some(serde_json::json!({
                        "mime": "text/plain;charset=utf-8",
                        "bytes": 39
                    })),
                    current: Some(serde_json::json!({
                        "mime": mime,
                        "bytes": byte_len,
                        "preview": preview
                    })),
                    message: format!(
                        "{} clipboard payload ({mime}, {byte_len} bytes)",
                        if dry_run { "Dry-run plan: would write" } else { "Wrote" }
                    ),
                    native_action: Some(format!("SetClipboardData({mime}, {byte_len} bytes)")),
                    inspect_cmd: Some("s2 clipboard.mime".into()),
                })
            }
            "system.clock.utc"
            | "system.clock.local"
            | "system.clock.ntp.synced"
            | "system.clock.ntp.server"
            | "system.clipboard.mime" => Err(S2Error::Query {
                domain: path.canonical.clone(),
                message: format!("capability `{}` is read-only (`access=ro`)", path.canonical),
                hint: format!("Read it with `s2 get {}`.", path.canonical),
            }),
            other => Err(S2Error::CapabilityUnavailable {
                namespace: other.to_owned(),
                host: "node-zero".into(),
                reason: format!("capability `{other}` is not writable on this host"),
                siblings: Vec::new(),
            }),
        }
    }

    fn namespace_run(
        &self,
        path: &NamespacePath,
        args: &[String],
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let outcome = if dry_run {
            "planned_dry_run"
        } else {
            "applied"
        };
        match path.canonical.as_str() {
            "system.clock.sync" => {
                let server = args
                    .first()
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("time.windows.com");
                Ok(NamespaceReceipt {
                    namespace: "system.clock.sync".into(),
                    verb: "run".into(),
                    dry_run,
                    outcome: outcome.into(),
                    backend: "fixture/win32-w32time".into(),
                    elevation_required: true,
                    elapsed_ms: if dry_run { 0 } else { 12 },
                    previous: Some(serde_json::json!({
                        "ntp.synced": true,
                        "ntp.server": "time.windows.com"
                    })),
                    current: Some(serde_json::json!({
                        "ntp.synced": true,
                        "ntp.server": server
                    })),
                    message: format!(
                        "{} NTP clock sync against `{server}` (requires elevation)",
                        if dry_run {
                            "Dry-run plan: would trigger"
                        } else {
                            "Triggered"
                        }
                    ),
                    native_action: Some(format!(
                        "w32tm /config /manualpeerlist:{server} /update && w32tm /resync /force"
                    )),
                    inspect_cmd: Some("s2 get system.clock".into()),
                })
            }
            "system.clipboard.clear" => Ok(NamespaceReceipt {
                namespace: "system.clipboard.clear".into(),
                verb: "run".into(),
                dry_run,
                outcome: outcome.into(),
                backend: "fixture/win32-clipboard".into(),
                elevation_required: false,
                elapsed_ms: 1,
                previous: Some(serde_json::json!({"formats": 3})),
                current: Some(serde_json::json!({"formats": 0})),
                message: format!(
                    "{} all clipboard formats",
                    if dry_run {
                        "Dry-run plan: would clear"
                    } else {
                        "Cleared"
                    }
                ),
                native_action: Some("OpenClipboard + EmptyClipboard + CloseClipboard".into()),
                inspect_cmd: Some("s2 clipboard.mime".into()),
            }),
            other => {
                if self
                    .namespace_capabilities()
                    .iter()
                    .any(|d| d.namespace.eq_ignore_ascii_case(other))
                {
                    Err(S2Error::Query {
                        domain: other.to_owned(),
                        message: format!("capability `{other}` is not an executable action (`access=exec`)"),
                        hint: format!("Inspect it with `s2 describe {other}`."),
                    })
                } else {
                    Err(S2Error::CapabilityUnavailable {
                        namespace: other.to_owned(),
                        host: "node-zero".into(),
                        reason: format!("action `{other}` is not available on this host"),
                        siblings: Vec::new(),
                    })
                }
            }
        }
    }

    fn start_audio_capture(
        &self,
        device_key: Option<&str>,
        direction: AudioDirection,
        tx: broadcast::Sender<Arc<RawAudioChunk>>,
        stop: Arc<AtomicBool>,
    ) -> Result<(AudioCaptureInfo, JoinHandle<()>), S2Error> {
        let devices = self.namespace_audio_devices()?;
        let matched = if let Some(key) = device_key {
            devices
                .into_iter()
                .find(|d| d.direction == direction && d.id.eq_ignore_ascii_case(key))
                .ok_or_else(|| S2Error::NotFound {
                    domain: match direction {
                        AudioDirection::Playback => "system.audio.devices.playback".into(),
                        AudioDirection::Recording => "system.audio.devices.recording".into(),
                    },
                    id: key.to_owned(),
                })?
        } else {
            devices
                .into_iter()
                .find(|d| d.direction == direction && d.is_default)
                .ok_or_else(|| S2Error::NotFound {
                    domain: "system.audio.devices".into(),
                    id: direction.as_str().to_owned(),
                })?
        };

        let sample_rate_hz = 48_000_u32;
        let native_channels = 2_u8;
        let device_id = matched.id;
        let info = AudioCaptureInfo {
            device_id: device_id.clone(),
            sample_rate_hz,
            native_channels,
        };

        let handle = std::thread::Builder::new()
            .name(format!("s2-fixture-audio-{device_id}"))
            .spawn(move || {
                let frames_per_chunk = 512usize;
                let sr = f64::from(sample_rate_hz);
                let mut sample_index: u64 = 0;

                while !stop.load(Ordering::Relaxed) {
                    let mut samples = Vec::with_capacity(frames_per_chunk * usize::from(native_channels));
                    for _ in 0..frames_per_chunk {
                        let t = (sample_index as f64) / sr;
                        // Periodic bass kick pulse every 0.40s (150 BPM) with sharp exponential decay
                        let beat_phase = t % 0.40;
                        let kick_env = if beat_phase < 0.08 {
                            (-beat_phase * 28.0).exp()
                        } else {
                            0.0
                        };
                        let bass = (0.55 * kick_env)
                            * ((2.0 * std::f64::consts::PI * 95.0 * t).sin()
                                + 0.4 * (2.0 * std::f64::consts::PI * 140.0 * t).sin());
                        let mid_l = 0.22 * (2.0 * std::f64::consts::PI * 660.0 * t).sin();
                        let mid_r = 0.16 * (2.0 * std::f64::consts::PI * 990.0 * t).sin();
                        let treble_l = 0.10 * (2.0 * std::f64::consts::PI * 4_500.0 * t).sin();
                        let treble_r = 0.18 * (2.0 * std::f64::consts::PI * 7_600.0 * t).sin();

                        let l = (bass + mid_l + treble_l).clamp(-1.0, 1.0) as f32;
                        let r = (bass + mid_r + treble_r).clamp(-1.0, 1.0) as f32;
                        samples.push(l);
                        samples.push(r);
                        sample_index = sample_index.wrapping_add(1);
                    }

                    let chunk = Arc::new(RawAudioChunk {
                        device_id: device_id.clone(),
                        sample_rate_hz,
                        native_channels,
                        samples,
                    });
                    if tx.send(chunk).is_err() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            })
            .map_err(|e| S2Error::Adapter(format!("failed to spawn fixture audio thread: {e}")))?;

        Ok((info, handle))
    }
}

fn parse_unit_float(ns: &str, raw: &str) -> Result<f64, S2Error> {
    let val: f64 = raw.trim().parse().map_err(|_| S2Error::Query {
        domain: ns.to_owned(),
        message: format!("invalid float `{raw}` for `{ns}`"),
        hint: "Expected a normalized float between 0.0 and 1.0 (e.g. `0.5`).".into(),
    })?;
    if !val.is_finite() || !(0.0..=1.0).contains(&val) {
        return Err(S2Error::Query {
            domain: ns.to_owned(),
            message: format!("value `{raw}` out of range for `{ns}`"),
            hint: "Expected a float in `0.0..=1.0` (e.g. `0.0`, `0.5`, `1.0`).".into(),
        });
    }
    Ok(val)
}

fn parse_bool_token(ns: &str, raw: &str) -> Result<bool, S2Error> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        _ => Err(S2Error::Query {
            domain: ns.to_owned(),
            message: format!("invalid boolean `{raw}` for `{ns}`"),
            hint: "Expected `true` or `false`.".into(),
        }),
    }
}

/// Deterministic 3-node LAN fixture fleet provider for Gear-1 mDNS `lan cards` and Gear-2 `lan/<target>` tests.
pub struct FixtureFleetProvider;

impl FixtureFleetProvider {
    pub fn sample_cards() -> Vec<MachineCard> {
        vec![
            MachineCard {
                id: "leo-desktop-01".into(),
                address: "192.168.1.10".into(),
                port: 7722,
                os: "windows".into(),
                distro: "Windows 11 Pro".into(),
                arch: "x86_64".into(),
                init: "scm".into(),
                mode: CardMode::Ro,
                cpu_brand: "AMD Ryzen 9 7950X".into(),
                cpu_cores: 16,
                cpu_threads: 32,
                dram_mb: 65_536,
                gpu: "NVIDIA GeForce RTX 4090".into(),
                vram_mb: 24_576,
                storage_gb: 2_048,
                storage_buses: "nvme,sata".into(),
                caps: "dxgi_vram,win32_scm,nt_process_info".into(),
                health: CardHealth::Ok,
                anomalies: 0,
                coverage: CoverageState::Available,
                trust: CardTrust::Verified,
                https_url: "https://s2.leo-desktop-01.internal".into(),
            },
            MachineCard {
                id: "test-01".into(),
                address: "192.168.1.20".into(),
                port: 7722,
                os: "linux".into(),
                distro: "CachyOS".into(),
                arch: "x86_64".into(),
                init: "systemd".into(),
                mode: CardMode::Ro,
                cpu_brand: "AMD Ryzen 7 7800X3D".into(),
                cpu_cores: 8,
                cpu_threads: 16,
                dram_mb: 32_768,
                gpu: "NVIDIA GeForce RTX 4060".into(),
                vram_mb: 8_192,
                storage_gb: 1_024,
                storage_buses: "nvme".into(),
                caps: "procfs,sysfs_pci_usb,drm_vram,nvidia_vram,systemd".into(),
                health: CardHealth::Attention,
                anomalies: 1,
                coverage: CoverageState::Available,
                trust: CardTrust::Verified,
                https_url: "https://s2.test-01.internal".into(),
            },
            MachineCard {
                id: "stone-topaz-butte".into(),
                address: "192.168.1.30".into(),
                port: 7722,
                os: "linux".into(),
                distro: "Debian GNU/Linux 13".into(),
                arch: "x86_64".into(),
                init: "systemd".into(),
                mode: CardMode::Ro,
                cpu_brand: "Intel Pentium Silver J5005".into(),
                cpu_cores: 4,
                cpu_threads: 4,
                dram_mb: 7_769,
                gpu: "none".into(),
                vram_mb: 0,
                storage_gb: 256,
                storage_buses: "sata".into(),
                caps: "procfs,sysfs_pci_usb,systemd".into(),
                health: CardHealth::Ok,
                anomalies: 0,
                coverage: CoverageState::Available,
                trust: CardTrust::Ambient,
                https_url: String::new(),
            },
        ]
    }
}

struct PeerFixtureAdapter {
    card: MachineCard,
}

impl PlatformAdapter for PeerFixtureAdapter {
    fn info(&self) -> AdapterInfo {
        AdapterInfo {
            adapter_id: format!("fixture-peer/{}", self.card.os),
            os_family: self.card.os.clone(),
            arch: self.card.arch.clone(),
            caller_user: "s2".into(),
            elevation: ElevationLevel::standard,
            capabilities: self
                .card
                .caps
                .split(',')
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect(),
        }
    }

    fn host_facts(&self) -> Result<HostFacts, S2Error> {
        Ok(HostFacts {
            hostname: self.card.id.clone(),
            os_family: self.card.os.clone(),
            os_version: self.card.distro.clone(),
            kernel_build: "fixture".into(),
            arch: self.card.arch.clone(),
            cpu_brand: self.card.cpu_brand.clone(),
            physical_cores: self.card.cpu_cores as u32,
            logical_cpus: self.card.cpu_threads as u32,
            cpu_usage_ratio: 0.12,
            uptime_secs: 43_200,
        })
    }

    fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
        let dram_used = self.card.dram_mb / 3;
        let mut pools = vec![MemoryPool::from_atom(RawMemoryPoolAtom {
            id: "dram-system".into(),
            name: "System Physical DRAM".into(),
            medium: MemoryMedium::dram,
            adapter: "system".into(),
            total_mb: self.card.dram_mb,
            used_mb: dram_used,
            available_mb: self.card.dram_mb.saturating_sub(dram_used),
        })];
        if self.card.vram_mb > 0 {
            let vram_used = self.card.vram_mb / 4;
            pools.push(MemoryPool::from_atom(RawMemoryPoolAtom {
                id: "vram-gpu-0".into(),
                name: format!("{} Dedicated VRAM", self.card.gpu),
                medium: MemoryMedium::vram,
                adapter: self.card.gpu.clone(),
                total_mb: self.card.vram_mb,
                used_mb: vram_used,
                available_mb: self.card.vram_mb.saturating_sub(vram_used),
            }));
        }
        Ok(pools)
    }

    fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
        let total_mb = self.card.storage_gb * 1024;
        let bus = if self.card.storage_buses.contains("nvme") {
            BusFamily::nvme
        } else {
            BusFamily::sata
        };
        Ok(vec![StorageVolume::from_atom(RawStorageVolumeAtom {
            id: if self.card.os == "windows" {
                "c".into()
            } else {
                "root".into()
            },
            mount: if self.card.os == "windows" {
                "C:\\".into()
            } else {
                "/".into()
            },
            label: "System".into(),
            filesystem: if self.card.os == "windows" {
                "NTFS".into()
            } else {
                "ext4".into()
            },
            bus,
            removable: false,
            readonly: false,
            total_mb,
            available_mb: total_mb / 2,
        })])
    }

    fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
        let mut devs = Vec::new();
        let mut exports = Vec::new();
        if self.card.gpu != "none" {
            devs.push(DeviceRecord::from_atom(RawDeviceAtom {
                id: "gpu-0".into(),
                parent_id: None,
                name: self.card.gpu.clone(),
                class: DeviceClass::gpu,
                vendor: self
                    .card
                    .gpu
                    .split_whitespace()
                    .next()
                    .unwrap_or("GPU")
                    .to_owned(),
                bus_family: BusFamily::pci,
                port_form: PortForm::card_edge,
                present_driver: true,
                problem_code: 0,
                speed_mbps: Some(32_000),
                max_mbps: Some(32_000),
                link_detail: Some("PCIe Gen4 x16".into()),
                vram_mb: (self.card.vram_mb > 0).then_some(self.card.vram_mb),
                driver_service: None,
                driver_version: None,
                driver_date: None,
                export_target: (self.card.vram_mb > 0).then(|| "memory/vram-gpu-0".into()),
                native_instance_id: "PCI\\GPU0".into(),
            }));
            if self.card.vram_mb > 0 {
                exports.push(DeviceExport {
                    id: "exp-0".into(),
                    device_id: "gpu-0".into(),
                    domain: "memory".into(),
                    target_id: "vram-gpu-0".into(),
                });
            }
        }
        Ok((devs, exports))
    }

    fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
        let mut rows = vec![ServiceRecord::from_atom(RawServiceAtom {
            id: "s2d".into(),
            display_name: "S2 Agent".into(),
            description: "System Substrate daemon".into(),
            status: ServiceStatus::up,
            start_mode: ServiceStartMode::auto,
            service_kind: ServiceKind::own_process,
            pid: Some(1000),
            can_stop: true,
            exit_code: 0,
            exit_code_meaning: String::new(),
            trigger_started: false,
            recovery_action: ServiceRecoveryAction::restart,
            depends_on_count: 0,
            dependents_running: 0,
            working_set_mb: 16,
            listening_ports: 1,
            exposure: ServiceExposure::lan,
            binary_path: "s2".into(),
            account: "s2".into(),
            caller_elevated: false,
        })];
        if self.card.anomalies > 0 {
            rows.push(ServiceRecord::from_atom(RawServiceAtom {
                id: "backupd".into(),
                display_name: "Backup Daemon".into(),
                description: "Scheduled backup runner".into(),
                status: ServiceStatus::down,
                start_mode: ServiceStartMode::auto,
                service_kind: ServiceKind::own_process,
                pid: None,
                can_stop: false,
                exit_code: 1,
                exit_code_meaning: "Generic error (exit status 1)".into(),
                trigger_started: false,
                recovery_action: ServiceRecoveryAction::restart,
                depends_on_count: 0,
                dependents_running: 0,
                working_set_mb: 0,
                listening_ports: 0,
                exposure: ServiceExposure::none,
                binary_path: "/usr/bin/backupd".into(),
                account: "root".into(),
                caller_elevated: false,
            }));
        }
        if let Some(k) = point_key {
            rows.retain(|r| r.id.eq_ignore_ascii_case(k));
        }
        Ok(rows)
    }

    fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
        Ok(vec![ProcessRecord::from_atom(RawProcessAtom {
            pid: 1000,
            parent_pid: 1,
            name: "s2".into(),
            working_set_mb: 16,
            private_mb: 12,
            threads: 4,
            exe_path: "/usr/bin/s2".into(),
            host_total_dram_mb: self.card.dram_mb,
        })])
    }

    fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
        Ok(vec![SocketBinding::from_atom(RawSocketAtom {
            protocol: SocketProto::tcp,
            local_addr: self.card.address.clone(),
            port: self.card.port,
            state: SocketState::listen,
            pid: Some(1000),
            process_name: "s2".into(),
        })])
    }

    fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
        Ok(vec![MetricSample::new(
            "cpu.total",
            "compute",
            0.12,
            12.0,
            100.0,
            "%",
            "Peer CPU load",
        )])
    }

    fn service_verb(
        &self,
        id: &str,
        verb: ServiceVerb,
        dry_run: bool,
    ) -> Result<MutationReceipt, S2Error> {
        Err(S2Error::Adapter(format!(
            "simulated peer `{}` is read-only ({} {}, dry_run={dry_run})",
            self.card.id,
            verb.as_str(),
            id
        )))
    }

    fn namespace_capabilities(&self) -> Vec<NamespaceDescriptor> {
        let mut caps = wave1_namespace_descriptors(
            &format!("fixture-peer/{}/audio", self.card.os),
            &format!("fixture-peer/{}/appearance", self.card.os),
            &format!("fixture-peer/{}/clock", self.card.os),
            &format!("fixture-peer/{}/clipboard", self.card.os),
        );
        caps.push(system_name_descriptor(&format!(
            "fixture-peer/{}/hostname",
            self.card.os
        )));
        caps
    }

    fn namespace_get(
        &self,
        path: &NamespacePath,
        mime_hint: Option<&str>,
    ) -> Result<NamespaceReadReport, S2Error> {
        if path.canonical == "system.name" {
            return Ok(NamespaceReadReport {
                namespace: "system.name".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Privileged,
                backend: format!("fixture-peer/{}/hostname", self.card.os),
                value: NamespaceValue::String {
                    value: self.card.id.clone(),
                },
            });
        }
        let mut report = FixtureAdapter.namespace_get(path, mime_hint)?;
        report.backend = format!("fixture-peer/{}", self.card.os);
        Ok(report)
    }

    fn namespace_audio_devices(&self) -> Result<Vec<AudioDeviceRecord>, S2Error> {
        FixtureAdapter.namespace_audio_devices()
    }

    fn namespace_clipboard_mimes(&self) -> Result<Vec<ClipboardMimeEntry>, S2Error> {
        FixtureAdapter.namespace_clipboard_mimes()
    }

    fn namespace_set(
        &self,
        path: &NamespacePath,
        args: &[String],
        blob: Option<(&str, &[u8])>,
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let mut receipt = FixtureAdapter.namespace_set(path, args, blob, dry_run)?;
        receipt.backend = format!("fixture-peer/{}", self.card.os);
        Ok(receipt)
    }

    fn namespace_run(
        &self,
        path: &NamespacePath,
        args: &[String],
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let mut receipt = FixtureAdapter.namespace_run(path, args, dry_run)?;
        receipt.backend = format!("fixture-peer/{}", self.card.os);
        Ok(receipt)
    }
}

impl FleetProvider for FixtureFleetProvider {
    fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
        Ok(Self::sample_cards())
    }

    fn remote_exec(&self, peer: &MachineCard, cmd: &str) -> Result<S2Response, S2Error> {
        if cmd.trim().eq_ignore_ascii_case("card") || cmd.trim().eq_ignore_ascii_case("this card") {
            return Ok(S2Response::Card(peer.clone()));
        }
        let peer_engine = crate::S2Engine::new(Arc::new(PeerFixtureAdapter { card: peer.clone() }));
        peer_engine.execute_str(cmd)
    }

    fn supports_wire_query(&self) -> bool {
        true
    }

    fn remote_wire_query(
        &self,
        peer: &MachineCard,
        req: &VersionedWireQuery,
    ) -> Result<S2Response, (FleetFailureKind, String)> {
        if req.version != WIRE_QUERY_PROTOCOL_VERSION {
            return Err((
                FleetFailureKind::UnsupportedVersion,
                format!(
                    "unsupported wire query protocol version {}; supported version is {}",
                    req.version, WIRE_QUERY_PROTOCOL_VERSION
                ),
            ));
        }
        let Some(domain) = CanonicalDomain::parse(&req.domain) else {
            return Err((
                FleetFailureKind::QueryError,
                format!("unknown domain `{}`", req.domain),
            ));
        };
        let peer_engine = crate::S2Engine::new(Arc::new(PeerFixtureAdapter { card: peer.clone() }));
        peer_engine
            .execute_wire_query_with_details(
                domain,
                req.wire_query.clone(),
                req.point_key.as_deref(),
                req.details,
            )
            .map_err(|err| (classify_s2_error_for_fleet(&err), err.to_string()))
    }
}

#[cfg(test)]
mod s2_01_observation_coverage_tests {
    use super::*;

    /// Deterministic test adapter that can simulate empty clean domains, real findings,
    /// and per-domain acquisition failures (e.g. permission denied on `services`).
    struct CoverageFixtureAdapter {
        fail_services: Option<String>,
        include_device_finding: bool,
    }

    impl PlatformAdapter for CoverageFixtureAdapter {
        fn info(&self) -> AdapterInfo {
            AdapterInfo {
                adapter_id: "fixture/coverage-test".into(),
                os_family: "linux".into(),
                arch: "x86_64".into(),
                elevation: ElevationLevel::standard,
                caller_user: "test".into(),
                capabilities: vec!["procfs".into(), "systemd".into()],
            }
        }

        fn host_facts(&self) -> Result<HostFacts, S2Error> {
            Ok(HostFacts {
                hostname: "cov-node".into(),
                os_family: "linux".into(),
                os_version: "FixtureOS 1.0".into(),
                kernel_build: "6.18.0".into(),
                arch: "x86_64".into(),
                cpu_brand: "Test CPU".into(),
                physical_cores: 4,
                logical_cpus: 8,
                cpu_usage_ratio: 0.1,
                uptime_secs: 1000,
            })
        }

        fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
            Ok(Vec::new())
        }

        fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
            Ok(Vec::new())
        }

        fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
            if !self.include_device_finding {
                return Ok((Vec::new(), Vec::new()));
            }
            let bottlenecked = DeviceRecord::from_atom(RawDeviceAtom {
                id: "net-0".into(),
                parent_id: None,
                name: "Test 2.5GbE NIC".into(),
                class: DeviceClass::net,
                vendor: "TestVendor".into(),
                bus_family: BusFamily::pci,
                port_form: PortForm::card_edge,
                present_driver: true,
                problem_code: 0,
                speed_mbps: Some(1000),
                max_mbps: Some(2500),
                link_detail: Some("1000 / 2500 Mbps".into()),
                vram_mb: None,
                driver_service: Some("r8169".into()),
                driver_version: None,
                driver_date: None,
                export_target: None,
                native_instance_id: "PCI\\TEST".into(),
            });
            Ok((vec![bottlenecked], Vec::new()))
        }

        fn services(&self, _point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
            if let Some(ref reason) = self.fail_services {
                return Err(S2Error::Adapter(reason.clone()));
            }
            Ok(Vec::new())
        }

        fn service_dependencies(&self) -> Result<Vec<ServiceDependency>, S2Error> {
            Ok(Vec::new())
        }

        fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
            Ok(Vec::new())
        }

        fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
            Ok(Vec::new())
        }

        fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
            Ok(Vec::new())
        }

        fn service_verb(
            &self,
            id: &str,
            _verb: ServiceVerb,
            _dry_run: bool,
        ) -> Result<MutationReceipt, S2Error> {
            Err(S2Error::NotFound {
                domain: "services".into(),
                id: id.into(),
            })
        }
    }

    fn sample_finding() -> AnomalyFinding {
        AnomalyFinding {
            code: "DEVICE_LINK_FULL_SPEED".into(),
            severity: AnomalySeverity::warning,
            domain: "devices".into(),
            entity_id: "net-0".into(),
            summary: "Device `net-0` negotiated 1000 Mbps below rated 2500 Mbps".into(),
            inspect_cmd: "s2 devices where bus.bottlenecked".into(),
        }
    }

    #[test]
    fn truth_matrix_pure_aggregation_distinguishes_all_four_outcomes() {
        let t_fresh = 1_700_000_050_000_u64;
        let t_stale = 1_699_999_000_000_u64;

        // Row 1: All required checks completed + None -> Healthy (Ok)
        let row1 = aggregate_doctor_report(
            "cov-node",
            vec![
                DomainAuditResult::available("memory", "linqr/rules", 0, t_fresh, Some(1), vec![]),
                DomainAuditResult::available("storage", "linqr/rules", 0, t_fresh, Some(1), vec![]),
                DomainAuditResult::available("devices", "linqr/rules", 0, t_fresh, Some(1), vec![]),
                DomainAuditResult::available("sockets", "linqr/rules", 0, t_fresh, Some(1), vec![]),
                DomainAuditResult::available("services", "linqr/rules", 0, t_fresh, Some(1), vec![]),
            ],
        );
        assert_eq!(row1.health, CardHealth::Ok);
        assert!(row1.is_healthy());
        assert_eq!(row1.coverage.state, CoverageState::Available);
        assert_eq!(row1.coverage.completed_domains, 5);
        assert_eq!(row1.coverage.degraded_domains, 0);
        assert_eq!(row1.total_checks_evaluated, 0);

        // Row 2: All required checks completed + Present -> Attention with evidence
        let row2 = aggregate_doctor_report(
            "cov-node",
            vec![
                DomainAuditResult::available("memory", "linqr/rules", 2, t_fresh, Some(2), vec![]),
                DomainAuditResult::available("storage", "linqr/rules", 1, t_fresh, Some(2), vec![]),
                DomainAuditResult::available(
                    "devices",
                    "linqr/rules",
                    1,
                    t_fresh,
                    Some(2),
                    vec![sample_finding()],
                ),
                DomainAuditResult::available("sockets", "linqr/rules", 3, t_fresh, Some(2), vec![]),
                DomainAuditResult::available("services", "linqr/rules", 5, t_fresh, Some(2), vec![]),
            ],
        );
        assert_eq!(row2.health, CardHealth::Attention);
        assert!(!row2.is_healthy());
        assert_eq!(row2.coverage.state, CoverageState::Available);
        assert_eq!(row2.total_checks_evaluated, 12);
        assert_eq!(row2.anomaly_count, 1);

        // Row 3a: Required rule evaluation failure alongside 4 empty domains -> Indeterminate (NEVER Ok!)
        let row3_err = aggregate_doctor_report(
            "cov-node",
            vec![
                DomainAuditResult::available("memory", "linqr/rules", 0, t_fresh, Some(3), vec![]),
                DomainAuditResult::available("storage", "linqr/rules", 0, t_fresh, Some(3), vec![]),
                DomainAuditResult::available("devices", "linqr/rules", 0, t_fresh, Some(3), vec![]),
                DomainAuditResult::available("sockets", "linqr/rules", 0, t_fresh, Some(3), vec![]),
                DomainAuditResult::unavailable(
                    "services",
                    "linqr/rules",
                    t_fresh,
                    Some(3),
                    "services policy rule evaluation failed: injected error",
                ),
            ],
        );
        assert_eq!(row3_err.health, CardHealth::Indeterminate);
        assert!(!row3_err.is_healthy());
        assert_eq!(row3_err.coverage.state, CoverageState::Partial);
        assert_eq!(row3_err.coverage.completed_domains, 4);
        assert_eq!(row3_err.coverage.degraded_domains, 1);
        assert_eq!(row3_err.anomaly_count, 0);
        let gap = row3_err.coverage.gaps().next().expect("services gap");
        assert_eq!(gap.domain, "services");
        assert_eq!(gap.checks_evaluated, 0);
        assert!(
            gap.reason
                .as_deref()
                .is_some_and(|r| r.contains("injected error"))
        );

        // Row 3b: Expired/stale required check + zero findings -> Indeterminate with freshness floor
        let row3_stale = aggregate_doctor_report(
            "cov-node",
            vec![
                DomainAuditResult::available("memory", "linqr/rules", 2, t_fresh, None, vec![]),
                DomainAuditResult::available("storage", "linqr/rules", 1, t_fresh, None, vec![]),
                DomainAuditResult::stale(
                    "devices",
                    "linqr/rules",
                    1,
                    t_stale,
                    None,
                    "device snapshot expired (>30s)",
                    vec![],
                ),
                DomainAuditResult::available("sockets", "linqr/rules", 2, t_fresh, None, vec![]),
                DomainAuditResult::available("services", "linqr/rules", 4, t_fresh, None, vec![]),
            ],
        );
        assert_eq!(row3_stale.health, CardHealth::Indeterminate);
        assert_eq!(row3_stale.coverage.state, CoverageState::Stale);
        assert_eq!(row3_stale.coverage.observed_at_ms, t_stale);
        assert_eq!(row3_stale.total_checks_evaluated, 10);

        // Row 4: Some checks succeeded with a finding + another failed -> Attention WITH findings AND gaps
        let row4 = aggregate_doctor_report(
            "cov-node",
            vec![
                DomainAuditResult::available("memory", "linqr/rules", 2, t_fresh, None, vec![]),
                DomainAuditResult::available("storage", "linqr/rules", 1, t_fresh, None, vec![]),
                DomainAuditResult::available(
                    "devices",
                    "linqr/rules",
                    1,
                    t_fresh,
                    None,
                    vec![sample_finding()],
                ),
                DomainAuditResult::available("sockets", "linqr/rules", 2, t_fresh, None, vec![]),
                DomainAuditResult::unavailable(
                    "services",
                    "fixture/scm",
                    t_fresh,
                    None,
                    "access denied enumerating SCM",
                ),
            ],
        );
        assert_eq!(row4.health, CardHealth::Attention);
        assert_eq!(row4.coverage.state, CoverageState::Partial);
        assert_eq!(row4.total_checks_evaluated, 6);
        assert_eq!(row4.anomaly_count, 1);
        assert_eq!(row4.findings[0].code, "DEVICE_LINK_FULL_SPEED");
        assert_eq!(row4.coverage.gaps().count(), 1);
    }

    #[test]
    fn single_aggregation_rule_agrees_across_doctor_this_card_and_mdns_txt() {
        // 1. Clean empty host -> Ok / Available across doctor, this, card
        let clean = CoverageFixtureAdapter {
            fail_services: None,
            include_device_finding: false,
        };
        let doc_ok = collect_host_audit(&clean).unwrap().doctor;
        let this_ok = assemble_this_rollup(&clean).unwrap();
        let card_ok = assemble_machine_card(&clean, CardMode::Ro, 7722).unwrap();
        assert_eq!(doc_ok.health, CardHealth::Ok);
        assert_eq!(this_ok.health, CardHealth::Ok);
        assert_eq!(card_ok.health, CardHealth::Ok);
        assert_eq!(card_ok.coverage, CoverageState::Available);

        // 2. Denied `services` with no other findings -> Indeterminate / Partial everywhere
        let denied = CoverageFixtureAdapter {
            fail_services: Some("permission denied reading service table".into()),
            include_device_finding: false,
        };
        let doc_ind = collect_host_audit(&denied).unwrap().doctor;
        let this_ind = assemble_this_rollup(&denied).unwrap();
        let card_ind = assemble_machine_card(&denied, CardMode::Ro, 7722).unwrap();
        assert_eq!(doc_ind.health, CardHealth::Indeterminate);
        assert_eq!(this_ind.health, CardHealth::Indeterminate);
        assert_eq!(card_ind.health, CardHealth::Indeterminate);
        assert_eq!(doc_ind.coverage.state, CoverageState::Partial);
        assert_eq!(this_ind.coverage.state, CoverageState::Partial);
        assert_eq!(card_ind.coverage, CoverageState::Partial);
        assert_eq!(doc_ind.total_checks_evaluated, 0);

        // Verify mDNS TXT round-trip preserves Indeterminate + Partial faithfully.
        let txt = card_ind.to_mdns_txt();
        let roundtrip =
            MachineCard::from_mdns_txt(&card_ind.id, "192.0.2.50", 7722, &txt).expect("roundtrip");
        assert_eq!(roundtrip.health, CardHealth::Indeterminate);
        assert_eq!(roundtrip.coverage, CoverageState::Partial);
        assert_eq!(roundtrip.anomalies, 0);

        // 3. Denied `services` + real device finding -> Attention / Partial everywhere (findings preserved!)
        let partial_with_finding = CoverageFixtureAdapter {
            fail_services: Some("permission denied reading service table".into()),
            include_device_finding: true,
        };
        let doc_att = collect_host_audit(&partial_with_finding).unwrap().doctor;
        let this_att = assemble_this_rollup(&partial_with_finding).unwrap();
        let card_att = assemble_machine_card(&partial_with_finding, CardMode::Ro, 7722).unwrap();
        assert_eq!(doc_att.health, CardHealth::Attention);
        assert_eq!(this_att.health, CardHealth::Attention);
        assert_eq!(card_att.health, CardHealth::Attention);
        assert_eq!(doc_att.coverage.state, CoverageState::Partial);
        assert_eq!(this_att.coverage.state, CoverageState::Partial);
        assert_eq!(card_att.coverage, CoverageState::Partial);
        assert_eq!(doc_att.total_checks_evaluated, 1);
        assert_eq!(doc_att.anomaly_count, 1);
        assert_eq!(this_att.anomaly_count, 1);
        assert_eq!(card_att.anomalies, 1);
    }

    #[test]
    fn infer_init_system_maps_runit_capability() {
        let info = AdapterInfo {
            adapter_id: "linux/procfs+sysfs+runit".to_owned(),
            os_family: "linux".to_owned(),
            arch: "x86_64".to_owned(),
            caller_user: "leo".to_owned(),
            elevation: ElevationLevel::standard,
            capabilities: vec!["procfs".to_owned(), "runit".to_owned()],
        };
        assert_eq!(infer_init_system(&info, "linux"), "runit");
    }
}
