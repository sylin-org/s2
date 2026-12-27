//! Desktop resource contracts.
mod devices;
pub use devices::*;
mod console;
pub use console::*;
mod projection;
pub use projection::*;

use crate::catalog::{Access, ContextModule, Shape, moniker, node};


#[rustfmt::skip]
pub const MODULE: ContextModule = ContextModule {
    name: "desktop",
    nodes: &[
        node("system.media.pipeline", Shape::Root, "object", Access::Private, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Active pipelines in this engine permitted for the caller."),
        node("system.media.pipeline.inventory", Shape::Inventory, "MediaPipelineRecord", Access::Private, Some(crate::catalog::bind::<MediaPipelineRecord>()), "Live pipeline statistics. No input names, media content or paths."),
        node("system.audio", Shape::Root, "object", Access::Private, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Summary by direction. Restrict each child independently."),
        node("system.audio.inventory", Shape::Inventory, "AudioDeviceRecord", Access::Private, Some(crate::catalog::bind::<crate::AudioDeviceRecord>()), "Union of authorized directional inventories. Qualify IDs by direction. Report partial coverage where allowed."),
        node("system.audio.playback", Shape::Root, "object", Access::Shared, Some(crate::catalog::bind::<Endpoint>()), "Default output summary, inventory and coverage."),
        node("system.audio.playback.supported", Shape::Read, "bool", Access::Shared, None, "Platform support for this role."),
        node("system.audio.playback.present", Shape::Read, "bool", Access::Shared, None, "Positive endpoint presence in this direction."),
        node("system.audio.playback.available", Shape::Read, "bool", Access::Shared, None, "A usable endpoint in the current session."),
        node("system.audio.playback.active", Shape::Read, "bool", Access::Shared, None, "Observed session activity. Both where measurable."),
        node("system.audio.playback.count", Shape::Read, "integer", Access::Shared, None, "Complete endpoint total in this direction."),
        node("system.audio.playback.inventory", Shape::Inventory, "AudioDeviceRecord", Access::Shared, Some(crate::catalog::bind::<crate::AudioDeviceRecord>()), "Output endpoints only."),
        node("system.audio.playback.default", Shape::Control, "ref", Access::Shared, None, "Validated playback ID."),
        node("system.audio.playback.volume", Shape::Control, "ratio", Access::Shared, None, "Follow selected output."),
        node("system.audio.playback.muted", Shape::Control, "bool", Access::Shared, None, "Follow selected output."),
        node("system.audio.playback.spectrum", Shape::Stream, "AudioSpectrumFrame", Access::Shared, Some(crate::catalog::bind::<crate::AudioSpectrumScalar>()), "FFT bands, energy, beat and channel options."),
        node("system.audio.playback.samples", Shape::Stream, "audio samples", Access::Private, None, "PCM source for WAV or composition. Authorize separately from spectrum."),
        node("system.audio.recording", Shape::Root, "object", Access::Private, Some(crate::catalog::bind::<Endpoint>()), "Default input summary, inventory and coverage. Includes virtual inputs."),
        node("system.audio.recording.supported", Shape::Read, "bool", Access::Private, None, "Platform support for this role."),
        node("system.audio.recording.present", Shape::Read, "bool", Access::Private, None, "Positive endpoint presence in this direction."),
        node("system.audio.recording.available", Shape::Read, "bool", Access::Private, None, "A usable endpoint in the current session."),
        node("system.audio.recording.active", Shape::Read, "bool", Access::Private, None, "Observed session activity. Both where measurable."),
        node("system.audio.recording.count", Shape::Read, "integer", Access::Private, None, "Complete endpoint total in this direction."),
        node("system.audio.recording.inventory", Shape::Inventory, "AudioDeviceRecord", Access::Private, Some(crate::catalog::bind::<crate::AudioDeviceRecord>()), "Recording endpoints only."),
        node("system.audio.recording.default", Shape::Control, "ref", Access::Private, None, "Validated recording ID."),
        node("system.audio.recording.volume", Shape::Control, "ratio", Access::Private, None, "Follow selected input."),
        node("system.audio.recording.muted", Shape::Control, "bool", Access::Private, None, "Follow selected input."),
        node("system.audio.recording.spectrum", Shape::Stream, "AudioSpectrumFrame", Access::Private, Some(crate::catalog::bind::<crate::AudioSpectrumScalar>()), "Preserve microphone policy for every spelling."),
        node("system.audio.recording.samples", Shape::Stream, "audio samples", Access::Private, None, "Local by default."),
        node("system.display", Shape::Root, "object", Access::Shared, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Display summary with primary identity, dimensions and count."),
        node("system.display.inventory", Shape::Inventory, "DisplayMonitorRecord", Access::Shared, Some(crate::catalog::bind::<crate::DisplayMonitorRecord>()), "Monitor geometry, refresh, scaling and primary status."),
        node("system.display.primary", Shape::Read, "Ref", Access::Shared, None, "Explicit primary monitor. No first-row fallback."),
        node("system.display.width", Shape::Read, "pixels", Access::Shared, None, "Primary width in pixels."),
        node("system.display.height", Shape::Read, "pixels", Access::Shared, None, "Primary height in pixels."),
        node("system.display.capture", Shape::Read, "Image", Access::Private, Some(crate::catalog::bind::<crate::DisplayPreviewScalar>()), "Primary or explicit monitor, width, color mode, compression and cadence."),
        node("system.display.preview", Shape::Read, "Image", Access::Private, Some(crate::catalog::bind::<crate::DisplayPreviewScalar>()), "Documented color-thumbnail preset. Preserve its distinct policy check."),
        node("system.display.virtual", Shape::Root, "object", Access::Private, None, "Virtual display availability and backend readiness. Status does not activate a display."),
        node("system.console", Shape::Root, "object", Access::Private, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Active virtual terminal metadata only."),
        node("system.console.inventory", Shape::Inventory, "ConsoleVtRecord", Access::Private, Some(crate::catalog::bind::<crate::ConsoleVtRecord>()), "Virtual terminals, geometry, active flag and readability."),
        node("system.console.screen", Shape::Read, "ConsoleScreen", Access::Private, None, "Authorized active or selected terminal content with incremental updates."),
        node("system.appearance", Shape::Root, "object", Access::Shared, None, "Session theme, background and foreground."),
        node("system.appearance.theme", Shape::Control, "enum", Access::Shared, None, "Session theme preference."),
        node("system.appearance.background.image", Shape::Control, "path", Access::Shared, None, "Image path and fit option."),
        node("system.appearance.background.color", Shape::Control, "color", Access::Shared, None, "Solid background color."),
        node("system.appearance.foreground.color", Shape::Control, "color", Access::Shared, None, "Platform foreground or accent role, qualified in details."),
        node("system.clipboard", Shape::Root, "object", Access::Clipboard, None, "Protected clipboard status. Reading the parent does not fetch a payload."),
        node("system.clipboard.content", Shape::Control, "blob", Access::Clipboard, None, "Explicit MIME payload with negotiated format. Stream disabled by default."),
        node("system.clipboard.formats", Shape::Table, "ClipboardMimeEntry", Access::Clipboard, Some(crate::catalog::bind::<crate::ClipboardMimeEntry>()), "Offered MIME types. Each format represents the same clipboard contents."),
        node("system.clipboard.clear", Shape::Action, "receipt", Access::Clipboard, None, "Explicit clear operation."),
        node("system.clock", Shape::Root, "object", Access::Shared, None, "Wall-clock summary."),
        node("system.clock.utc", Shape::Read, "datetime", Access::Shared, None, "UTC timestamp."),
        node("system.clock.local", Shape::Read, "datetime", Access::Shared, None, "Timestamp including local offset."),
        node("system.clock.timezone", Shape::Control, "timezone", Access::Shared, None, "Provider-recognized time zone identifier."),
        node("system.clock.ntp", Shape::Root, "object", Access::Shared, None, "Synchronization status and server."),
        node("system.clock.ntp.synced", Shape::Read, "bool", Access::Shared, None, "Observed synchronization status."),
        node("system.clock.ntp.server", Shape::Read, "string", Access::Shared, None, "Mark active versus configured peer in details."),
        node("system.clock.sync", Shape::Action, "receipt", Access::Shared, None, "Resynchronize, optionally with the supplied server."),
    ],
    monikers: &[
        moniker("playback", "system.audio.playback"),
        moniker("recording", "system.audio.recording"),
    ],
};

mod descriptors;
pub use descriptors::*;
