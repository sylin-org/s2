use crate::win32_util::{OwnedScHandle, from_pwstr, from_wide_slice, to_wide};
use s2_engine::S2Error;
use s2_spec::{
    MutationReceipt, RawServiceAtom, ReceiptOutcome, ServiceKind, ServiceRecord, ServiceStartMode,
    ServiceStatus, ServiceVerb,
};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
use windows::Win32::System::Services::{
    ControlService, ENUM_SERVICE_STATUS_PROCESSW, ENUM_SERVICE_TYPE, EnumServicesStatusExW,
    GetServiceKeyNameW, NotifyServiceStatusChangeW, OpenSCManagerW, OpenServiceW,
    QUERY_SERVICE_CONFIGW, QueryServiceConfig2W, QueryServiceConfigW, QueryServiceStatusEx,
    SC_ENUM_PROCESS_INFO, SC_HANDLE, SC_MANAGER_CONNECT, SC_MANAGER_ENUMERATE_SERVICE,
    SC_STATUS_PROCESS_INFO, SERVICE_ACCEPT_STOP, SERVICE_AUTO_START, SERVICE_BOOT_START,
    SERVICE_CONFIG_DELAYED_AUTO_START_INFO, SERVICE_CONFIG_DESCRIPTION, SERVICE_CONTINUE_PENDING,
    SERVICE_CONTROL_STOP, SERVICE_DELAYED_AUTO_START_INFO, SERVICE_DEMAND_START,
    SERVICE_DESCRIPTIONW, SERVICE_DISABLED, SERVICE_FILE_SYSTEM_DRIVER, SERVICE_KERNEL_DRIVER,
    SERVICE_NOTIFY_2W, SERVICE_NOTIFY_CREATED, SERVICE_NOTIFY_DELETED,
    SERVICE_NOTIFY_STATUS_CHANGE, SERVICE_PAUSE_PENDING, SERVICE_PAUSED, SERVICE_QUERY_CONFIG,
    SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START, SERVICE_START_PENDING, SERVICE_STATE_ALL,
    SERVICE_STATUS, SERVICE_STATUS_CURRENT_STATE, SERVICE_STATUS_PROCESS, SERVICE_STOP,
    SERVICE_STOP_PENDING, SERVICE_STOPPED, SERVICE_SYSTEM_START, SERVICE_WIN32,
    SERVICE_WIN32_SHARE_PROCESS, StartServiceW,
};
use windows::Win32::System::Threading::SleepEx;
use windows::core::{PCWSTR, PWSTR};

const SERVICE_USER_SERVICE_MASK: u32 = 0x0000_0040 | 0x0000_0080;

pub fn collect_services(
    point_key: Option<&str>,
    caller_elevated: bool,
) -> Result<Vec<ServiceRecord>, S2Error> {
    let scm = open_scm(SC_MANAGER_ENUMERATE_SERVICE | SC_MANAGER_CONNECT)?;

    if let Some(target) = point_key {
        if let Some(record) = query_single_service_o1(scm.raw(), target, caller_elevated) {
            return Ok(vec![record]);
        }
        // Fallback case-insensitive scan (e.g., if user passed display name or edge-case key)
        let all = enumerate_all_services(scm.raw(), caller_elevated)?;
        let matched: Vec<ServiceRecord> = all
            .into_iter()
            .filter(|s| {
                s.id.eq_ignore_ascii_case(target) || s.display_name.eq_ignore_ascii_case(target)
            })
            .collect();
        return Ok(matched);
    }

    enumerate_all_services(scm.raw(), caller_elevated)
}

