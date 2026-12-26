//! Native Win32 OS-pushed system events (`IMMNotificationClient` + `RegNotifyChangeKeyValue`).
//!
//! Lazily initialized ONCE via [`OnceLock`] only when [`subscribe_system_events`] or
//! [`wait_namespace_event`] is called for a natively monitored namespace — zero idle
//! background threads or CPU cost for one-shot CLI invocations (`s2 this`, `s2 doctor`, etc.).

use crate::win32_util::{OwnedRegKey, to_wide};
use s2_spec::SystemEventRecord;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

use windows::Win32::Foundation::{
    E_NOINTERFACE, E_POINTER, PROPERTYKEY, RPC_E_CHANGED_MODE, S_OK,
};
use windows::Win32::Media::Audio::{
    DEVICE_STATE, DEVICE_STATE_ACTIVE, DEVICE_STATE_DISABLED, DEVICE_STATE_NOTPRESENT,
    DEVICE_STATE_UNPLUGGED, EDataFlow, ERole, IMMDeviceEnumerator, IMMNotificationClient,
    IMMNotificationClient_Impl, IMMNotificationClient_Vtbl, MMDeviceEnumerator, eCapture, eConsole,
    eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_NOTIFY, REG_NOTIFY_CHANGE_LAST_SET, RegNotifyChangeKeyValue,
    RegOpenKeyExW,
};
use windows::core::{
    ComObject, ComObjectInner, GUID, HRESULT, IUnknown, IUnknownImpl, Interface, PCWSTR,
    Result as WinResult,
};

const EVENT_CHANNEL_CAPACITY: usize = 64;
const AUDIO_EVENT_SOURCE: &str = "windows/mmdevice";
const APPEARANCE_EVENT_SOURCE: &str = "windows/registry";
const PERSONALIZE_SUBKEY: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";

/// Monitored native namespace wake domains backed by OS push notifications.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WakeDomain {
    Audio,
    Appearance,
}

/// Maps a canonical `system.*` namespace to its natively pushed [`WakeDomain`], if any.
pub(crate) fn wake_domain_for_namespace(namespace: &str) -> Option<WakeDomain> {
    let ns = namespace.trim().to_ascii_lowercase();
    if ns == "system.audio" || ns.starts_with("system.audio.") {
        Some(WakeDomain::Audio)
    } else if ns == "system.appearance" || ns.starts_with("system.appearance.") {
        Some(WakeDomain::Appearance)
    } else {
        None
    }
}

/// Maps a Win32 Core Audio `DEVICE_STATE` flag to a normalized S² system event verb.
pub(crate) fn map_device_state_to_event(state: DEVICE_STATE) -> Option<&'static str> {
    match state {
        DEVICE_STATE_ACTIVE => Some("connect"),
        DEVICE_STATE_UNPLUGGED | DEVICE_STATE_NOTPRESENT | DEVICE_STATE_DISABLED => {
            Some("disconnect")
        }
        _ => None,
    }
}

fn device_state_detail(state: DEVICE_STATE) -> &'static str {
    match state {
        DEVICE_STATE_ACTIVE => "Audio endpoint became active",
        DEVICE_STATE_UNPLUGGED => "Audio endpoint unplugged",
        DEVICE_STATE_NOTPRESENT => "Audio endpoint not present",
        DEVICE_STATE_DISABLED => "Audio endpoint disabled",
        _ => "Audio endpoint state changed",
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64)
}

/// Safely decodes a Win32 `PCWSTR` into a UTF-8 `String` (empty if null).
///
/// # Safety
/// `ptr` must be either null or point to a valid NUL-terminated UTF-16 string.
unsafe fn decode_pcwstr(ptr: &PCWSTR) -> String {
    if ptr.is_null() {
        return String::new();
    }
    // SAFETY: Caller guarantees `ptr` points to a valid NUL-terminated UTF-16 buffer.
    unsafe { ptr.to_string().unwrap_or_default() }
}

