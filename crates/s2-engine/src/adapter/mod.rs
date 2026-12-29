use crate::S2Response;
#[cfg(feature = "media")]
pub use crate::display::DisplayCaptureSession;
#[cfg(feature = "media")]
use crate::display::RawDisplayImage;
#[cfg(feature = "media")]
use crate::dsp::{AudioCaptureInfo, RawAudioChunk};
#[cfg(feature = "media")]
pub use crate::pipeline::{
    AudioEncoderSession, EncodedAudioChunk, EncodedVideoChunk, VideoEncoderSession,
};
#[cfg(feature = "media")]
use s2_spec::DisplayCaptureOptions;
pub use s2_spec::S2Error;
use s2_spec::{
    AdapterInfo, AnomalyFinding, AnomalySeverity, AudioDeviceRecord, AudioDirection, BusFamily,
    CapabilityPolicy, CapabilityStatus, CardHealth, CardMode, CardTrust, ClipboardMimeEntry,
    ConsoleScreen, ConsoleVtRecord, CoverageState, DependencyRelation, DeviceClass, DeviceExport,
    DeviceRecord, DisplayMonitorRecord, DoctorReport, ElevationLevel, FleetFailureKind,
    HostSnapshot, KoiSpaceSummary, MachineCard, MemoryMedium, MemoryPool, MetricSample,
    MutationReceipt, NamespaceAccess, NamespaceDescriptor, NamespaceKind, NamespacePath,
    NamespaceReadReport, NamespaceReceipt, NamespaceSensitivity, NamespaceValue,
    ObservationCoverage, PackageManagerInfo, PackageParadigm, PackageRecord, PolicyVerb, PortForm,
    PowerStatus, ProcessRecord, RawDeviceAtom, RawMemoryPoolAtom, RawProcessAtom, RawServiceAtom,
    RawSocketAtom, RawStorageVolumeAtom, ReceiptOutcome, ResourceWireQuery, ServiceDependency,
    ServiceExposure, ServiceKind, ServiceRecord, ServiceRecoveryAction, ServiceStartMode,
    ServiceStatus, ServiceVerb, SessionEntry, SessionOverview, SetupCheckItem, SetupItemStatus,
    SetupReport, SocketBinding, SocketProto, SocketState, SourceObservation, StorageVolume,
    SystemUpdateStatus, ThisRollup, TrustRing, UpdateScope, WolNicInfo, console_descriptors,
    display_namespace_descriptors, normalize_color_token, packages_namespace_descriptors,
    plan_service_impact, power_namespace_descriptors, round_ratio, session_namespace_descriptors,
    substrate_namespace_descriptors, system_events_descriptor, system_name_descriptor,
    update_namespace_descriptors, validate_package_name, wave1_namespace_descriptors,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
#[cfg(feature = "media")]
use std::sync::atomic::AtomicBool;
#[cfg(feature = "media")]
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
#[cfg(feature = "media")]
use tokio::sync::broadcast;

mod audit;
mod fixture;
mod fixture_fleet;
mod fleet;
mod inventory;
mod metrics;
mod platform;
mod service;
pub use service::*;
pub mod telemetry;
#[cfg(feature = "media")]
pub use s2_media::adapter::*;

pub use audit::*;
pub use fixture::FixtureAdapter;
pub use fixture_fleet::FixtureFleetProvider;
pub use fleet::*;
pub use inventory::*;
pub use metrics::standard_metrics;
pub use platform::*;

#[cfg(test)]
mod tests;