pub fn execute_service_verb(
    id: &str,
    verb: ServiceVerb,
    dry_run: bool,
    caller_elevated: bool,
) -> Result<MutationReceipt, S2Error> {
    let svcs = collect_services(Some(id), caller_elevated)?;
    let Some(svc) = svcs.into_iter().next() else {
        return Err(S2Error::NotFound {
            domain: "services".into(),
            id: id.to_owned(),
        });
    };

    let expected_status_enum = verb.expected_post_status();
    let expected = format!("{expected_status_enum:?}");
    let pre_status = format!("{:?}", svc.status);
    let native_action = match verb {
        ServiceVerb::start => format!("sc.exe start {}", svc.id),
        ServiceVerb::stop => format!("sc.exe stop {}", svc.id),
        ServiceVerb::restart => format!("sc.exe stop {} && sc.exe start {}", svc.id, svc.id),
    };
    let inspect_native = format!("sc.exe qc {}", svc.id);

    if dry_run {
        return Ok(MutationReceipt {
            domain: "services".into(),
            entity_id: svc.id.clone(),
            verb: verb.as_str().into(),
            dry_run: true,
            outcome: ReceiptOutcome::planned_dry_run,
            converged: false,
            backend: "windows/win32-scm".into(),
            elevation_required: svc.elevation_required,
            pre_status: pre_status.clone(),
            post_status: pre_status,
            expected_status: expected,
            elapsed_ms: 0,
            message: format!(
                "Dry-run plan: would invoke Win32 SCM `{}` on `{}` ({})",
                verb.as_str(),
                svc.id,
                if svc.elevation_required {
                    "requires administrator elevation"
                } else {
                    "authorized under current token"
                }
            ),
            native_action,
            inspect_native,
        });
    }

    if !caller_elevated {
        return Ok(MutationReceipt {
            domain: "services".into(),
            entity_id: svc.id.clone(),
            verb: verb.as_str().into(),
            dry_run: false,
            outcome: ReceiptOutcome::elevation_required,
            converged: false,
            backend: "windows/win32-scm".into(),
            elevation_required: true,
            pre_status: pre_status.clone(),
            post_status: pre_status,
            expected_status: expected,
            elapsed_ms: 0,
            message: format!(
                "Caller is running with a standard token; mutating Win32 SCM service `{}` requires administrator elevation.",
                svc.id
            ),
            native_action,
            inspect_native,
        });
    }

    if (verb == ServiceVerb::start && svc.status == ServiceStatus::up)
        || (verb == ServiceVerb::stop && svc.status == ServiceStatus::down)
    {
        return Ok(MutationReceipt {
            domain: "services".into(),
            entity_id: svc.id.clone(),
            verb: verb.as_str().into(),
            dry_run: false,
            outcome: ReceiptOutcome::already_satisfied,
            converged: true,
            backend: "windows/win32-scm".into(),
            elevation_required: false,
            pre_status: pre_status.clone(),
            post_status: pre_status,
            expected_status: expected,
            elapsed_ms: 0,
            message: format!("Service `{}` is already `{:?}`.", svc.id, svc.status),
            native_action,
            inspect_native,
        });
    }

    let started = Instant::now();
    let scm = open_scm(SC_MANAGER_CONNECT)?;
    let name_w = to_wide(&svc.id);
    let desired = match verb {
        ServiceVerb::start => SERVICE_START | SERVICE_QUERY_STATUS,
        ServiceVerb::stop => SERVICE_STOP | SERVICE_QUERY_STATUS,
        ServiceVerb::restart => SERVICE_START | SERVICE_STOP | SERVICE_QUERY_STATUS,
    };

    let svc_handle = match unsafe { OpenServiceW(scm.raw(), PCWSTR(name_w.as_ptr()), desired) } {
        Ok(h) if !h.is_invalid() => OwnedScHandle(h),
        Ok(_) => {
            return Ok(MutationReceipt {
                domain: "services".into(),
                entity_id: svc.id.clone(),
                verb: verb.as_str().into(),
                dry_run: false,
                outcome: ReceiptOutcome::failed,
                converged: false,
                backend: "windows/win32-scm".into(),
                elevation_required: false,
                pre_status: pre_status.clone(),
                post_status: pre_status,
                expected_status: expected,
                elapsed_ms: started.elapsed().as_millis() as u64,
                message: format!("OpenServiceW returned invalid handle for `{}`", svc.id),
                native_action,
                inspect_native,
            });
        }
        Err(e) => {
            return Ok(MutationReceipt {
                domain: "services".into(),
                entity_id: svc.id.clone(),
                verb: verb.as_str().into(),
                dry_run: false,
                outcome: ReceiptOutcome::failed,
                converged: false,
                backend: "windows/win32-scm".into(),
                elevation_required: false,
                pre_status: pre_status.clone(),
                post_status: pre_status,
                expected_status: expected,
                elapsed_ms: started.elapsed().as_millis() as u64,
                message: format!("OpenServiceW failed for `{}`: {e}", svc.id),
                native_action,
                inspect_native,
            });
        }
    };

    let action_result: Result<(), (ReceiptOutcome, String)> = (|| match verb {
        ServiceVerb::stop => {
            let mut ctrl_status = SERVICE_STATUS::default();
            unsafe { ControlService(svc_handle.raw(), SERVICE_CONTROL_STOP, &mut ctrl_status) }
                .map_err(|e| (ReceiptOutcome::failed, format!("ControlService(STOP) failed: {e}")))?;
            let _ = wait_for_service_state(
                svc_handle.raw(),
                ServiceStatus::down,
                Duration::from_secs(10),
            );
            Ok(())
        }
        ServiceVerb::start => {
            unsafe { StartServiceW(svc_handle.raw(), None) }
                .map_err(|e| (ReceiptOutcome::failed, format!("StartServiceW failed: {e}")))?;
            let _ = wait_for_service_state(
                svc_handle.raw(),
                ServiceStatus::up,
                Duration::from_secs(10),
            );
            Ok(())
        }
        ServiceVerb::restart => {
            if svc.status != ServiceStatus::down {
                let mut ctrl_status = SERVICE_STATUS::default();
                unsafe { ControlService(svc_handle.raw(), SERVICE_CONTROL_STOP, &mut ctrl_status) }
                    .map_err(|e| {
                        (
                            ReceiptOutcome::failed,
                            format!("ControlService(STOP) during restart failed: {e}"),
                        )
                    })?;
                let stopped = wait_for_service_state(
                    svc_handle.raw(),
                    ServiceStatus::down,
                    Duration::from_secs(8),
                );
                if !stopped {
                    return Err((
                        ReceiptOutcome::timeout_unconverged,
                        format!(
                            "Timed out waiting for `{}` to stop before restarting.",
                            svc.id
                        ),
                    ));
                }
            }
            unsafe { StartServiceW(svc_handle.raw(), None) }.map_err(|e| {
                (
                    ReceiptOutcome::failed,
                    format!("StartServiceW during restart failed: {e}"),
                )
            })?;
            let _ = wait_for_service_state(
                svc_handle.raw(),
                ServiceStatus::up,
                Duration::from_secs(10),
            );
            Ok(())
        }
    })();

    let post_status_enum = query_status_only(svc_handle.raw()).unwrap_or(svc.status);
    let post_status = format!("{post_status_enum:?}");
    let elapsed_ms = started.elapsed().as_millis() as u64;

    match action_result {
        Err((outcome, err_msg)) => Ok(MutationReceipt {
            domain: "services".into(),
            entity_id: svc.id.clone(),
            verb: verb.as_str().into(),
            dry_run: false,
            outcome,
            converged: false,
            backend: "windows/win32-scm".into(),
            elevation_required: false,
            pre_status,
            post_status,
            expected_status: expected,
            elapsed_ms,
            message: err_msg,
            native_action,
            inspect_native,
        }),
        Ok(()) => {
            let converged = post_status_enum == expected_status_enum;
            let outcome = if converged {
                ReceiptOutcome::converged
            } else {
                ReceiptOutcome::timeout_unconverged
            };
            let message = if converged {
                format!(
                    "Service `{}` converged to `{}` in {}ms.",
                    svc.id, post_status, elapsed_ms
                )
            } else {
                format!(
                    "Service `{}` is `{}` (expected `{}`) after {}ms.",
                    svc.id, post_status, expected, elapsed_ms
                )
            };
            Ok(MutationReceipt {
                domain: "services".into(),
                entity_id: svc.id.clone(),
                verb: verb.as_str().into(),
                dry_run: false,
                outcome,
                converged,
                backend: "windows/win32-scm".into(),
                elevation_required: false,
                pre_status,
                post_status,
                expected_status: expected,
                elapsed_ms,
                message,
                native_action,
                inspect_native,
            })
        }
    }
}