/// Monotonic epoch + [`Condvar`] wake primitive for sub-millisecond namespace change wakeups.
struct WakeSignal {
    epoch: Mutex<u64>,
    cv: Condvar,
}

impl WakeSignal {
    fn new() -> Self {
        Self {
            epoch: Mutex::new(0),
            cv: Condvar::new(),
        }
    }

    fn notify(&self) {
        let mut guard = self
            .epoch
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = guard.wrapping_add(1);
        self.cv.notify_all();
    }

    fn wait(&self, timeout: Duration) -> bool {
        let mut guard = self
            .epoch
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let start_epoch = *guard;
        let deadline = Instant::now() + timeout;

        loop {
            if *guard != start_epoch {
                return true;
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            if remaining.is_zero() {
                return false;
            }
            let (next_guard, wait_res) = self
                .cv
                .wait_timeout(guard, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard = next_guard;
            if *guard != start_epoch {
                return true;
            }
            if wait_res.timed_out() {
                return false;
            }
        }
    }
}

/// Shared lazy hub multiplexing Win32 Core Audio (`IMMNotificationClient`) and
/// Registry (`RegNotifyChangeKeyValue`) push notifications.
pub(crate) struct WindowsEventHub {
    tx: broadcast::Sender<SystemEventRecord>,
    next_id: AtomicU64,
    audio_wake: WakeSignal,
    appearance_wake: WakeSignal,
}

impl WindowsEventHub {
    /// Creates an isolated hub without spawning OS watcher threads (used for unit tests
    /// and as the core state owned by the global lazy singleton).
    pub(crate) fn new_detached() -> Arc<Self> {
        let (tx, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        Arc::new(Self {
            tx,
            next_id: AtomicU64::new(1),
            audio_wake: WakeSignal::new(),
            appearance_wake: WakeSignal::new(),
        })
    }

    /// Creates the hub and spawns the two zero-polling OS listener threads:
    /// - `s2-win-audio-events` (`IMMNotificationClient`)
    /// - `s2-win-appearance-events` (`RegNotifyChangeKeyValue`)
    fn start_native() -> Arc<Self> {
        let hub = Self::new_detached();
        spawn_audio_event_thread(Arc::clone(&hub));
        spawn_appearance_event_thread(Arc::clone(&hub));
        hub
    }

    /// Subscribes to the live broadcast stream of native OS [`SystemEventRecord`]s.
    pub(crate) fn subscribe(&self) -> broadcast::Receiver<SystemEventRecord> {
        self.tx.subscribe()
    }

    /// Emits a structured [`SystemEventRecord`] with a monotonic `ev-N` ID and wakes
    /// any threads waiting on the associated [`WakeDomain`].
    pub(crate) fn emit(
        &self,
        category: &str,
        event: &str,
        target: String,
        detail: &str,
        source: &str,
        wake: Option<WakeDomain>,
    ) -> SystemEventRecord {
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
        let record = SystemEventRecord {
            id: format!("ev-{seq}"),
            ts_ms: now_epoch_ms(),
            category: category.to_owned(),
            event: event.to_owned(),
            target,
            detail: detail.to_owned(),
            source: source.to_owned(),
        };
        let _ = self.tx.send(record.clone());
        match wake {
            Some(WakeDomain::Audio) => self.audio_wake.notify(),
            Some(WakeDomain::Appearance) => self.appearance_wake.notify(),
            None => {}
        }
        record
    }

    /// Blocks up to `timeout` waiting for an event on the specified namespace.
    /// Returns `true` immediately when woken by an event, or `false` on timeout.
    pub(crate) fn wait_namespace(&self, namespace: &str, timeout: Duration) -> bool {
        match wake_domain_for_namespace(namespace) {
            Some(WakeDomain::Audio) => self.audio_wake.wait(timeout),
            Some(WakeDomain::Appearance) => self.appearance_wake.wait(timeout),
            None => {
                std::thread::sleep(timeout);
                false
            }
        }
    }
}

fn global_hub() -> &'static Arc<WindowsEventHub> {
    static EVENT_HUB: OnceLock<Arc<WindowsEventHub>> = OnceLock::new();
    EVENT_HUB.get_or_init(WindowsEventHub::start_native)
}

/// Subscribes to the lazily-started Win32 OS system event stream.
pub fn subscribe_system_events() -> broadcast::Receiver<SystemEventRecord> {
    global_hub().subscribe()
}

/// Blocks up to `timeout` waiting for a native OS push event on `namespace`.
///
/// Only initializes the background Win32 watcher hub when `namespace` matches a natively
/// monitored domain (`system.audio.*` or `system.appearance.*`).
pub fn wait_namespace_event(namespace: &str, timeout: Duration) -> bool {
    if wake_domain_for_namespace(namespace).is_none() {
        std::thread::sleep(timeout);
        return false;
    }
    global_hub().wait_namespace(namespace, timeout)
}

// ============================================================================
// A. Win32 Core Audio `IMMNotificationClient` (Zero-Polling Hot-Plug Watcher)
// ============================================================================

struct ComApartmentGuard {
    should_uninit: bool,
}

impl ComApartmentGuard {
    fn init_mta() -> Option<Self> {
        // SAFETY: Initializing COM MTA on this dedicated thread is safe.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Some(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Some(Self {
                should_uninit: false,
            })
        } else {
            None
        }
    }
}

