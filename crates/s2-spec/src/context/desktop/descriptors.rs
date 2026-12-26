use crate::context::meta::resource_descriptor;
use crate::*;
/// Normalizes shell-safe color tokens (`#ffffff`, `ffffff`, `fff`, `#fff`, or common CSS names)
/// into canonical lowercase `#rrggbb`.
pub fn normalize_color_token(raw: &str) -> Result<String, String> {
    let norm = raw.trim().to_ascii_lowercase();
    if norm.is_empty() {
        return Err(
            "empty color token (expected hex like `ffffff` or named color like `white`)".into(),
        );
    }

    let named = match norm.as_str() {
        "white" => Some("#ffffff"),
        "black" => Some("#000000"),
        "red" => Some("#ff0000"),
        "green" => Some("#008000"),
        "blue" => Some("#0000ff"),
        "copper" => Some("#b87333"),
        "slate" => Some("#708090"),
        "amber" => Some("#ffbf00"),
        "teal" => Some("#008080"),
        "gray" | "grey" => Some("#808080"),
        "cyan" => Some("#00ffff"),
        "magenta" => Some("#ff00ff"),
        "yellow" => Some("#ffff00"),
        "orange" => Some("#ffa500"),
        "purple" => Some("#800080"),
        "silver" => Some("#c0c0c0"),
        "navy" => Some("#000080"),
        _ => None,
    };
    if let Some(hex) = named {
        return Ok(hex.to_owned());
    }

    let hex = norm.strip_prefix('#').unwrap_or(&norm);
    if hex.len() == 3 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        let b = hex.as_bytes();
        let r = b[0] as char;
        let g = b[1] as char;
        let bl = b[2] as char;
        return Ok(format!("#{r}{r}{g}{g}{bl}{bl}"));
    }
    if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(format!("#{hex}"));
    }

    Err(format!(
        "invalid color `{raw}`: expected 6-digit hex (`ffffff` / `#ffffff`), 3-digit hex (`fff` / `#fff`), or a named color (white, black, red, green, blue, copper, slate, amber, teal, gray)"
    ))
}
/// Builds the canonical Wave-1 Tier-0 capability descriptors (`system.audio.*`,
/// `system.appearance.*`, `system.clock.*`, `system.clipboard.*`) using per-subsystem
/// backend labels supplied by the host adapter.
pub fn wave1_namespace_descriptors(
    audio_backend: &str,
    appearance_backend: &str,
    clock_backend: &str,
    clipboard_backend: &str,
) -> Vec<NamespaceDescriptor> {
    let audio_item_props = vec![
        ItemPropertySpec {
            name: "volume".into(),
            access: NamespaceAccess::Rw,
            value_type: ValueType::Float { min: 0.0, max: 1.0 },
            description: "Per-device endpoint scalar volume (0.0..=1.0)".into(),
        },
        ItemPropertySpec {
            name: "muted".into(),
            access: NamespaceAccess::Rw,
            value_type: ValueType::Bool,
            description: "Per-device endpoint mute state".into(),
        },
    ];

    let fit_enum = ValueType::Enum {
        values: vec![
            "cover".into(),
            "contain".into(),
            "fill".into(),
            "tile".into(),
            "center".into(),
            "span".into(),
        ],
    };

    vec![
        // ---- system.audio ----
        NamespaceDescriptor{
value_type:ValueType::Subtree.label(),
..resource_descriptor("system.audio",audio_backend)
},
        NamespaceDescriptor{
value_type:ValueType::Float { min: 0.0, max: 1.0 }.label(),
params:vec![ParamSpec {
                position: 0,
                name: "level".into(),
                value_type: ValueType::Float { min: 0.0, max: 1.0 },
                required: true,
                default: None,
                description: "Normalized volume level between 0.0 and 1.0".into(),
            }],
..resource_descriptor("system.audio.playback.volume",audio_backend)
},
        NamespaceDescriptor{
value_type:ValueType::Bool.label(),
params:vec![ParamSpec {
                position: 0,
                name: "muted".into(),
                value_type: ValueType::Bool,
                required: true,
                default: None,
                description: "Boolean mute flag (true | false)".into(),
            }],
..resource_descriptor("system.audio.playback.muted",audio_backend)
},
        NamespaceDescriptor{
item_properties:audio_item_props.clone(),
..resource_descriptor("system.audio.inventory",audio_backend)
},
        NamespaceDescriptor{
item_properties:audio_item_props.clone(),
..resource_descriptor("system.audio.playback.inventory",audio_backend)
},
        NamespaceDescriptor{
item_properties:audio_item_props,
..resource_descriptor("system.audio.recording.inventory",audio_backend)
},
        NamespaceDescriptor{
params:vec![ParamSpec {
                position: 0,
                name: "device_id".into(),
                value_type: ValueType::Ref {
                    collection: "system.audio.playback.inventory".into(),
                },
                required: true,
                default: None,
                description: "Playback device ID from `system.audio.playback.inventory`".into(),
            }],
..resource_descriptor("system.audio.playback.default",audio_backend)
},
        NamespaceDescriptor{
params:vec![ParamSpec {
                position: 0,
                name: "device_id".into(),
                value_type: ValueType::Ref {
                    collection: "system.audio.recording.inventory".into(),
                },
                required: true,
                default: None,
                description: "Recording device ID from `system.audio.recording.inventory`".into(),
            }],
..resource_descriptor("system.audio.recording.default",audio_backend)
},
        NamespaceDescriptor{
value_type:ValueType::Stream {
                record_type: "AudioSpectrumFrame".into(),
            }
            .label(),
params:vec![
                ParamSpec {
                    position: 0,
                    name: "bins".into(),
                    value_type: ValueType::Enum {
                        values: vec![
                            "3".into(),
                            "8".into(),
                            "16".into(),
                            "24".into(),
                            "32".into(),
                        ],
                    },
                    required: false,
                    default: Some("24".into()),
                    description: "Log-spaced perceptual FFT frequency bin count (3 | 8 | 16 | 24 | 32)".into(),
                },
                ParamSpec {
                    position: 1,
                    name: "layout".into(),
                    value_type: ValueType::Enum {
                        values: vec![
                            "mono".into(),
                            "stereo".into(),
                            "quad".into(),
                            "5.1".into(),
                            "7.1".into(),
                            "native".into(),
                        ],
                    },
                    required: false,
                    default: Some("mono".into()),
                    description: "Channel mixing layout (mono | stereo | quad | 5.1 | 7.1 | native)".into(),
                },
            ],
..resource_descriptor("system.audio.playback.spectrum",audio_backend)
},
        // ---- system.appearance ----
        NamespaceDescriptor{
value_type:ValueType::Subtree.label(),
..resource_descriptor("system.appearance",appearance_backend)
},
        NamespaceDescriptor{
value_type:ValueType::Enum {
                values: vec!["dark".into(), "light".into()],
            }
            .label(),
params:vec![ParamSpec {
                position: 0,
                name: "theme".into(),
                value_type: ValueType::Enum {
                    values: vec!["dark".into(), "light".into()],
                },
                required: true,
                default: None,
                description: "Preferred color theme (`dark` | `light`)".into(),
            }],
..resource_descriptor("system.appearance.theme",appearance_backend)
},
        NamespaceDescriptor{
value_type:ValueType::Path.label(),
params:vec![
                ParamSpec {
                    position: 0,
                    name: "path".into(),
                    value_type: ValueType::Path,
                    required: true,
                    default: None,
                    description: "Filesystem path to the wallpaper image".into(),
                },
                ParamSpec {
                    position: 1,
                    name: "fit".into(),
                    value_type: fit_enum,
                    required: false,
                    default: Some("cover".into()),
                    description: "Scaling fit mode (`cover` | `contain` | `fill` | `tile` | `center` | `span`)".into(),
                },
            ],
..resource_descriptor("system.appearance.background.image",appearance_backend)
},
        NamespaceDescriptor{
value_type:ValueType::Color.label(),
params:vec![ParamSpec {
                position: 0,
                name: "color".into(),
                value_type: ValueType::Color,
                required: true,
                default: None,
                description: "Hex (`ffffff`, `#fff`) or CSS color name (`slate`, `black`)".into(),
            }],
..resource_descriptor("system.appearance.background.color",appearance_backend)
},
        NamespaceDescriptor{
value_type:ValueType::Color.label(),
params:vec![ParamSpec {
                position: 0,
                name: "color".into(),
                value_type: ValueType::Color,
                required: true,
                default: None,
                description: "Hex (`ffffff`, `#fff`) or CSS color name (`white`, `copper`)".into(),
            }],
..resource_descriptor("system.appearance.foreground.color",appearance_backend)
},
        // ---- system.clock ----
        NamespaceDescriptor{
value_type:ValueType::Subtree.label(),
..resource_descriptor("system.clock",clock_backend)
},
        NamespaceDescriptor{
value_type:ValueType::DateTime.label(),
..resource_descriptor("system.clock.utc",clock_backend)
},
        NamespaceDescriptor{
value_type:ValueType::DateTime.label(),
..resource_descriptor("system.clock.local",clock_backend)
},
        NamespaceDescriptor{
value_type:ValueType::String.label(),
elevation_required:true,
params:vec![ParamSpec {
                position: 0,
                name: "timezone".into(),
                value_type: ValueType::String,
                required: true,
                default: None,
                description: "Target timezone identifier (e.g. `UTC`, `America/New_York`)".into(),
            }],
..resource_descriptor("system.clock.timezone",clock_backend)
},
        NamespaceDescriptor{
value_type:ValueType::Bool.label(),
..resource_descriptor("system.clock.ntp.synced",clock_backend)
},
        NamespaceDescriptor{
value_type:ValueType::String.label(),
..resource_descriptor("system.clock.ntp.server",clock_backend)
},
        NamespaceDescriptor{
value_type:ValueType::Action.label(),
elevation_required:true,
params:vec![ParamSpec {
                position: 0,
                name: "server".into(),
                value_type: ValueType::Host,
                required: false,
                default: None,
                description: "Optional NTP server hostname or IP address".into(),
            }],
..resource_descriptor("system.clock.sync",clock_backend)
},
        // ---- system.clipboard ----
        NamespaceDescriptor{
value_type:ValueType::MimeBlob.label(),
params:vec![
                ParamSpec {
                    position: 0,
                    name: "value_or_path".into(),
                    value_type: ValueType::MimeBlob,
                    required: false,
                    default: None,
                    description: "Inline value, file path, or streamed blob payload".into(),
                },
                ParamSpec {
                    position: 1,
                    name: "mime".into(),
                    value_type: ValueType::String,
                    required: false,
                    default: Some("text/plain;charset=utf-8".into()),
                    description: "Explicit MIME media type override (e.g. `text/plain`, `image/png`)".into(),
                },
            ],
..resource_descriptor("system.clipboard",clipboard_backend)
},
        NamespaceDescriptor{
value_type:ValueType::MimeList.label(),
..resource_descriptor("system.clipboard.formats",clipboard_backend)
},
        NamespaceDescriptor{
value_type:ValueType::Action.label(),
..resource_descriptor("system.clipboard.clear",clipboard_backend)
},
    ]
}