/// Wait up to `timeout` for a native Win32 SCM notification (`NotifyServiceStatusChangeW`)
/// using an alertable `SleepEx` wait; falls back cleanly to `std::thread::sleep` on any error.
pub fn wait_scm_event(timeout: Duration) -> bool {
    if timeout.is_zero() {
        return false;
    }

    let scm = match open_scm(SC_MANAGER_ENUMERATE_SERVICE | SC_MANAGER_CONNECT) {
        Ok(h) => h,
        Err(_) => {
            std::thread::sleep(timeout);
            return false;
        }
    };

    let triggered = AtomicBool::new(false);
    let notify = SERVICE_NOTIFY_2W {
        dwVersion: SERVICE_NOTIFY_STATUS_CHANGE,
        pfnNotifyCallback: Some(scm_notify_apc),
        pContext: (&triggered as *const AtomicBool) as *mut c_void,
        ..Default::default()
    };

    let reg = unsafe {
        NotifyServiceStatusChangeW(
            scm.raw(),
            SERVICE_NOTIFY_CREATED | SERVICE_NOTIFY_DELETED,
            &notify,
        )
    };

    if reg != ERROR_SUCCESS.0 {
        drop(scm);
        std::thread::sleep(timeout);
        return false;
    }

    let ms = timeout.as_millis().min(u32::MAX as u128) as u32;
    let _ = unsafe { SleepEx(ms, true) };

    // Close the SCM handle strictly before `triggered` and `notify` leave the stack.
    drop(scm);
    triggered.load(Ordering::Acquire)
}