impl Drop for ComApartmentGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: Paired 1-to-1 with a successful `CoInitializeEx` on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// Inner state for our native COM `IMMNotificationClient` receiver.
struct AudioNotificationClient {
    hub: Arc<WindowsEventHub>,
}

/// Native COM object implementing `IMMNotificationClient` via `IMMNotificationClient_Vtbl::new`.
///
/// Layout guarantee: `#[repr(C)]` places `vtable` at offset 0, matching the COM ABI
/// expected by `IMMNotificationClient_Vtbl::new::<Self, 0>()`.
#[repr(C)]
struct AudioNotificationClientImpl {
    vtable: &'static IMMNotificationClient_Vtbl,
    count: AtomicU32,
    inner: AudioNotificationClient,
}

impl AudioNotificationClientImpl {
    const VTABLE: IMMNotificationClient_Vtbl = IMMNotificationClient_Vtbl::new::<Self, 0>();

    fn into_com_interface(hub: Arc<WindowsEventHub>) -> IMMNotificationClient {
        let boxed = Box::new(Self {
            vtable: &Self::VTABLE,
            count: AtomicU32::new(1),
            inner: AudioNotificationClient { hub },
        });
        let raw = Box::into_raw(boxed).cast::<c_void>();
        // SAFETY: `raw` is a heap-allocated `#[repr(C)]` COM object whose first field is
        // `&'static IMMNotificationClient_Vtbl` and whose initial reference count is 1.
        // Ownership of that reference transfers to the returned `IMMNotificationClient`.
        unsafe { IMMNotificationClient::from_raw(raw) }
    }
}

impl ComObjectInner for AudioNotificationClient {
    type Outer = AudioNotificationClientImpl;

    fn into_object(self) -> ComObject<Self> {
        let boxed = Box::new(AudioNotificationClientImpl {
            vtable: &AudioNotificationClientImpl::VTABLE,
            count: AtomicU32::new(1),
            inner: self,
        });
        // SAFETY: `Box::into_raw` is always non-null and initialized with refcount 1.
        unsafe { ComObject::from_raw(std::ptr::NonNull::new_unchecked(Box::into_raw(boxed))) }
    }
}

#[allow(non_snake_case)]
impl IUnknownImpl for AudioNotificationClientImpl {
    type Impl = AudioNotificationClient;

    fn get_impl(&self) -> &Self::Impl {
        &self.inner
    }

    fn get_impl_mut(&mut self) -> &mut Self::Impl {
        &mut self.inner
    }

    fn into_inner(self) -> Self::Impl {
        self.inner
    }

