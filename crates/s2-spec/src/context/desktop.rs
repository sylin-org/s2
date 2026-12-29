//! Desktop resource contracts.
mod devices;
pub use devices::*;
mod console;
pub use console::*;
mod projection;
pub use projection::*;

use crate::PolicyVerb::*;
use crate::catalog::*;
const AUDIO_PLAYBACK_VOLUME_PARAMS: &[StaticParam] = &[StaticParam {
    name: "level",
    value_type: ParamType::Float { min: 0.0, max: 1.0 },
    required: true,
    default: None,
    description: "Normalized volume level between 0.0 and 1.0",
}];
const AUDIO_PLAYBACK_MUTED_PARAMS: &[StaticParam] = &[StaticParam {
    name: "muted",
    value_type: ParamType::Bool,
    required: true,
    default: None,
    description: "Boolean mute flag (true | false)",
}];
const AUDIO_PLAYBACK_DEFAULT_PARAMS: &[StaticParam] = &[StaticParam {
    name: "device_id",
    value_type: ParamType::Ref {
        collection: "system.audio.playback.inventory",
    },
    required: true,
    default: None,
    description: "Playback device ID from `system.audio.playback.inventory`",
}];
const AUDIO_RECORDING_DEFAULT_PARAMS: &[StaticParam] = &[StaticParam {
    name: "device_id",
    value_type: ParamType::Ref {
        collection: "system.audio.recording.inventory",
    },
    required: true,
    default: None,
    description: "Recording device ID from `system.audio.recording.inventory`",
}];
const AUDIO_PLAYBACK_SPECTRUM_PARAMS: &[StaticParam] = &[
    StaticParam {
        name: "bins",
        value_type: ParamType::Enum {
            values: &["3", "8", "16", "24", "32"],
        },
        required: false,
        default: Some("24"),
        description: "Log-spaced perceptual FFT frequency bin count (3 | 8 | 16 | 24 | 32)",
    },
    StaticParam {
        name: "layout",
        value_type: ParamType::Enum {
            values: &["mono", "stereo", "quad", "5.1", "7.1", "native"],
        },
        required: false,
        default: Some("mono"),
        description: "Channel mixing layout (mono | stereo | quad | 5.1 | 7.1 | native)",
    },
];
const APPEARANCE_THEME_PARAMS: &[StaticParam] = &[StaticParam {
    name: "theme",
    value_type: ParamType::Enum {
        values: &["dark", "light"],
    },
    required: true,
    default: None,
    description: "Preferred color theme (`dark` | `light`)",
}];
const APPEARANCE_BACKGROUND_IMAGE_PARAMS: &[StaticParam] = &[
    StaticParam {
        name: "path",
        value_type: ParamType::Path,
        required: true,
        default: None,
        description: "Filesystem path to the wallpaper image",
    },
    StaticParam {
        name: "fit",
        value_type: ParamType::Enum {
            values: &["cover", "contain", "fill", "tile", "center", "span"],
        },
        required: false,
        default: Some("cover"),
        description: "Scaling fit mode (`cover` | `contain` | `fill` | `tile` | `center` | `span`)",
    },
];
const APPEARANCE_BACKGROUND_COLOR_PARAMS: &[StaticParam] = &[StaticParam {
    name: "color",
    value_type: ParamType::Color,
    required: true,
    default: None,
    description: "Hex (`ffffff`, `#fff`) or CSS color name (`slate`, `black`)",
}];
const APPEARANCE_FOREGROUND_COLOR_PARAMS: &[StaticParam] = &[StaticParam {
    name: "color",
    value_type: ParamType::Color,
    required: true,
    default: None,
    description: "Hex (`ffffff`, `#fff`) or CSS color name (`white`, `copper`)",
}];
const CLOCK_TIMEZONE_PARAMS: &[StaticParam] = &[StaticParam {
    name: "timezone",
    value_type: ParamType::String,
    required: true,
    default: None,
    description: "Target timezone identifier (e.g. `UTC`, `America/New_York`)",
}];
const CLOCK_SYNC_PARAMS: &[StaticParam] = &[StaticParam {
    name: "server",
    value_type: ParamType::Host,
    required: false,
    default: None,
    description: "Optional NTP server hostname or IP address",
}];
const CLIPBOARD_PARAMS: &[StaticParam] = &[
    StaticParam {
        name: "value_or_path",
        value_type: ParamType::MimeBlob,
        required: false,
        default: None,
        description: "Inline value, file path, or streamed blob payload",
    },
    StaticParam {
        name: "mime",
        value_type: ParamType::String,
        required: false,
        default: Some("text/plain;charset=utf-8"),
        description: "Explicit MIME media type override (e.g. `text/plain`, `image/png`)",
    },
];
const DISPLAY_CAPTURE_PARAMS: &[StaticParam] = &[
    StaticParam {
        name: "width",
        value_type: ParamType::Float {
            min: 32.0,
            max: 3840.0,
        },
        required: false,
        default: None,
        description: "Optional u32 target width in pixels (32..=3840; aspect-ratio height auto-calculated)",
    },
    StaticParam {
        name: "mode",
        value_type: ParamType::Enum {
            values: &["rgb", "gray"],
        },
        required: false,
        default: Some("rgb"),
        description: "Output PNG color mode (rgb | gray, default rgb)",
    },
];
const DISPLAY_PREVIEW_PARAMS: &[StaticParam] = &[StaticParam {
    name: "mode",
    value_type: ParamType::Enum {
        values: &["rgb", "gray"],
    },
    required: false,
    default: Some("rgb"),
    description: "Output PNG color mode (rgb | gray, default rgb)",
}];
const CAPTURE: &[OperationSpec] = &[
    OperationSpec::on_path("capture", Read, "Read one image.").params(DISPLAY_CAPTURE_PARAMS),
    OperationSpec::on_path("watch", Stream, "Stream captured images.")
        .params(DISPLAY_CAPTURE_PARAMS),
];
#[rustfmt::skip]
pub const MODULE: ContextModule = ContextModule {
    bindings: &[
        ActionBinding::direct("system.clipboard", "clear", "system.clipboard.clear", TargetCardinality::Singleton),
        ActionBinding::direct("system.clock", "sync", "system.clock.sync", TargetCardinality::Singleton),
    ],
    name: "desktop",
    nodes: &[
        node("system.media.pipeline", Shape::Root, &[Read], "object", Access::Private, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Active pipelines in this engine permitted for the caller.").feature("media"),
        node("system.media.pipeline.inventory", Shape::Inventory, &[Read], "MediaPipelineRecord", Access::Private, Some(crate::catalog::bind::<MediaPipelineRecord>()), "Live pipeline statistics. No input names, media content or paths.").feature("media").watch(WatchContract::new(WatchKind::State)),
        node("system.audio", Shape::Root, &[Read], "object", Access::Private, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Summary by direction. Restrict each child independently.").native(),
        node("system.audio.inventory", Shape::Inventory, &[Read], "AudioDeviceRecord", Access::Private, Some(crate::catalog::bind::<crate::AudioDeviceRecord>()), "Union of authorized directional inventories. Qualify IDs by direction. Report partial coverage where allowed.").native().watch(WatchContract::new(WatchKind::State)).columns(&["id","name","direction","is_default","connected","volume","muted"]),
        node("system.audio.playback", Shape::Root, &[Read], "object", Access::Shared, Some(crate::catalog::bind::<Endpoint>()), "Default output summary, inventory and coverage.").inherit("system.audio.playback.inventory"),
        node("system.audio.playback.supported", Shape::Read, &[Read], "bool", Access::Shared, None, "Platform support for this role.").inherit("system.audio.playback.inventory"),
        node("system.audio.playback.present", Shape::Read, &[Read], "bool", Access::Shared, None, "Positive endpoint presence in this direction.").inherit("system.audio.playback.inventory"),
        node("system.audio.playback.available", Shape::Read, &[Read], "bool", Access::Shared, None, "A usable endpoint in the current session.").inherit("system.audio.playback.inventory"),
        node("system.audio.playback.active", Shape::Read, &[Read], "bool", Access::Shared, None, "Observed session activity. Both where measurable.").inherit("system.audio.playback.inventory"),
        node("system.audio.playback.count", Shape::Read, &[Read], "integer", Access::Shared, None, "Complete endpoint total in this direction.").inherit("system.audio.playback.inventory"),
        node("system.audio.playback.inventory", Shape::Inventory, &[Read], "AudioDeviceRecord", Access::Shared, Some(crate::catalog::bind::<crate::AudioDeviceRecord>()), "Output endpoints only.").native().watch(WatchContract::new(WatchKind::State).source("system.audio.inventory")).columns(&["id","name","direction","is_default","connected","volume","muted"]),
        node("system.audio.playback.default", Shape::Control, &[Read,Write], "ref", Access::Shared, None, "Validated playback ID.").params(AUDIO_PLAYBACK_DEFAULT_PARAMS).inherit("system.audio.playback.inventory"),
        node("system.audio.playback.volume", Shape::Control, &[Read,Write], "ratio", Access::Shared, None, "Follow selected output.").params(AUDIO_PLAYBACK_VOLUME_PARAMS).inherit("system.audio.playback.inventory"),
        node("system.audio.playback.muted", Shape::Control, &[Read,Write], "bool", Access::Shared, None, "Follow selected output.").params(AUDIO_PLAYBACK_MUTED_PARAMS).inherit("system.audio.playback.inventory"),
        node("system.audio.playback.spectrum", Shape::Stream, &[Stream], "AudioSpectrumFrame", Access::Shared, Some(crate::catalog::bind::<crate::AudioSpectrumScalar>()), "FFT bands, energy, beat and channel options.").params(AUDIO_PLAYBACK_SPECTRUM_PARAMS).inherit("system.audio.playback.inventory").feature("media").watch(WatchContract::new(WatchKind::PlaybackSpectrum).every(33)),
        node("system.audio.playback.samples", Shape::Stream, &[Stream], "audio samples", Access::Private, None, "PCM source for WAV or composition. Authorize separately from spectrum.").inherit("system.audio.playback.inventory").feature("media").watch(WatchContract::new(WatchKind::PlaybackSamples)),
        node("system.audio.recording", Shape::Root, &[Read], "object", Access::Private, Some(crate::catalog::bind::<Endpoint>()), "Default input summary, inventory and coverage. Includes virtual inputs.").inherit("system.audio.recording.inventory"),
        node("system.audio.recording.supported", Shape::Read, &[Read], "bool", Access::Private, None, "Platform support for this role.").inherit("system.audio.recording.inventory"),
        node("system.audio.recording.present", Shape::Read, &[Read], "bool", Access::Private, None, "Positive endpoint presence in this direction.").inherit("system.audio.recording.inventory"),
        node("system.audio.recording.available", Shape::Read, &[Read], "bool", Access::Private, None, "A usable endpoint in the current session.").inherit("system.audio.recording.inventory"),
        node("system.audio.recording.active", Shape::Read, &[Read], "bool", Access::Private, None, "Observed session activity. Both where measurable.").inherit("system.audio.recording.inventory"),
        node("system.audio.recording.count", Shape::Read, &[Read], "integer", Access::Private, None, "Complete endpoint total in this direction.").inherit("system.audio.recording.inventory"),
        node("system.audio.recording.inventory", Shape::Inventory, &[Read], "AudioDeviceRecord", Access::Private, Some(crate::catalog::bind::<crate::AudioDeviceRecord>()), "Recording endpoints only.").native().watch(WatchContract::new(WatchKind::State).source("system.audio.inventory")).columns(&["id","name","direction","is_default","connected","volume","muted"]),
        node("system.audio.recording.default", Shape::Control, &[Read,Write], "ref", Access::Private, None, "Validated recording ID.").params(AUDIO_RECORDING_DEFAULT_PARAMS).inherit("system.audio.recording.inventory"),
        node("system.audio.recording.volume", Shape::Control, &[Read,Write], "ratio", Access::Private, None, "Follow selected input.").params(AUDIO_PLAYBACK_VOLUME_PARAMS).inherit("system.audio.recording.inventory"),
        node("system.audio.recording.muted", Shape::Control, &[Read,Write], "bool", Access::Private, None, "Follow selected input.").params(AUDIO_PLAYBACK_MUTED_PARAMS).inherit("system.audio.recording.inventory"),
        node("system.audio.recording.spectrum", Shape::Stream, &[Stream], "AudioSpectrumFrame", Access::Private, Some(crate::catalog::bind::<crate::AudioSpectrumScalar>()), "Preserve microphone policy for every spelling.").params(AUDIO_PLAYBACK_SPECTRUM_PARAMS).inherit("system.audio.recording.inventory").feature("media").setup(&["media.ffmpeg"]).watch(WatchContract::new(WatchKind::RecordingSpectrum).every(33)),
        node("system.audio.recording.samples", Shape::Stream, &[Stream], "audio samples", Access::Private, None, "Local by default.").inherit("system.audio.recording.inventory").feature("media").setup(&["media.ffmpeg"]).watch(WatchContract::new(WatchKind::RecordingSamples)),
        node("system.display", Shape::Root, &[Read], "object", Access::Shared, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Display summary with primary identity, dimensions and count.").native(),
        node("system.display.inventory", Shape::Inventory, &[Read], "DisplayMonitorRecord", Access::Shared, Some(crate::catalog::bind::<crate::DisplayMonitorRecord>()), "Monitor geometry, refresh, scaling and primary status.").native().setup(&["media-virtual-display"]).watch(WatchContract::new(WatchKind::State)),
        node("system.display.primary", Shape::Read, &[Read], "Ref", Access::Shared, None, "Explicit primary monitor. No first-row fallback.").inherit("system.display.inventory").setup(&["media-virtual-display"]),
        node("system.display.width", Shape::Read, &[Read], "pixels", Access::Shared, None, "Primary width in pixels.").inherit("system.display.inventory").setup(&["media-virtual-display"]),
        node("system.display.height", Shape::Read, &[Read], "pixels", Access::Shared, None, "Primary height in pixels.").inherit("system.display.inventory").setup(&["media-virtual-display"]),
        node("system.display.capture", Shape::Read, &[Read], "Image", Access::Private, Some(crate::catalog::bind::<crate::DisplayPreviewScalar>()), "Primary or explicit monitor, width, color mode, compression and cadence.").params(DISPLAY_CAPTURE_PARAMS).ops(CAPTURE).native().feature("media").setup(&["media-virtual-display", "media.ffmpeg"]).watch(WatchContract::new(WatchKind::Capture)),
        node("system.display.preview", Shape::Read, &[Read], "Image", Access::Private, Some(crate::catalog::bind::<crate::DisplayPreviewScalar>()), "Documented color-thumbnail preset. Preserve its distinct policy check.").params(DISPLAY_PREVIEW_PARAMS).native().feature("media").setup(&["media-virtual-display", "media.ffmpeg"]).watch(WatchContract::new(WatchKind::Preview)),
        node("system.display.virtual", Shape::Root, &[Read], "object", Access::Private, None, "Virtual display availability and backend readiness. Status does not activate a display.").native().setup(&["media-virtual-display"]),
        node("system.console", Shape::Root, &[Read], "object", Access::Private, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Active virtual terminal metadata only.").inherit("system.console.screen"),
        node("system.console.inventory", Shape::Inventory, &[Read], "ConsoleVtRecord", Access::Private, Some(crate::catalog::bind::<crate::ConsoleVtRecord>()), "Virtual terminals, geometry, active flag and readability.").native().setup(&["priv-tty-console"]).watch(WatchContract::new(WatchKind::State)).columns(&["id","index","active","cols","rows","unicode","readable","device_path"]),
        node("system.console.screen", Shape::Read, &[Read], "ConsoleScreen", Access::Private, None, "Authorized active or selected terminal content with incremental updates.").native().setup(&["priv-tty-console"]).watch(WatchContract::new(WatchKind::Console)),
        node("system.appearance", Shape::Root, &[Read], "object", Access::Shared, None, "Session theme, background and foreground.").native().watch(WatchContract::new(WatchKind::State)),
        node("system.appearance.theme", Shape::Control, &[Read,Write], "enum", Access::Shared, None, "Session theme preference.").params(APPEARANCE_THEME_PARAMS).native(),
        node("system.appearance.background.image", Shape::Control, &[Read,Write], "path", Access::Shared, None, "Image path and fit option.").params(APPEARANCE_BACKGROUND_IMAGE_PARAMS).native(),
        node("system.appearance.background.color", Shape::Control, &[Read,Write], "color", Access::Shared, None, "Solid background color.").params(APPEARANCE_BACKGROUND_COLOR_PARAMS).native(),
        node("system.appearance.foreground.color", Shape::Control, &[Read,Write], "color", Access::Shared, None, "Platform foreground or accent role, qualified in details.").params(APPEARANCE_FOREGROUND_COLOR_PARAMS).native(),
        node("system.clipboard", Shape::Root, &[Read], "object", Access::Clipboard, None, "Protected clipboard status. Reading the parent does not fetch a payload.").params(CLIPBOARD_PARAMS).native().setup(&["desktop.clipboard"]).watch(WatchContract::new(WatchKind::State).snapshot("system.clipboard.formats")),
        node("system.clipboard.content", Shape::Control, &[Read,Write], "blob", Access::Clipboard, None, "Explicit MIME payload with negotiated format. Stream disabled by default.").inherit("system.clipboard").setup(&["desktop.clipboard"]),
        node("system.clipboard.formats", Shape::Table, &[Read], "ClipboardMimeEntry", Access::Clipboard, Some(crate::catalog::bind::<crate::ClipboardMimeEntry>()), "Offered MIME types. Each format represents the same clipboard contents.").native().setup(&["desktop.clipboard"]).watch(WatchContract::new(WatchKind::State).source("system.clipboard")).columns(&["mime","kind","bytes"]),
        node("system.clipboard.clear", Shape::Action, &[Run], "receipt", Access::Clipboard, None, "Explicit clear operation.").native().setup(&["desktop.clipboard"]),
        node("system.clock", Shape::Root, &[Read], "object", Access::Shared, None, "Wall-clock summary.").native(),
        node("system.clock.utc", Shape::Read, &[Read], "datetime", Access::Shared, None, "UTC timestamp.").native(),
        node("system.clock.local", Shape::Read, &[Read], "datetime", Access::Shared, None, "Timestamp including local offset.").native(),
        node("system.clock.timezone", Shape::Control, &[Read,Write], "timezone", Access::Shared, None, "Provider-recognized time zone identifier.").params(CLOCK_TIMEZONE_PARAMS).admin().native(),
        node("system.clock.ntp", Shape::Root, &[Read], "object", Access::Shared, None, "Synchronization status and server.").inherit("system.clock"),
        node("system.clock.ntp.synced", Shape::Read, &[Read], "bool", Access::Shared, None, "Observed synchronization status.").native(),
        node("system.clock.ntp.server", Shape::Read, &[Read], "string", Access::Shared, None, "Mark active versus configured peer in details.").native(),
        node("system.clock.sync", Shape::Action, &[Run], "receipt", Access::Shared, None, "Resynchronize, optionally with the supplied server.").params(CLOCK_SYNC_PARAMS).admin().native(),
    ],
    monikers: &[
        moniker("playback", "system.audio.playback"),
        moniker("recording", "system.audio.recording"),
    ],
};

mod descriptors;
pub use descriptors::*;