unsafe extern "system" fn scm_notify_apc(parameter: *const c_void) {
    if parameter.is_null() {
        return;
    }
    let notify = unsafe { &*(parameter as *const SERVICE_NOTIFY_2W) };
    if !notify.pContext.is_null() {
        let flag = unsafe { &*(notify.pContext as *const AtomicBool) };
        flag.store(true, Ordering::Release);
    }
}

fn open_scm(desired_access: u32) -> Result<OwnedScHandle, S2Error> {
    let handle = unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), desired_access) }
        .map_err(|e| S2Error::Adapter(format!("OpenSCManagerW failed: {e}")))?;
    if handle.is_invalid() {
        return Err(S2Error::Adapter("OpenSCManagerW returned invalid handle".into()));
    }
    Ok(OwnedScHandle(handle))
}

fn query_single_service_o1(
    scm: SC_HANDLE,
    name: &str,
    caller_elevated: bool,
) -> Option<ServiceRecord> {
    let name_w = to_wide(name);
    let (svc, can_query_config) = match unsafe {
        OpenServiceW(
            scm,
            PCWSTR(name_w.as_ptr()),
            SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG,
        )
    } {
        Ok(h) if !h.is_invalid() => (OwnedScHandle(h), true),
        _ => match unsafe { OpenServiceW(scm, PCWSTR(name_w.as_ptr()), SERVICE_QUERY_STATUS) } {
            Ok(h) if !h.is_invalid() => (OwnedScHandle(h), false),
            _ => return None,
        },
    };

    let ssp = query_status_process(svc.raw())?;
    let cfg = if can_query_config {
        query_service_config_details(svc.raw())
    } else {
        ServiceConfigDetails::default()
    };

    let display_name = if !cfg.display_name.is_empty() {
        cfg.display_name.clone()
    } else {
        name.to_owned()
    };

    let canonical_id = resolve_canonical_key_name(scm, &display_name)
        .unwrap_or_else(|| name.to_owned());

    Some(build_service_record(
        canonical_id,
        display_name,
        &ssp,
        cfg,
        caller_elevated,
    ))
}

fn resolve_canonical_key_name(scm: SC_HANDLE, display_name: &str) -> Option<String> {
    if display_name.is_empty() {
        return None;
    }
    let disp_w = to_wide(display_name);
    let mut len: u32 = 0;
    let _ = unsafe { GetServiceKeyNameW(scm, PCWSTR(disp_w.as_ptr()), None, &mut len) };
    if len == 0 {
        return None;
    }
    let mut buf = vec![0u16; (len as usize) + 1];
    let mut cap = buf.len() as u32;
    let ok = unsafe {
        GetServiceKeyNameW(
            scm,
            PCWSTR(disp_w.as_ptr()),
            Some(PWSTR(buf.as_mut_ptr())),
            &mut cap,
        )
    };
    if ok.is_err() {
        return None;
    }
    let s = from_wide_slice(&buf);
    (!s.trim().is_empty()).then_some(s)
}