    unsafe fn QueryInterface(&self, iid: *const GUID, interface: *mut *mut c_void) -> HRESULT {
        if interface.is_null() {
            return E_POINTER;
        }
        if iid.is_null() {
            // SAFETY: Caller passed a non-null `interface` out pointer.
            unsafe { *interface = std::ptr::null_mut() };
            return E_POINTER;
        }
        // SAFETY: `iid` is non-null per COM contract.
        let requested = unsafe { *iid };
        if requested == IUnknown::IID || requested == IMMNotificationClient::IID {
            // SAFETY: `interface` is non-null; `self` begins with `IMMNotificationClient_Vtbl`.
            unsafe {
                *interface = std::ptr::from_ref(self).cast_mut().cast::<c_void>();
            }
            self.AddRef();
            S_OK
        } else {
            // SAFETY: `interface` is non-null; COM requires nulling it on `E_NOINTERFACE`.
            unsafe { *interface = std::ptr::null_mut() };
            E_NOINTERFACE
        }
    }

    fn AddRef(&self) -> u32 {
        self.count.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe fn Release(self_: *mut Self) -> u32 {
        // SAFETY: `self_` was allocated via `Box::into_raw` with valid non-zero refcount.
        let remaining = unsafe { (*self_).count.fetch_sub(1, Ordering::Release) }.saturating_sub(1);
        if remaining == 0 {
            fence(Ordering::Acquire);
            // SAFETY: Refcount reached zero with acquire fence; exclusively own `self_`.
            drop(unsafe { Box::from_raw(self_) });
        }
        remaining
    }

    fn is_reference_count_one(&self) -> bool {
        self.count.load(Ordering::Acquire) == 1
    }

    unsafe fn GetTrustLevel(&self, value: *mut i32) -> HRESULT {
        if value.is_null() {
            return E_POINTER;
        }
        // SAFETY: `value` is non-null.
        unsafe { *value = 0 };
        S_OK
    }

    fn to_object(&self) -> ComObject<Self::Impl> {
        self.AddRef();
        // SAFETY: `self` is a live heap-allocated `AudioNotificationClientImpl` with incremented refcount.
        unsafe {
            ComObject::from_raw(std::ptr::NonNull::new_unchecked(
                std::ptr::from_ref(self).cast_mut(),
            ))
        }
    }
}

#[allow(non_snake_case)]
impl IMMNotificationClient_Impl for AudioNotificationClientImpl {
    fn OnDeviceStateChanged(
        &self,
        pwstrdeviceid: &PCWSTR,
        dwnewstate: DEVICE_STATE,
    ) -> WinResult<()> {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let Some(event) = map_device_state_to_event(dwnewstate) else {
                return;
            };
            // SAFETY: Windows Core Audio supplies a valid NUL-terminated UTF-16 ID or null.
            let device_id = unsafe { decode_pcwstr(pwstrdeviceid) };
            let target = if device_id.is_empty() {
                "unknown".to_owned()
            } else {
                device_id
            };
            self.inner.hub.emit(
                "audio.device",
                event,
                target,
                device_state_detail(dwnewstate),
                AUDIO_EVENT_SOURCE,
                Some(WakeDomain::Audio),
            );
        }));
        Ok(())
    }

    fn OnDeviceAdded(&self, pwstrdeviceid: &PCWSTR) -> WinResult<()> {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: Windows Core Audio supplies a valid NUL-terminated UTF-16 ID or null.
            let device_id = unsafe { decode_pcwstr(pwstrdeviceid) };
            let target = if device_id.is_empty() {
                "unknown".to_owned()
            } else {
                device_id
            };
            self.inner.hub.emit(
                "audio.device",
                "connect",
                target,
                "Audio endpoint added",
                AUDIO_EVENT_SOURCE,
                Some(WakeDomain::Audio),
            );
        }));
        Ok(())
    }

    fn OnDeviceRemoved(&self, pwstrdeviceid: &PCWSTR) -> WinResult<()> {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: Windows Core Audio supplies a valid NUL-terminated UTF-16 ID or null.
            let device_id = unsafe { decode_pcwstr(pwstrdeviceid) };
            let target = if device_id.is_empty() {
                "unknown".to_owned()
            } else {
                device_id
            };
            self.inner.hub.emit(
                "audio.device",
                "disconnect",
                target,
                "Audio endpoint removed",
                AUDIO_EVENT_SOURCE,
                Some(WakeDomain::Audio),
            );
        }));
        Ok(())
    }

    fn OnDefaultDeviceChanged(
        &self,
        flow: EDataFlow,
        role: ERole,
        pwstrdefaultdeviceid: &PCWSTR,
    ) -> WinResult<()> {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // Filter to `eConsole` to prevent 3x duplicate emissions for
            // `eConsole` + `eMultimedia` + `eCommunications`.
            if role != eConsole {
                return;
            }
            // SAFETY: Windows Core Audio supplies a valid NUL-terminated UTF-16 ID or null.
            let device_id = unsafe { decode_pcwstr(pwstrdefaultdeviceid) };
            let target = if device_id.is_empty() {
                "none".to_owned()
            } else {
                device_id
            };
            let detail = match flow {
                f if f == eRender => "Default playback endpoint switched",
                f if f == eCapture => "Default recording endpoint switched",
                _ => "Default playback/recording endpoint switched",
            };
            self.inner.hub.emit(
                "audio.device",
                "default_changed",
                target,
                detail,
                AUDIO_EVENT_SOURCE,
                Some(WakeDomain::Audio),
            );
        }));
        Ok(())
    }

    fn OnPropertyValueChanged(&self, _pwstrdeviceid: &PCWSTR, _key: &PROPERTYKEY) -> WinResult<()> {
        // No-op to avoid noisy audio endpoint property updates.
        Ok(())
    }
}