/// Builds the canonical `system.display.*` capability descriptors (`system.display`,
/// `system.display.inventory`, `system.display.capture`, `system.display.preview`).
///
/// Adapters should append these descriptors only when at least one display is present;
/// headless hosts omit them cleanly.
pub fn display_namespace_descriptors(backend: &str) -> Vec<NamespaceDescriptor> {
    let monitor_item_props = vec![
        ItemPropertySpec {
            name: "capture".into(),
            access: NamespaceAccess::Ro,
            value_type: ValueType::MimeBlob,
            description: "Capture an image of this monitor (optional width=32..=3840, mode=rgb|gray, compression=auto|lossless|lossy|none)".into(),
        },
        ItemPropertySpec {
            name: "preview".into(),
            access: NamespaceAccess::Ro,
            value_type: ValueType::MimeBlob,
            description: "Capture a 320px RGB thumbnail preview of this monitor".into(),
        },
    ];

    vec![
        NamespaceDescriptor{
value_type:ValueType::Subtree.label(),
..resource_descriptor("system.display",backend)
},
        NamespaceDescriptor{
item_properties:monitor_item_props,
..resource_descriptor("system.display.inventory",backend)
},
        NamespaceDescriptor{
value_type:ValueType::MimeBlob.label(),
params:vec![
                ParamSpec {
                    position: 0,
                    name: "width".into(),
                    value_type: ValueType::Float {
                        min: 32.0,
                        max: 3840.0,
                    },
                    required: false,
                    default: None,
                    description: "Optional u32 target width in pixels (32..=3840; aspect-ratio height auto-calculated)".into(),
                },
                ParamSpec {
                    position: 1,
                    name: "mode".into(),
                    value_type: ValueType::Enum {
                        values: vec!["rgb".into(), "gray".into()],
                    },
                    required: false,
                    default: Some("rgb".into()),
                    description: "Output PNG color mode (rgb | gray, default rgb)".into(),
                },
            ],
..resource_descriptor("system.display.capture",backend)
},
        NamespaceDescriptor{
value_type:ValueType::MimeBlob.label(),
params:vec![ParamSpec {
                position: 0,
                name: "mode".into(),
                value_type: ValueType::Enum {
                    values: vec!["rgb".into(), "gray".into()],
                },
                required: false,
                default: Some("rgb".into()),
                description: "Output PNG color mode (rgb | gray, default rgb)".into(),
            }],
..resource_descriptor("system.display.preview",backend)
},
    ]
}

