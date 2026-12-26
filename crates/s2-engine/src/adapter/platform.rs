use super::*;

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
    #[cfg(feature = "media")]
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

    /// Sensor-only collection. Never launch storage or media probes for placement.
    fn thermal_readings(&self) -> Vec<s2_spec::ThermalReading> {
        Vec::new()
    }

    /// Optional, timestamped OS observation from this boot. Only queried for details.
    fn last_battery_presence(&self) -> Option<s2_spec::HistoricalSignal> { None }

    /// Collect the host summary and packs from a single provider observation.
    fn power_snapshot(&self) -> Result<(s2_spec::PowerTelemetry, Option<Vec<s2_spec::BatteryReading>>), S2Error> {
        let power = self.power_telemetry()?.into_iter().next()
            .ok_or_else(|| S2Error::Adapter("Power observation unavailable".into()))?;
        Ok((power, self.batteries()))
    }

    fn batteries(&self) -> Option<Vec<s2_spec::BatteryReading>> {
        None
    }

    /// Current power source, plan, battery estimates and sleep availability.
    fn power_telemetry(&self) -> Result<Vec<s2_spec::PowerTelemetry>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.power.telemetry".into(), host: self.info().adapter_id,
            reason: "Host diagnostics unavailable on this adapter".into(), siblings: Vec::new(),
        })
    }

    /// On-demand sensor readings, drive health, energy counters and video profiles.
    fn diagnostics(&self) -> Result<Vec<s2_spec::DiagnosticReading>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.diagnostics".into(), host: self.info().adapter_id,
            reason: "Host diagnostics unavailable on this adapter".into(), siblings: Vec::new(),
        })
    }

    /// Active sleep, idle and shutdown requests, grouped by effect and holder class.
    fn power_inhibitors(&self) -> Result<Vec<s2_spec::PowerInhibitor>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.power.inhibitors".into(), host: self.info().adapter_id,
            reason: "This power observation is unavailable on this adapter".into(), siblings: Vec::new(),
        })
    }

    /// Recent boot and shutdown evidence, newest records first.
    fn power_history(&self) -> Result<Vec<s2_spec::PowerEvent>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.power.history".into(), host: self.info().adapter_id,
            reason: "This power observation is unavailable on this adapter".into(), siblings: Vec::new(),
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

    /// Optional, read-only helper recommendations. No probes are required of an adapter.
    fn package_suggestions(&self) -> Result<Vec<s2_spec::PackageSuggestion>, S2Error> {
        Ok(Vec::new())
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
    #[cfg(feature = "media")]
    fn open_display_session(
        &self,
        _monitor_key: Option<&str>,
        _opts: DisplayCaptureOptions,
    ) -> Option<Result<Box<dyn DisplayCaptureSession>, S2Error>> {
        None
    }

    /// Captures an RGB24 frame of the primary display or a specific monitor (`monitor_key`).
    #[cfg(feature = "media")]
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
    #[cfg(feature = "media")]
    fn display_encoders(&self) -> Vec<String> {
        vec!["rust/deflate-png".into(), "rust/raw-png".into()]
    }

    /// Optional OS-native display image encoder hook (e.g. Windows WIC PNG/JPEG or Linux encoder).
    ///
    /// Returns `None` to fall back cleanly to S²'s pure-Rust fast deflate PNG (`rust/deflate-png`).
    #[cfg(feature = "media")]
    fn encode_display_image(
        &self,
        _img: &RawDisplayImage,
        _opts: DisplayCaptureOptions,
        _prefer_jpeg: bool,
    ) -> Option<EncodedDisplayImage> {
        None
    }

    /// Advertises audio/video media codecs and muxers available on this host adapter.
    #[cfg(feature = "media")]
    fn media_codecs(&self) -> Vec<String> {
        vec!["rust/wav".into(), "rust/fmp4-muxer".into()]
    }

    /// Decodes a local image file on disk into tightly packed RGB24 [`RawDisplayImage`].
    ///
    /// The portable default decodes binary `.ppm` (P6) images; platform adapters override
    /// this with OS-native decoders (Windows WIC / Linux `ffmpeg` or `convert`) for
    /// `.jpg`, `.png`, `.bmp`, and `.webp`.
    #[cfg(feature = "media")]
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
    #[cfg(feature = "media")]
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
    #[cfg(feature = "media")]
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
    #[cfg(feature = "media")]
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
    #[cfg(feature = "media")]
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
    #[cfg(feature = "media")]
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
    #[cfg(feature = "media")]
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
