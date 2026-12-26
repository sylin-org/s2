#[cfg(feature = "media")]
use s2_spec::{DisplayCaptureOptions, DisplayColorMode};
#[cfg(feature = "media")]
pub use crate::display::DisplayCaptureSession;
#[cfg(feature = "media")]
use crate::display::{EncodedDisplayImage, RawDisplayImage};
#[cfg(feature = "media")]
use crate::dsp::{AudioCaptureInfo, RawAudioChunk};
#[cfg(feature = "media")]
pub use crate::pipeline::{
    AudioEncoderSession, EncodedAudioChunk, EncodedVideoChunk, VideoEncoderSession,
};
use crate::S2Response;
use s2_spec::{
    AdapterInfo, AnomalyFinding, AnomalySeverity, AudioDeviceRecord, AudioDirection, BusFamily,
    CanonicalDomain, CapabilityPolicy, CapabilityStatus, CardHealth, CardMode, CardTrust,
    ClipboardMimeEntry, ConsoleScreen, ConsoleVtRecord, CoverageState, DependencyRelation, DeviceClass, DeviceExport,
    DeviceRecord, DisplayMonitorRecord, DoctorReport,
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
#[cfg(feature = "media")]
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
#[cfg(feature = "media")]
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use thiserror::Error;
#[cfg(feature = "media")]
use tokio::sync::broadcast;

mod audit;
mod fleet;
mod fixture;
mod fixture_fleet;
mod inventory;
mod platform;
pub mod telemetry;
#[cfg(feature = "media")]
mod media;
#[cfg(feature = "media")]
pub use media::*;

pub use audit::*;
pub use fleet::*;
pub use fixture::FixtureAdapter;
pub use fixture_fleet::FixtureFleetProvider;
pub use inventory::*;
pub use platform::*;

#[cfg(test)]
mod tests;