fn enumerate_all_services(
    scm: SC_HANDLE,
    caller_elevated: bool,
) -> Result<Vec<ServiceRecord>, S2Error> {
    let mut bytes_needed: u32 = 0;
    let mut services_returned: u32 = 0;
    let mut resume_handle: u32 = 0;

    // Initial buffer (64 KiB) to avoid extra round trips when possible.
    let mut buf = vec![0u8; 64 * 1024];

    loop {
        let res = unsafe {
            EnumServicesStatusExW(
                scm,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_STATE_ALL,
                Some(&mut buf),
                &mut bytes_needed,
                &mut services_returned,
                Some(&mut resume_handle),
                PCWSTR::null(),
            )
        };

        match res {
            Ok(()) => break,
            Err(e) if e.code() == ERROR_MORE_DATA.to_hresult() => {
                let new_size = buf.len().saturating_add(bytes_needed as usize).max(bytes_needed as usize);
                buf.resize(new_size, 0);
                resume_handle = 0;
            }
            Err(e) => {
                return Err(S2Error::Adapter(format!("EnumServicesStatusExW failed: {e}")));
            }
        }
    }

    let count = services_returned as usize;
    let entries = unsafe {
        std::slice::from_raw_parts(
            buf.as_ptr().cast::<ENUM_SERVICE_STATUS_PROCESSW>(),
            count,
        )
    };

    let mut out = Vec::with_capacity(count);
    for entry in entries {
        let id = unsafe { from_pwstr(entry.lpServiceName) };
        if id.is_empty() {
            continue;
        }
        let display_name = unsafe { from_pwstr(entry.lpDisplayName) };
        let name_w = to_wide(&id);
        let cfg = match unsafe { OpenServiceW(scm, PCWSTR(name_w.as_ptr()), SERVICE_QUERY_CONFIG) }
        {
            Ok(h) if !h.is_invalid() => {
                let svc = OwnedScHandle(h);
                query_service_config_details(svc.raw())
            }
            _ => ServiceConfigDetails::default(),
        };

        out.push(build_service_record(
            id,
            display_name,
            &entry.ServiceStatusProcess,
            cfg,
            caller_elevated,
        ));
    }

    Ok(out)
}

#[derive(Default)]
struct ServiceConfigDetails {
    display_name: String,
    start_mode: Option<ServiceStartMode>,
    binary_path: String,
    account: String,
    description: String,
}

fn query_service_config_details(svc: SC_HANDLE) -> ServiceConfigDetails {
    let mut details = ServiceConfigDetails::default();

    // 1. QueryServiceConfigW (start_mode, binary_path, account, display_name)
    let mut needed: u32 = 0;
    let _ = unsafe { QueryServiceConfigW(svc, None, 0, &mut needed) };
    if needed > 0 {
        let mut buf = vec![0u8; needed as usize];
        let ok = unsafe {
            QueryServiceConfigW(
                svc,
                Some(buf.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>()),
                buf.len() as u32,
                &mut needed,
            )
        };
        if ok.is_ok() {
            let cfg = unsafe { &*(buf.as_ptr().cast::<QUERY_SERVICE_CONFIGW>()) };
            details.display_name = unsafe { from_pwstr(cfg.lpDisplayName) };
            details.binary_path = unsafe { from_pwstr(cfg.lpBinaryPathName) };
            details.account = unsafe { from_pwstr(cfg.lpServiceStartName) };
            let mut mode = map_start_mode(cfg.dwStartType);
            if mode == ServiceStartMode::auto && query_delayed_auto_start(svc) {
                mode = ServiceStartMode::delayed_auto;
            }
            details.start_mode = Some(mode);
        }
    }

    // 2. QueryServiceConfig2W(SERVICE_CONFIG_DESCRIPTION)
    let mut desc_needed: u32 = 0;
    let _ = unsafe {
        QueryServiceConfig2W(svc, SERVICE_CONFIG_DESCRIPTION, None, &mut desc_needed)
    };
    if desc_needed > 0 {
        let mut buf = vec![0u8; desc_needed as usize];
        let ok = unsafe {
            QueryServiceConfig2W(
                svc,
                SERVICE_CONFIG_DESCRIPTION,
                Some(&mut buf),
                &mut desc_needed,
            )
        };
        if ok.is_ok() && buf.len() >= std::mem::size_of::<SERVICE_DESCRIPTIONW>() {
            let desc = unsafe { &*(buf.as_ptr().cast::<SERVICE_DESCRIPTIONW>()) };
            details.description = unsafe { from_pwstr(desc.lpDescription) }.trim().to_owned();
        }
    }

    details
}