/// Builds the `system.display.virtual` descriptor representing demand-activated headless
/// virtual display capability (0% idle load; Local-only by default).
pub fn virtual_display_descriptor(
    backend: &str,
    implemented: bool,
    available: bool,
    setup_item_id: Option<&str>,
    unavailable_reason: Option<&str>,
) -> NamespaceDescriptor {
    let mut availability = CapabilityAvailability::available();
    availability.implemented = implemented;
    if !available {
        availability.session_available = Some(false);
        availability.setup_item_id = setup_item_id.map(ToOwned::to_owned);
        availability.unavailable_reason = unavailable_reason.map(ToOwned::to_owned);
    }
    availability.recompute_status();
    NamespaceDescriptor {
        value_type: "virtual_display_status".into(),
        availability,
        ..resource_descriptor("system.display.virtual", backend)
    }
}

/// Builds the canonical `system.console` and `system.console.inventory` capability descriptors.
///
/// Reflects honest runtime readability (`readable`: true when the caller can read `/dev/vcsa*`,
/// false when `PermissionDenied` due to missing `tty` group membership, linking `setup_item_id`).
pub fn console_descriptors(
    backend: &str,
    readable: bool,
    setup_item_id: Option<&str>,
    unavailable_reason: Option<&str>,
) -> Vec<NamespaceDescriptor> {
    let mut screen_avail = CapabilityAvailability::available();
    if !readable {
        screen_avail.caller_permitted = false;
        screen_avail.setup_item_id = setup_item_id.map(ToOwned::to_owned);
        screen_avail.unavailable_reason = unavailable_reason.map(ToOwned::to_owned);
        screen_avail.recompute_status();
    }

    vec![
        NamespaceDescriptor {
            availability: screen_avail,
            value_type: "console_screen".into(),
            ..resource_descriptor("system.console.screen", backend)
        },
        resource_descriptor("system.console.inventory", backend),
    ]
}