fn spawn_audio_event_thread(hub: Arc<WindowsEventHub>) {
    let _ = std::thread::Builder::new()
        .name("s2-win-audio-events".into())
        .spawn(move || {
            // Declare `_com` first so all COM interfaces drop before `CoUninitialize`.
            let Some(_com) = ComApartmentGuard::init_mta() else {
                return;
            };
            // SAFETY: COM MTA is initialized on this thread.
            let Ok(enumerator) =
                (unsafe { CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) })
            else {
                return;
            };
            let client = AudioNotificationClientImpl::into_com_interface(hub);
            // SAFETY: `enumerator` and `client` stay alive for the remainder of the thread.
            if unsafe { enumerator.RegisterEndpointNotificationCallback(&client) }.is_err() {
                return;
            }

            // MTA COM delivers callbacks on RPC worker threads; park at 0% CPU until process exit
            // while keeping `enumerator`, `client`, and the COM apartment alive.
            loop {
                std::thread::park();
            }
        });
}

// ============================================================================
// B. Win32 Registry Appearance Watcher (`RegNotifyChangeKeyValue`)
// ============================================================================

fn spawn_appearance_event_thread(hub: Arc<WindowsEventHub>) {
    let _ = std::thread::Builder::new()
        .name("s2-win-appearance-events".into())
        .spawn(move || {
            let subkey_w = to_wide(PERSONALIZE_SUBKEY);
            let mut hkey = HKEY::default();
            // SAFETY: `subkey_w` is NUL-terminated UTF-16; `hkey` receives the opened handle.
            let status = unsafe {
                RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    PCWSTR(subkey_w.as_ptr()),
                    Some(0),
                    KEY_NOTIFY,
                    &mut hkey,
                )
            };
            if status.is_err() || hkey.is_invalid() {
                return;
            }
            let _guard = OwnedRegKey(hkey);

            loop {
                // SAFETY: `hkey` is open with `KEY_NOTIFY`; synchronous call blocks in kernel
                // at 0% CPU until any value under `Personalize` changes.
                let wait_status = unsafe {
                    RegNotifyChangeKeyValue(
                        hkey,
                        false,
                        REG_NOTIFY_CHANGE_LAST_SET,
                        None,
                        false,
                    )
                };
                if wait_status.is_err() {
                    break;
                }
                hub.emit(
                    "appearance",
                    "changed",
                    "system.appearance.theme".to_owned(),
                    "Windows theme/personalization setting changed",
                    APPEARANCE_EVENT_SOURCE,
                    Some(WakeDomain::Appearance),
                );
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_map_device_state_to_event() {
        assert_eq!(map_device_state_to_event(DEVICE_STATE_ACTIVE), Some("connect"));
        assert_eq!(
            map_device_state_to_event(DEVICE_STATE_UNPLUGGED),
            Some("disconnect")
        );
        assert_eq!(
            map_device_state_to_event(DEVICE_STATE_NOTPRESENT),
            Some("disconnect")
        );
        assert_eq!(
            map_device_state_to_event(DEVICE_STATE_DISABLED),
            Some("disconnect")
        );
        assert_eq!(map_device_state_to_event(DEVICE_STATE(0)), None);
        assert_eq!(map_device_state_to_event(DEVICE_STATE(0x100)), None);
    }

    #[test]
    fn unit_wake_domain_namespace_matching() {
        assert_eq!(
            wake_domain_for_namespace("system.audio.inventory"),
            Some(WakeDomain::Audio)
        );
        assert_eq!(
            wake_domain_for_namespace("system.audio.playback.default"),
            Some(WakeDomain::Audio)
        );
        assert_eq!(
            wake_domain_for_namespace("system.appearance"),
            Some(WakeDomain::Appearance)
        );
        assert_eq!(
            wake_domain_for_namespace("system.appearance.theme"),
            Some(WakeDomain::Appearance)
        );
        assert_eq!(wake_domain_for_namespace("system.display.inventory"), None);
        assert_eq!(wake_domain_for_namespace("system.clipboard"), None);
    }

    #[test]
    fn unit_event_hub_broadcast_and_sub_20ms_condvar_wake() {
        let hub = WindowsEventHub::new_detached();
        let mut rx = hub.subscribe();

        // 1. Audio condvar wakes well under 20ms when a synthetic audio event is emitted.
        let hub_wait = Arc::clone(&hub);
        let waiter = std::thread::spawn(move || {
            let t0 = Instant::now();
            let woke = hub_wait.wait_namespace("system.audio.inventory", Duration::from_secs(2));
            (woke, t0.elapsed())
        });

        // Give the waiter thread a moment to enter `Condvar::wait_timeout`.
        std::thread::sleep(Duration::from_millis(10));
        let emit_at = Instant::now();
        let emitted = hub.emit(
            "audio.device",
            "connect",
            "{0.0.0.00000000}.{bt-headset}".to_owned(),
            "Audio endpoint added",
            AUDIO_EVENT_SOURCE,
            Some(WakeDomain::Audio),
        );

        let (woke, _total_wait) = waiter.join().expect("audio waiter thread");
        let wake_latency = emit_at.elapsed();
        assert!(woke, "expected audio condvar waiter to wake early");
        assert!(
            wake_latency < Duration::from_millis(20),
            "expected < 20ms condvar wake latency, got {wake_latency:?}"
        );

        let received = rx.try_recv().expect("broadcast audio event");
        assert_eq!(received, emitted);
        assert_eq!(received.id, "ev-1");
        assert_eq!(received.category, "audio.device");
        assert_eq!(received.event, "connect");
        assert_eq!(received.source, "windows/mmdevice");

        // 2. Appearance condvar wakes well under 20ms when a synthetic appearance event is emitted.
        let hub_app = Arc::clone(&hub);
        let app_waiter = std::thread::spawn(move || {
            hub_app.wait_namespace("system.appearance", Duration::from_secs(2))
        });

        std::thread::sleep(Duration::from_millis(10));
        let app_emit_at = Instant::now();
        let app_ev = hub.emit(
            "appearance",
            "changed",
            "system.appearance.theme".to_owned(),
            "Windows theme/personalization setting changed",
            APPEARANCE_EVENT_SOURCE,
            Some(WakeDomain::Appearance),
        );

        assert!(
            app_waiter.join().expect("appearance waiter thread"),
            "expected appearance condvar waiter to wake early"
        );
        let app_wake_latency = app_emit_at.elapsed();
        assert!(
            app_wake_latency < Duration::from_millis(20),
            "expected < 20ms appearance condvar wake latency, got {app_wake_latency:?}"
        );

        let received2 = rx.try_recv().expect("broadcast appearance event");
        assert_eq!(received2, app_ev);
        assert_eq!(received2.id, "ev-2");
        assert_eq!(received2.category, "appearance");
        assert_eq!(received2.event, "changed");
        assert_eq!(received2.source, "windows/registry");

        // 3. Timeout path returns `false` cleanly when no event fires.
        assert!(!hub.wait_namespace("system.audio.inventory", Duration::from_millis(10)));
    }

    #[test]
    fn unit_com_notification_client_callbacks_and_role_filtering() {
        use windows::Win32::Media::Audio::{eCommunications, eMultimedia};

        let hub = WindowsEventHub::new_detached();
        let mut rx = hub.subscribe();
        let client = AudioNotificationClientImpl::into_com_interface(Arc::clone(&hub));

        // Verify COM `QueryInterface` for `IUnknown` and `IMMNotificationClient`.
        let unk: IUnknown = client.cast().expect("cast to IUnknown");
        let back: IMMNotificationClient = unk.cast().expect("cast back to IMMNotificationClient");
        drop(unk);

        let dev_id = to_wide("{0.0.0.00000000}.{test-bt-headset}");
        let dev_pcwstr = PCWSTR(dev_id.as_ptr());

        // SAFETY: Invoking our own COM vtable methods with valid NUL-terminated UTF-16 strings.
        unsafe {
            back.OnDeviceAdded(dev_pcwstr).expect("OnDeviceAdded");
            back.OnDeviceStateChanged(dev_pcwstr, DEVICE_STATE_UNPLUGGED)
                .expect("OnDeviceStateChanged");
            back.OnDeviceRemoved(dev_pcwstr).expect("OnDeviceRemoved");

            // Only `eConsole` should emit `default_changed`; `eMultimedia` and `eCommunications` are ignored.
            back.OnDefaultDeviceChanged(eRender, eMultimedia, dev_pcwstr)
                .expect("OnDefaultDeviceChanged eMultimedia");
            back.OnDefaultDeviceChanged(eRender, eCommunications, dev_pcwstr)
                .expect("OnDefaultDeviceChanged eCommunications");
            back.OnDefaultDeviceChanged(eRender, eConsole, dev_pcwstr)
                .expect("OnDefaultDeviceChanged eConsole");

            // Property value changes are a no-op.
            back.OnPropertyValueChanged(dev_pcwstr, PROPERTYKEY::default())
                .expect("OnPropertyValueChanged");
        }

        let ev1 = rx.try_recv().expect("OnDeviceAdded event");
        assert_eq!(ev1.category, "audio.device");
        assert_eq!(ev1.event, "connect");
        assert_eq!(ev1.target, "{0.0.0.00000000}.{test-bt-headset}");
        assert_eq!(ev1.source, "windows/mmdevice");

        let ev2 = rx.try_recv().expect("OnDeviceStateChanged event");
        assert_eq!(ev2.event, "disconnect");

        let ev3 = rx.try_recv().expect("OnDeviceRemoved event");
        assert_eq!(ev3.event, "disconnect");
        assert_eq!(ev3.detail, "Audio endpoint removed");

        let ev4 = rx.try_recv().expect("OnDefaultDeviceChanged eConsole event");
        assert_eq!(ev4.event, "default_changed");
        assert_eq!(ev4.target, "{0.0.0.00000000}.{test-bt-headset}");

        // Confirm eMultimedia, eCommunications, and OnPropertyValueChanged emitted nothing extra.
        assert!(rx.try_recv().is_err());

        drop(back);
        drop(client);
    }
}