fn query_delayed_auto_start(svc: SC_HANDLE) -> bool {
    let mut info = SERVICE_DELAYED_AUTO_START_INFO::default();
    let mut needed: u32 = 0;
    let slice = unsafe {
        std::slice::from_raw_parts_mut(
            (&mut info as *mut SERVICE_DELAYED_AUTO_START_INFO).cast::<u8>(),
            std::mem::size_of::<SERVICE_DELAYED_AUTO_START_INFO>(),
        )
    };
    let ok = unsafe {
        QueryServiceConfig2W(
            svc,
            SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
            Some(slice),
            &mut needed,
        )
    };
    ok.is_ok() && info.fDelayedAutostart.as_bool()
}

fn query_status_process(svc: SC_HANDLE) -> Option<SERVICE_STATUS_PROCESS> {
    let mut ssp = SERVICE_STATUS_PROCESS::default();
    let mut needed: u32 = 0;
    let slice = unsafe {
        std::slice::from_raw_parts_mut(
            (&mut ssp as *mut SERVICE_STATUS_PROCESS).cast::<u8>(),
            std::mem::size_of::<SERVICE_STATUS_PROCESS>(),
        )
    };
    let ok = unsafe { QueryServiceStatusEx(svc, SC_STATUS_PROCESS_INFO, Some(slice), &mut needed) };
    ok.is_ok().then_some(ssp)
}

fn query_status_only(svc: SC_HANDLE) -> Option<ServiceStatus> {
    query_status_process(svc).map(|ssp| map_service_status(ssp.dwCurrentState))
}

fn wait_for_service_state(svc: SC_HANDLE, target: ServiceStatus, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(st) = query_status_only(svc)
            && st == target
        {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    query_status_only(svc) == Some(target)
}

fn build_service_record(
    id: String,
    display_name: String,
    ssp: &SERVICE_STATUS_PROCESS,
    cfg: ServiceConfigDetails,
    caller_elevated: bool,
) -> ServiceRecord {
    let status = map_service_status(ssp.dwCurrentState);
    let pid = (ssp.dwProcessId > 0).then_some(ssp.dwProcessId as u64);
    let can_stop = (ssp.dwControlsAccepted & SERVICE_ACCEPT_STOP) != 0;
    let exit_code = if ssp.dwServiceSpecificExitCode != 0 {
        ssp.dwServiceSpecificExitCode
    } else {
        ssp.dwWin32ExitCode
    };
    let service_kind = map_service_kind(ssp.dwServiceType);

    ServiceRecord::from_atom(RawServiceAtom {
        id,
        display_name,
        description: cfg.description,
        status,
        start_mode: cfg.start_mode.unwrap_or(ServiceStartMode::manual),
        service_kind,
        pid,
        can_stop,
        exit_code,
        binary_path: cfg.binary_path,
        account: cfg.account,
        caller_elevated,
    })
}

fn map_service_status(state: SERVICE_STATUS_CURRENT_STATE) -> ServiceStatus {
    match state {
        SERVICE_RUNNING => ServiceStatus::up,
        SERVICE_STOPPED => ServiceStatus::down,
        SERVICE_START_PENDING | SERVICE_CONTINUE_PENDING => ServiceStatus::starting,
        SERVICE_STOP_PENDING | SERVICE_PAUSE_PENDING => ServiceStatus::stopping,
        SERVICE_PAUSED => ServiceStatus::paused,
        _ => ServiceStatus::down,
    }
}

fn map_start_mode(start: windows::Win32::System::Services::SERVICE_START_TYPE) -> ServiceStartMode {
    match start {
        SERVICE_AUTO_START | SERVICE_BOOT_START | SERVICE_SYSTEM_START => ServiceStartMode::auto,
        SERVICE_DEMAND_START => ServiceStartMode::manual,
        SERVICE_DISABLED => ServiceStartMode::disabled,
        _ => ServiceStartMode::manual,
    }
}

fn map_service_kind(kind: ENUM_SERVICE_TYPE) -> ServiceKind {
    let raw = kind.0;
    if (raw & SERVICE_USER_SERVICE_MASK) != 0 {
        ServiceKind::user_service
    } else if (raw & SERVICE_KERNEL_DRIVER.0) != 0 {
        ServiceKind::kernel_driver
    } else if (raw & SERVICE_FILE_SYSTEM_DRIVER.0) != 0 {
        ServiceKind::fs_driver
    } else if (raw & SERVICE_WIN32_SHARE_PROCESS.0) != 0 {
        ServiceKind::shared_process
    } else {
        ServiceKind::own_process
    }
}
