use crate::processes;
use crate::sockets;
use crate::win32_util::{OwnedScHandle, from_pwstr, from_wide_slice, to_wide};
use s2_engine::S2Error;
use s2_spec::{
    CoverageState, DependencyRelation, ExposureScope, MutationReceipt, RawServiceAtom,
    ReceiptOutcome, ServiceDependency, ServiceExposure, ServiceImpactPlan, ServiceKind,
    ServiceRecord, ServiceRecoveryAction, ServiceStartMode, ServiceStatus, ServiceVerb,
    plan_service_impact,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
use windows::Win32::System::Diagnostics::Debug::{
    FORMAT_MESSAGE_FROM_SYSTEM, FORMAT_MESSAGE_IGNORE_INSERTS, FormatMessageW,
};
use windows::Win32::System::Services::{
    ChangeServiceConfigW, ControlService, ENUM_SERVICE_STATE, ENUM_SERVICE_STATUS_PROCESSW,
    ENUM_SERVICE_STATUSW, ENUM_SERVICE_TYPE, EnumDependentServicesW, EnumServicesStatusExW,
    GetServiceKeyNameW, NotifyServiceStatusChangeW, OpenSCManagerW, OpenServiceW,
    QUERY_SERVICE_CONFIGW, QueryServiceConfig2W, QueryServiceConfigW, QueryServiceStatusEx,
    SC_ACTION_NONE, SC_ACTION_REBOOT, SC_ACTION_RESTART, SC_ACTION_RUN_COMMAND,
    SC_ENUM_PROCESS_INFO, SC_HANDLE, SC_MANAGER_CONNECT, SC_MANAGER_ENUMERATE_SERVICE,
    SC_STATUS_PROCESS_INFO, SERVICE_ACCEPT_STOP, SERVICE_ACTIVE, SERVICE_AUTO_START,
    SERVICE_BOOT_START, SERVICE_CHANGE_CONFIG, SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
    SERVICE_CONFIG_DESCRIPTION, SERVICE_CONFIG_FAILURE_ACTIONS, SERVICE_CONFIG_TRIGGER_INFO,
    SERVICE_CONTINUE_PENDING, SERVICE_CONTROL_STOP, SERVICE_DELAYED_AUTO_START_INFO,
    SERVICE_DEMAND_START, SERVICE_DESCRIPTIONW, SERVICE_DISABLED, SERVICE_ENUMERATE_DEPENDENTS,
    SERVICE_ERROR, SERVICE_FAILURE_ACTIONSW, SERVICE_FILE_SYSTEM_DRIVER, SERVICE_KERNEL_DRIVER,
    SERVICE_NO_CHANGE, SERVICE_NOTIFY_2W, SERVICE_NOTIFY_CREATED, SERVICE_NOTIFY_DELETED,
    SERVICE_NOTIFY_STATUS_CHANGE, SERVICE_PAUSE_PENDING, SERVICE_PAUSED, SERVICE_QUERY_CONFIG,
    SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START, SERVICE_START_PENDING,
    SERVICE_START_TYPE, SERVICE_STATE_ALL, SERVICE_STATUS, SERVICE_STATUS_CURRENT_STATE,
    SERVICE_STATUS_PROCESS, SERVICE_STOP, SERVICE_STOP_PENDING, SERVICE_STOPPED,
    SERVICE_SYSTEM_START, SERVICE_TRIGGER_INFO, SERVICE_WIN32, SERVICE_WIN32_SHARE_PROCESS,
    StartServiceW,
};
use windows::Win32::System::Threading::SleepEx;
use windows::core::{PCWSTR, PWSTR};

const SERVICE_USER_SERVICE_MASK: u32 = 0x0000_0040 | 0x0000_0080;

struct RuntimeEnrichment {
    pid_mem: HashMap<u64, u64>,
    pid_sock: HashMap<u64, (u32, ServiceExposure)>,
}

impl RuntimeEnrichment {
    fn collect_all() -> Self {
        let pid_mem: HashMap<u64, u64> = processes::collect_processes()
            .unwrap_or_default()
            .into_iter()
            .map(|p| (p.id, p.working_set_mb))
            .collect();
        let pid_sock = build_socket_enrichment_map();
        Self { pid_mem, pid_sock }
    }

    fn lookup(&self, pid: Option<u64>) -> (u64, u32, ServiceExposure) {
        let Some(p) = pid else {
            return (0, 0, ServiceExposure::none);
        };
        let ws = self.pid_mem.get(&p).copied().unwrap_or(0);
        let (ports, exp) = self
            .pid_sock
            .get(&p)
            .copied()
            .unwrap_or((0, ServiceExposure::none));
        (ws, ports, exp)
    }
}

fn build_socket_enrichment_map() -> HashMap<u64, (u32, ServiceExposure)> {
    let mut map: HashMap<u64, (u32, ServiceExposure)> = HashMap::new();
    for sock in sockets::collect_sockets().unwrap_or_default() {
        let Some(pid) = sock.pid else {
            continue;
        };
        let exp = map_exposure(sock.exposure);
        map.entry(pid)
            .and_modify(|(count, worst)| {
                *count = count.saturating_add(1);
                if exposure_rank(exp) > exposure_rank(*worst) {
                    *worst = exp;
                }
            })
            .or_insert((1, exp));
    }
    map
}

fn map_exposure(scope: ExposureScope) -> ServiceExposure {
    match scope {
        ExposureScope::loopback => ServiceExposure::loopback,
        ExposureScope::lan => ServiceExposure::lan,
        ExposureScope::wildcard => ServiceExposure::wildcard,
        ExposureScope::public => ServiceExposure::public,
    }
}

fn exposure_rank(exp: ServiceExposure) -> u8 {
    match exp {
        ServiceExposure::none => 0,
        ServiceExposure::loopback => 1,
        ServiceExposure::lan => 2,
        ServiceExposure::wildcard => 3,
        ServiceExposure::public => 4,
    }
}

/// Decode a Win32 system error code into a concise human-readable message via `FormatMessageW`.
pub(crate) fn decode_win32_error(code: u32) -> String {
    if code == 0 {
        return String::new();
    }
    let mut buf = [0u16; 512];
    let len = unsafe {
        FormatMessageW(
            FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
            None,
            code,
            0,
            PWSTR(buf.as_mut_ptr()),
            buf.len() as u32,
            None,
        )
    };
    if len == 0 {
        return String::new();
    }
    let raw = String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())]);
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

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

/// Enumerate directed SCM dependency edges (`service_id` depends on `target_id`).
pub fn collect_service_dependencies() -> Result<Vec<ServiceDependency>, S2Error> {
    let scm = open_scm(SC_MANAGER_ENUMERATE_SERVICE | SC_MANAGER_CONNECT)?;
    let buf = enum_win32_service_buffer(scm.raw())?;
    let (entries, _) = slice_service_entries(&buf);

    let mut deps = Vec::new();
    let mut seq: usize = 0;

    for entry in entries {
        let id = unsafe { from_pwstr(entry.lpServiceName) };
        if id.is_empty() {
            continue;
        }
        let name_w = to_wide(&id);
        let svc =
            match unsafe { OpenServiceW(scm.raw(), PCWSTR(name_w.as_ptr()), SERVICE_QUERY_CONFIG) }
            {
                Ok(h) if !h.is_invalid() => OwnedScHandle(h),
                _ => continue,
            };
        for target_id in query_service_dependencies_only(svc.raw()) {
            deps.push(ServiceDependency {
                id: format!("dep-{seq}"),
                service_id: id.clone(),
                target_id,
                relation: DependencyRelation::Required,
            });
            seq += 1;
        }
    }

    Ok(deps)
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

    // Compute cycle-safe cross-platform impact plan using native SCM EnumDependentServicesW
    // with honest fallback to reverse-BFS over SCM dependency edges.
    let impact = plan_windows_service_impact(&svc, verb, caller_elevated);
    let blast_radius: Vec<String> = impact.primary_confirmed().to_vec();
    const BLAST_RADIUS_PREVIEW_LIMIT: usize = 10;
    let blast_radius_count = blast_radius.len();
    let blast_suffix = if impact.coverage != CoverageState::Available {
        impact
            .summary_clause()
            .map(|clause| format!("; {clause}"))
            .unwrap_or_default()
    } else if blast_radius_count > 0 {
        let preview = if blast_radius_count <= BLAST_RADIUS_PREVIEW_LIMIT {
            blast_radius.join(", ")
        } else {
            format!(
                "{}, ... (+{} more)",
                blast_radius[..BLAST_RADIUS_PREVIEW_LIMIT].join(", "),
                blast_radius_count - BLAST_RADIUS_PREVIEW_LIMIT
            )
        };
        let label = match verb {
            ServiceVerb::disable => "autostart dependent(s) at next boot",
            _ => "running dependent(s)",
        };
        format!("; blast radius: {blast_radius_count} {label} [{preview}]")
    } else {
        String::new()
    };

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
            blast_radius_count,
            blast_radius,
            impact: Some(impact),
            horizontal_routes: Vec::new(),
            message: format!(
                "Caller is running with a standard token; mutating Win32 SCM service `{}` requires administrator elevation.{}",
                svc.id, blast_suffix
            ),
            native_action,
            inspect_native,
        });
    }

    let already = match verb {
        ServiceVerb::start => svc.status == ServiceStatus::up,
        ServiceVerb::stop => svc.status == ServiceStatus::down,
        ServiceVerb::restart => false,
        ServiceVerb::enable => {
            matches!(
                svc.start_mode,
                ServiceStartMode::auto | ServiceStartMode::delayed_auto
            )
        }
        ServiceVerb::disable => svc.start_mode == ServiceStartMode::disabled,
    };
    if already {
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
            post_status: pre_status.clone(),
            expected_status: expected,
            elapsed_ms: 0,
            blast_radius_count,
            blast_radius,
            impact: Some(impact),
            horizontal_routes: Vec::new(),
            message: format!("Service `{}` is already `{}`.", svc.id, pre_status),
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
        ServiceVerb::enable | ServiceVerb::disable => SERVICE_CHANGE_CONFIG | SERVICE_QUERY_CONFIG,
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
                blast_radius_count,
                blast_radius,
                impact: Some(impact),
                horizontal_routes: Vec::new(),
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
                blast_radius_count,
                blast_radius,
                impact: Some(impact),
                horizontal_routes: Vec::new(),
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
                .map_err(|e| {
                    (
                        ReceiptOutcome::failed,
                        format!("ControlService(STOP) failed: {e}"),
                    )
                })?;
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
        ServiceVerb::enable => change_service_start_type(svc_handle.raw(), SERVICE_AUTO_START)
            .map_err(|e| {
                (
                    ReceiptOutcome::failed,
                    format!("ChangeServiceConfigW(AUTO_START) failed: {e}"),
                )
            }),
        ServiceVerb::disable => change_service_start_type(svc_handle.raw(), SERVICE_DISABLED)
            .map_err(|e| {
                (
                    ReceiptOutcome::failed,
                    format!("ChangeServiceConfigW(DISABLED) failed: {e}"),
                )
            }),
    })();

    let elapsed_ms = started.elapsed().as_millis() as u64;
    let (post_status, converged) = match verb {
        ServiceVerb::enable | ServiceVerb::disable => {
            let post_mode = query_start_mode_only(svc_handle.raw()).unwrap_or(svc.start_mode);
            let ok = match verb {
                ServiceVerb::enable => matches!(
                    post_mode,
                    ServiceStartMode::auto | ServiceStartMode::delayed_auto
                ),
                ServiceVerb::disable => post_mode == ServiceStartMode::disabled,
                _ => false,
            };
            (format!("{post_mode:?}"), ok)
        }
        ServiceVerb::start | ServiceVerb::stop | ServiceVerb::restart => {
            let post_status_enum = query_status_only(svc_handle.raw()).unwrap_or(svc.status);
            let ok = verb
                .expected_post_status()
                .is_some_and(|exp| post_status_enum == exp);
            (format!("{post_status_enum:?}"), ok)
        }
    };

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
            blast_radius_count,
            blast_radius,
            impact: Some(impact),
            horizontal_routes: Vec::new(),
            message: err_msg,
            native_action,
            inspect_native,
        }),
        Ok(()) => {
            let outcome = if converged {
                ReceiptOutcome::converged
            } else {
                ReceiptOutcome::timeout_unconverged
            };
            let message = if converged {
                format!(
                    "Service `{}` converged to `{}` in {}ms.{}",
                    svc.id, post_status, elapsed_ms, blast_suffix
                )
            } else {
                format!(
                    "Service `{}` is `{}` (expected `{}`) after {}ms.{}",
                    svc.id, post_status, expected, elapsed_ms, blast_suffix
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
                blast_radius_count,
                blast_radius,
                impact: Some(impact),
                horizontal_routes: Vec::new(),
                message,
                native_action,
                inspect_native,
            })
        }
    }
}

fn change_service_start_type(
    svc: SC_HANDLE,
    start_type: SERVICE_START_TYPE,
) -> windows::core::Result<()> {
    unsafe {
        ChangeServiceConfigW(
            svc,
            ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE),
            start_type,
            SERVICE_ERROR(SERVICE_NO_CHANGE),
            PCWSTR::null(),
            PCWSTR::null(),
            None,
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
        )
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
        return Err(S2Error::Adapter(
            "OpenSCManagerW returned invalid handle".into(),
        ));
    }
    Ok(OwnedScHandle(handle))
}

fn query_single_service_o1(
    scm: SC_HANDLE,
    name: &str,
    caller_elevated: bool,
) -> Option<ServiceRecord> {
    let name_w = to_wide(name);
    let (svc, can_query_config, can_enum_deps) = match unsafe {
        OpenServiceW(
            scm,
            PCWSTR(name_w.as_ptr()),
            SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG | SERVICE_ENUMERATE_DEPENDENTS,
        )
    } {
        Ok(h) if !h.is_invalid() => (OwnedScHandle(h), true, true),
        _ => match unsafe {
            OpenServiceW(
                scm,
                PCWSTR(name_w.as_ptr()),
                SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG,
            )
        } {
            Ok(h) if !h.is_invalid() => (OwnedScHandle(h), true, false),
            _ => {
                match unsafe { OpenServiceW(scm, PCWSTR(name_w.as_ptr()), SERVICE_QUERY_STATUS) } {
                    Ok(h) if !h.is_invalid() => (OwnedScHandle(h), false, false),
                    _ => return None,
                }
            }
        },
    };

    let ssp = query_status_process(svc.raw())?;
    let cfg = if can_query_config {
        query_service_config_details(svc.raw())
    } else {
        ServiceConfigDetails::default()
    };

    let dependents_running = if ssp.dwCurrentState == SERVICE_RUNNING {
        let native = if can_enum_deps {
            query_active_dependents(svc.raw()).ok()
        } else {
            None
        };
        match native {
            Some(list) => list.len() as u32,
            None => compute_running_dependents_from_scm(scm, name).len() as u32,
        }
    } else {
        0
    };

    let display_name = if !cfg.display_name.is_empty() {
        cfg.display_name.clone()
    } else {
        name.to_owned()
    };

    let canonical_id = resolve_canonical_key_name(scm, &display_name)
        .filter(|canon| canon.eq_ignore_ascii_case(name))
        .unwrap_or_else(|| name.to_owned());

    let (working_set_mb, listening_ports, exposure) = if ssp.dwProcessId > 0 {
        let ws = processes::pid_working_set_mb(ssp.dwProcessId);
        let sock_map = build_socket_enrichment_map();
        let (ports, exp) = sock_map
            .get(&(ssp.dwProcessId as u64))
            .copied()
            .unwrap_or((0, ServiceExposure::none));
        (ws, ports, exp)
    } else {
        (0, 0, ServiceExposure::none)
    };

    Some(build_service_record(
        canonical_id,
        display_name,
        &ssp,
        cfg,
        dependents_running,
        working_set_mb,
        listening_ports,
        exposure,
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

fn enum_win32_service_buffer(scm: SC_HANDLE) -> Result<(Vec<u8>, usize), S2Error> {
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
                let new_size = buf
                    .len()
                    .saturating_add(bytes_needed as usize)
                    .max(bytes_needed as usize);
                buf.resize(new_size, 0);
                resume_handle = 0;
            }
            Err(e) => {
                return Err(S2Error::Adapter(format!(
                    "EnumServicesStatusExW failed: {e}"
                )));
            }
        }
    }

    Ok((buf, services_returned as usize))
}

fn slice_service_entries(raw: &(Vec<u8>, usize)) -> (&[ENUM_SERVICE_STATUS_PROCESSW], usize) {
    let count = raw.1;
    let entries = unsafe {
        std::slice::from_raw_parts(raw.0.as_ptr().cast::<ENUM_SERVICE_STATUS_PROCESSW>(), count)
    };
    (entries, count)
}

fn enumerate_all_services(
    scm: SC_HANDLE,
    caller_elevated: bool,
) -> Result<Vec<ServiceRecord>, S2Error> {
    let raw = enum_win32_service_buffer(scm)?;
    let (entries, count) = slice_service_entries(&raw);

    // One-shot process memory & socket exposure maps for live service enrichment.
    let enrichment = RuntimeEnrichment::collect_all();

    struct PendingService {
        id: String,
        display_name: String,
        ssp: SERVICE_STATUS_PROCESS,
        cfg: ServiceConfigDetails,
        native_dependents_running: Option<u32>,
    }

    let mut pending: Vec<PendingService> = Vec::with_capacity(count);
    let mut reverse_active: HashMap<String, Vec<String>> = HashMap::new();

    for entry in entries {
        let id = unsafe { from_pwstr(entry.lpServiceName) };
        if id.is_empty() {
            continue;
        }
        let display_name = unsafe { from_pwstr(entry.lpDisplayName) };
        let ssp = entry.ServiceStatusProcess;
        let is_running = ssp.dwCurrentState == SERVICE_RUNNING;

        let name_w = to_wide(&id);
        let (cfg, native_dependents_running) = match unsafe {
            OpenServiceW(
                scm,
                PCWSTR(name_w.as_ptr()),
                SERVICE_QUERY_CONFIG | SERVICE_ENUMERATE_DEPENDENTS,
            )
        } {
            Ok(h) if !h.is_invalid() => {
                let svc = OwnedScHandle(h);
                let cfg = query_service_config_details(svc.raw());
                let deps_up = if is_running {
                    query_active_dependents(svc.raw())
                        .ok()
                        .map(|v| v.len() as u32)
                } else {
                    Some(0)
                };
                (cfg, deps_up)
            }
            _ => {
                match unsafe { OpenServiceW(scm, PCWSTR(name_w.as_ptr()), SERVICE_QUERY_CONFIG) } {
                    Ok(h) if !h.is_invalid() => {
                        let svc = OwnedScHandle(h);
                        let cfg = query_service_config_details(svc.raw());
                        let deps_up = (!is_running).then_some(0);
                        (cfg, deps_up)
                    }
                    _ => (ServiceConfigDetails::default(), (!is_running).then_some(0)),
                }
            }
        };

        if is_running {
            for dep in &cfg.depends_on {
                reverse_active
                    .entry(dep.to_ascii_lowercase())
                    .or_default()
                    .push(id.clone());
            }
        }

        pending.push(PendingService {
            id,
            display_name,
            ssp,
            cfg,
            native_dependents_running,
        });
    }

    let mut out = Vec::with_capacity(pending.len());
    for item in pending {
        let dependents_running = match item.native_dependents_running {
            Some(n) => n,
            None => bfs_running_dependents(&reverse_active, &item.id).len() as u32,
        };
        let pid = (item.ssp.dwProcessId > 0).then_some(item.ssp.dwProcessId as u64);
        let (working_set_mb, listening_ports, exposure) = enrichment.lookup(pid);

        out.push(build_service_record(
            item.id,
            item.display_name,
            &item.ssp,
            item.cfg,
            dependents_running,
            working_set_mb,
            listening_ports,
            exposure,
            caller_elevated,
        ));
    }

    Ok(out)
}

struct ServiceConfigDetails {
    display_name: String,
    start_mode: Option<ServiceStartMode>,
    service_type: ENUM_SERVICE_TYPE,
    binary_path: String,
    account: String,
    description: String,
    trigger_started: bool,
    recovery_action: ServiceRecoveryAction,
    depends_on: Vec<String>,
}

impl Default for ServiceConfigDetails {
    fn default() -> Self {
        Self {
            display_name: String::new(),
            start_mode: None,
            service_type: ENUM_SERVICE_TYPE::default(),
            binary_path: String::new(),
            account: String::new(),
            description: String::new(),
            trigger_started: false,
            recovery_action: ServiceRecoveryAction::unknown,
            depends_on: Vec::new(),
        }
    }
}

fn query_service_config_details(svc: SC_HANDLE) -> ServiceConfigDetails {
    let mut details = ServiceConfigDetails::default();

    // 1. QueryServiceConfigW (start_mode, service_type, binary_path, account, display_name, dependencies)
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
            details.service_type = cfg.dwServiceType;
            let mut mode = map_start_mode(cfg.dwStartType);
            if mode == ServiceStartMode::auto && query_delayed_auto_start(svc) {
                mode = ServiceStartMode::delayed_auto;
            }
            details.start_mode = Some(mode);
            details.depends_on = unsafe { parse_multi_sz_dependencies(cfg.lpDependencies) };
        }
    }

    // 2. QueryServiceConfig2W(SERVICE_CONFIG_DESCRIPTION)
    let mut desc_needed: u32 = 0;
    let _ =
        unsafe { QueryServiceConfig2W(svc, SERVICE_CONFIG_DESCRIPTION, None, &mut desc_needed) };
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

    // 3. QueryServiceConfig2W(SERVICE_CONFIG_TRIGGER_INFO)
    details.trigger_started = query_trigger_started(svc);

    // 4. QueryServiceConfig2W(SERVICE_CONFIG_FAILURE_ACTIONS)
    details.recovery_action = query_recovery_action(svc);

    details
}

fn query_service_dependencies_only(svc: SC_HANDLE) -> Vec<String> {
    let mut needed: u32 = 0;
    let _ = unsafe { QueryServiceConfigW(svc, None, 0, &mut needed) };
    if needed == 0 {
        return Vec::new();
    }
    let mut buf = vec![0u8; needed as usize];
    let ok = unsafe {
        QueryServiceConfigW(
            svc,
            Some(buf.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>()),
            buf.len() as u32,
            &mut needed,
        )
    };
    if ok.is_err() {
        return Vec::new();
    }
    let cfg = unsafe { &*(buf.as_ptr().cast::<QUERY_SERVICE_CONFIGW>()) };
    unsafe { parse_multi_sz_dependencies(cfg.lpDependencies) }
}

fn query_start_mode_only(svc: SC_HANDLE) -> Option<ServiceStartMode> {
    let mut needed: u32 = 0;
    let _ = unsafe { QueryServiceConfigW(svc, None, 0, &mut needed) };
    if needed == 0 {
        return None;
    }
    let mut buf = vec![0u8; needed as usize];
    let ok = unsafe {
        QueryServiceConfigW(
            svc,
            Some(buf.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>()),
            buf.len() as u32,
            &mut needed,
        )
    };
    if ok.is_err() {
        return None;
    }
    let cfg = unsafe { &*(buf.as_ptr().cast::<QUERY_SERVICE_CONFIGW>()) };
    let mut mode = map_start_mode(cfg.dwStartType);
    if mode == ServiceStartMode::auto && query_delayed_auto_start(svc) {
        mode = ServiceStartMode::delayed_auto;
    }
    Some(mode)
}

/// Parse a double-NUL-terminated Win32 `lpDependencies` UTF-16 list into clean target service names.
///
/// # Safety
/// `ptr` must be null or point to a valid double-NUL-terminated UTF-16 string buffer.
unsafe fn parse_multi_sz_dependencies(ptr: PWSTR) -> Vec<String> {
    if ptr.is_null() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut cur = ptr.0;
    loop {
        let first = unsafe { *cur };
        if first == 0 {
            break;
        }
        let mut len = 0usize;
        while unsafe { *cur.add(len) } != 0 {
            len += 1;
        }
        let slice = unsafe { std::slice::from_raw_parts(cur, len) };
        let s = String::from_utf16_lossy(slice);
        let cleaned = s.trim().trim_start_matches('+').trim();
        if !cleaned.is_empty() && seen.insert(cleaned.to_ascii_lowercase()) {
            out.push(cleaned.to_owned());
        }
        cur = unsafe { cur.add(len + 1) };
    }
    out
}

fn query_trigger_started(svc: SC_HANDLE) -> bool {
    let mut needed: u32 = 0;
    let _ = unsafe { QueryServiceConfig2W(svc, SERVICE_CONFIG_TRIGGER_INFO, None, &mut needed) };
    if (needed as usize) < std::mem::size_of::<SERVICE_TRIGGER_INFO>() {
        return false;
    }
    let mut buf = vec![0u8; needed as usize];
    let ok = unsafe {
        QueryServiceConfig2W(
            svc,
            SERVICE_CONFIG_TRIGGER_INFO,
            Some(&mut buf),
            &mut needed,
        )
    };
    if ok.is_err() {
        return false;
    }
    let info = unsafe { &*(buf.as_ptr().cast::<SERVICE_TRIGGER_INFO>()) };
    info.cTriggers > 0
}

fn query_recovery_action(svc: SC_HANDLE) -> ServiceRecoveryAction {
    let mut needed: u32 = 0;
    let _ = unsafe { QueryServiceConfig2W(svc, SERVICE_CONFIG_FAILURE_ACTIONS, None, &mut needed) };
    if (needed as usize) < std::mem::size_of::<SERVICE_FAILURE_ACTIONSW>() {
        return ServiceRecoveryAction::unknown;
    }
    let mut buf = vec![0u8; needed as usize];
    let ok = unsafe {
        QueryServiceConfig2W(
            svc,
            SERVICE_CONFIG_FAILURE_ACTIONS,
            Some(&mut buf),
            &mut needed,
        )
    };
    if ok.is_err() {
        return ServiceRecoveryAction::unknown;
    }
    let actions = unsafe { &*(buf.as_ptr().cast::<SERVICE_FAILURE_ACTIONSW>()) };
    if actions.cActions == 0 || actions.lpsaActions.is_null() {
        return ServiceRecoveryAction::none;
    }
    let first = unsafe { (*actions.lpsaActions).Type };
    match first {
        SC_ACTION_RESTART => ServiceRecoveryAction::restart,
        SC_ACTION_RUN_COMMAND => ServiceRecoveryAction::run_command,
        SC_ACTION_REBOOT => ServiceRecoveryAction::reboot,
        SC_ACTION_NONE => ServiceRecoveryAction::none,
        _ => ServiceRecoveryAction::unknown,
    }
}

fn plan_from_native_active_dependents(
    target_id: &str,
    verb: ServiceVerb,
    active_dependents: &[String],
) -> ServiceImpactPlan {
    let mut records = Vec::with_capacity(active_dependents.len());
    let mut deps = Vec::with_capacity(active_dependents.len());
    for (idx, dep_id) in active_dependents.iter().enumerate() {
        records.push(ServiceRecord::from_atom(RawServiceAtom {
            id: dep_id.clone(),
            display_name: dep_id.clone(),
            description: String::new(),
            status: ServiceStatus::up,
            start_mode: ServiceStartMode::auto,
            service_kind: ServiceKind::own_process,
            pid: None,
            can_stop: true,
            exit_code: 0,
            exit_code_meaning: String::new(),
            trigger_started: false,
            recovery_action: ServiceRecoveryAction::none,
            depends_on_count: 1,
            dependents_running: 0,
            working_set_mb: 0,
            listening_ports: 0,
            exposure: ServiceExposure::none,
            binary_path: String::new(),
            account: String::new(),
            caller_elevated: false,
        }));
        deps.push(ServiceDependency {
            id: format!("scm-dep-{idx}"),
            service_id: dep_id.clone(),
            target_id: target_id.to_owned(),
            relation: DependencyRelation::Required,
        });
    }
    plan_service_impact(target_id, verb, &records, Ok(&deps))
}

fn plan_windows_service_impact(
    svc: &ServiceRecord,
    verb: ServiceVerb,
    caller_elevated: bool,
) -> ServiceImpactPlan {
    if !matches!(
        verb,
        ServiceVerb::stop | ServiceVerb::restart | ServiceVerb::disable
    ) {
        return plan_service_impact(&svc.id, verb, &[], Ok(&[]));
    }

    let scm = match open_scm(SC_MANAGER_ENUMERATE_SERVICE | SC_MANAGER_CONNECT) {
        Ok(h) => h,
        Err(err) => return plan_service_impact(&svc.id, verb, &[], Err(err.to_string())),
    };

    match verb {
        ServiceVerb::stop | ServiceVerb::restart => {
            match query_dependents_by_name(scm.raw(), &svc.id, SERVICE_ACTIVE) {
                Ok(active_names) => {
                    plan_from_native_active_dependents(&svc.id, verb, &active_names)
                }
                Err(native_err) => {
                    // Fallback for protected system services (e.g. `RpcSs`) whose DACL denies
                    // `SERVICE_ENUMERATE_DEPENDENTS` to standard users: build the SCM graph
                    // and run shared cycle-safe reverse BFS; if that also fails, surface
                    // `CoverageState::Unavailable` honestly rather than claiming 0 dependents.
                    match collect_scm_graph_for_impact(scm.raw(), caller_elevated) {
                        Ok((all_services, deps)) => {
                            plan_service_impact(&svc.id, verb, &all_services, Ok(&deps))
                        }
                        Err(fallback_err) => plan_service_impact(
                            &svc.id,
                            verb,
                            &[],
                            Err(format!(
                                "{native_err}; SCM reverse-graph fallback failed: {fallback_err}"
                            )),
                        ),
                    }
                }
            }
        }
        ServiceVerb::disable => match collect_scm_graph_for_impact(scm.raw(), caller_elevated) {
            Ok((all_services, mut deps)) => {
                if let Ok(all_dep_names) =
                    query_dependents_by_name(scm.raw(), &svc.id, SERVICE_STATE_ALL)
                {
                    let base_seq = deps.len();
                    for (idx, dep_name) in all_dep_names.into_iter().enumerate() {
                        deps.push(ServiceDependency {
                            id: format!("scm-all-dep-{}", base_seq + idx),
                            service_id: dep_name,
                            target_id: svc.id.clone(),
                            relation: DependencyRelation::Required,
                        });
                    }
                }
                plan_service_impact(&svc.id, verb, &all_services, Ok(&deps))
            }
            Err(err) => plan_service_impact(&svc.id, verb, &[], Err(err)),
        },
        ServiceVerb::start | ServiceVerb::enable => {
            plan_service_impact(&svc.id, verb, &[], Ok(&[]))
        }
    }
}

fn query_dependents_by_name(
    scm: SC_HANDLE,
    service_id: &str,
    state: ENUM_SERVICE_STATE,
) -> Result<Vec<String>, String> {
    let name_w = to_wide(service_id);
    let svc = match unsafe {
        OpenServiceW(scm, PCWSTR(name_w.as_ptr()), SERVICE_ENUMERATE_DEPENDENTS)
    } {
        Ok(h) if !h.is_invalid() => OwnedScHandle(h),
        Ok(_) => {
            return Err(format!(
                "OpenServiceW(SERVICE_ENUMERATE_DEPENDENTS) returned invalid handle for `{service_id}`"
            ));
        }
        Err(e) => {
            return Err(format!(
                "OpenServiceW(SERVICE_ENUMERATE_DEPENDENTS) failed for `{service_id}`: {e}"
            ));
        }
    };
    query_dependents_with_state(svc.raw(), state)
}

fn query_active_dependents(svc: SC_HANDLE) -> Result<Vec<String>, String> {
    query_dependents_with_state(svc, SERVICE_ACTIVE)
}

fn query_dependents_with_state(
    svc: SC_HANDLE,
    state: ENUM_SERVICE_STATE,
) -> Result<Vec<String>, String> {
    let mut bytes_needed: u32 = 0;
    let mut services_returned: u32 = 0;
    let probe = unsafe {
        EnumDependentServicesW(
            svc,
            state,
            None,
            0,
            &mut bytes_needed,
            &mut services_returned,
        )
    };
    match probe {
        Ok(()) => return Ok(Vec::new()),
        Err(e) if e.code() == ERROR_MORE_DATA.to_hresult() && bytes_needed > 0 => {}
        Err(e) => return Err(format!("EnumDependentServicesW failed: {e}")),
    }
    let mut buf = vec![0u8; bytes_needed as usize];
    let ok = unsafe {
        EnumDependentServicesW(
            svc,
            state,
            Some(buf.as_mut_ptr().cast::<ENUM_SERVICE_STATUSW>()),
            buf.len() as u32,
            &mut bytes_needed,
            &mut services_returned,
        )
    };
    if let Err(e) = ok {
        return Err(format!("EnumDependentServicesW failed: {e}"));
    }
    let entries = unsafe {
        std::slice::from_raw_parts(
            buf.as_ptr().cast::<ENUM_SERVICE_STATUSW>(),
            services_returned as usize,
        )
    };
    let mut names: Vec<String> = entries
        .iter()
        .map(|e| unsafe { from_pwstr(e.lpServiceName) })
        .filter(|s| !s.is_empty())
        .collect();
    names.sort();
    names.dedup();
    Ok(names)
}

fn collect_scm_graph_for_impact(
    scm: SC_HANDLE,
    caller_elevated: bool,
) -> Result<(Vec<ServiceRecord>, Vec<ServiceDependency>), String> {
    let raw = enum_win32_service_buffer(scm).map_err(|e| e.to_string())?;
    let (entries, count) = slice_service_entries(&raw);

    let mut records = Vec::with_capacity(count);
    let mut deps = Vec::new();
    let mut seq = 0usize;
    let mut config_opened = 0usize;
    let mut config_denied = 0usize;

    for entry in entries {
        let id = unsafe { from_pwstr(entry.lpServiceName) };
        if id.is_empty() {
            continue;
        }
        let display_name = unsafe { from_pwstr(entry.lpDisplayName) };
        let ssp = entry.ServiceStatusProcess;

        let name_w = to_wide(&id);
        let (start_mode, depends_on) =
            match unsafe { OpenServiceW(scm, PCWSTR(name_w.as_ptr()), SERVICE_QUERY_CONFIG) } {
                Ok(h) if !h.is_invalid() => {
                    config_opened += 1;
                    let svc = OwnedScHandle(h);
                    let mode = query_start_mode_only(svc.raw()).unwrap_or(ServiceStartMode::manual);
                    let d = query_service_dependencies_only(svc.raw());
                    (mode, d)
                }
                _ => {
                    config_denied += 1;
                    (ServiceStartMode::manual, Vec::new())
                }
            };

        for target_id in &depends_on {
            deps.push(ServiceDependency {
                id: format!("dep-{seq}"),
                service_id: id.clone(),
                target_id: target_id.clone(),
                relation: DependencyRelation::Required,
            });
            seq += 1;
        }

        records.push(ServiceRecord::from_atom(RawServiceAtom {
            id,
            display_name,
            description: String::new(),
            status: map_service_status(ssp.dwCurrentState),
            start_mode,
            service_kind: map_service_kind(ssp.dwServiceType),
            pid: (ssp.dwProcessId > 0).then_some(ssp.dwProcessId as u64),
            can_stop: (ssp.dwControlsAccepted & SERVICE_ACCEPT_STOP) != 0,
            exit_code: 0,
            exit_code_meaning: String::new(),
            trigger_started: false,
            recovery_action: ServiceRecoveryAction::unknown,
            depends_on_count: depends_on.len() as u32,
            dependents_running: 0,
            working_set_mb: 0,
            listening_ports: 0,
            exposure: ServiceExposure::none,
            binary_path: String::new(),
            account: String::new(),
            caller_elevated,
        }));
    }

    if !entries.is_empty() && config_opened == 0 && config_denied > 0 {
        return Err(format!(
            "OpenServiceW(SERVICE_QUERY_CONFIG) denied for all {config_denied} services (ERROR_ACCESS_DENIED)"
        ));
    }

    Ok((records, deps))
}

fn compute_running_dependents_from_scm(scm: SC_HANDLE, target_id: &str) -> Vec<String> {
    let Ok(raw) = enum_win32_service_buffer(scm) else {
        return Vec::new();
    };
    let (entries, _) = slice_service_entries(&raw);

    let mut reverse_active: HashMap<String, Vec<String>> = HashMap::new();
    for entry in entries {
        if entry.ServiceStatusProcess.dwCurrentState != SERVICE_RUNNING {
            continue;
        }
        let id = unsafe { from_pwstr(entry.lpServiceName) };
        if id.is_empty() {
            continue;
        }
        let name_w = to_wide(&id);
        let svc = match unsafe { OpenServiceW(scm, PCWSTR(name_w.as_ptr()), SERVICE_QUERY_CONFIG) }
        {
            Ok(h) if !h.is_invalid() => OwnedScHandle(h),
            _ => continue,
        };
        for dep in query_service_dependencies_only(svc.raw()) {
            reverse_active
                .entry(dep.to_ascii_lowercase())
                .or_default()
                .push(id.clone());
        }
    }

    bfs_running_dependents(&reverse_active, target_id)
}

fn bfs_running_dependents(
    reverse_active: &HashMap<String, Vec<String>>,
    target_id: &str,
) -> Vec<String> {
    let root_lower = target_id.to_ascii_lowercase();
    let mut visited: HashSet<String> = HashSet::new();
    visited.insert(root_lower.clone());
    let mut queue: VecDeque<String> = VecDeque::new();
    queue.push_back(root_lower);

    let mut result: Vec<String> = Vec::new();
    while let Some(cur) = queue.pop_front() {
        if let Some(children) = reverse_active.get(&cur) {
            for child in children {
                let child_lower = child.to_ascii_lowercase();
                if visited.insert(child_lower.clone()) {
                    result.push(child.clone());
                    queue.push_back(child_lower);
                }
            }
        }
    }
    result.sort();
    result.dedup();
    result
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

// Combine SCM state with separately sampled process and dependency evidence.
#[allow(clippy::too_many_arguments)]
fn build_service_record(
    id: String,
    display_name: String,
    ssp: &SERVICE_STATUS_PROCESS,
    cfg: ServiceConfigDetails,
    dependents_running: u32,
    working_set_mb: u64,
    listening_ports: u32,
    exposure: ServiceExposure,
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
    let exit_code_meaning = decode_win32_error(exit_code);

    let effective_type = if ssp.dwServiceType.0 != 0 {
        ssp.dwServiceType
    } else {
        cfg.service_type
    };
    let service_kind = map_service_kind(effective_type);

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
        exit_code_meaning,
        trigger_started: cfg.trigger_started,
        recovery_action: cfg.recovery_action,
        depends_on_count: cfg.depends_on.len() as u32,
        dependents_running,
        working_set_mb,
        listening_ports,
        exposure,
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

fn map_start_mode(start: SERVICE_START_TYPE) -> ServiceStartMode {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn test_svc(id: &str, status: ServiceStatus, start_mode: ServiceStartMode) -> ServiceRecord {
        ServiceRecord::from_atom(RawServiceAtom {
            id: id.into(),
            display_name: id.into(),
            description: String::new(),
            status,
            start_mode,
            service_kind: ServiceKind::own_process,
            pid: (status == ServiceStatus::up).then_some(500),
            can_stop: status == ServiceStatus::up,
            exit_code: 0,
            exit_code_meaning: String::new(),
            trigger_started: false,
            recovery_action: ServiceRecoveryAction::none,
            depends_on_count: 0,
            dependents_running: 0,
            working_set_mb: 4,
            listening_ports: 0,
            exposure: ServiceExposure::none,
            binary_path: format!("C:\\Windows\\System32\\{id}.exe"),
            account: "LocalSystem".into(),
            caller_elevated: false,
        })
    }

    #[test]
    fn native_active_dependents_distinguishes_empty_confirmed_nonempty_and_access_denied() {
        let empty = plan_from_native_active_dependents("Spooler", ServiceVerb::stop, &[]);
        assert_eq!(empty.coverage, CoverageState::Available);
        assert!(empty.immediate_confirmed.is_empty());
        assert!(empty.primary_confirmed().is_empty());

        let active = plan_from_native_active_dependents(
            "RpcSs",
            ServiceVerb::stop,
            &["Dhcp".to_owned(), "EventLog".to_owned()],
        );
        assert_eq!(active.coverage, CoverageState::Available);
        assert_eq!(active.immediate_confirmed, vec!["Dhcp", "EventLog"]);
        assert_eq!(active.primary_confirmed(), &["Dhcp", "EventLog"]);

        let denied = plan_service_impact(
            "RpcSs",
            ServiceVerb::stop,
            &[],
            Err("OpenServiceW(SERVICE_ENUMERATE_DEPENDENTS) failed: ERROR_ACCESS_DENIED".into()),
        );
        assert_eq!(denied.coverage, CoverageState::Unavailable);
        assert!(denied.immediate_confirmed.is_empty());
        assert!(
            denied
                .summary_clause()
                .is_some_and(|s| s.contains("impact unknown"))
        );
    }

    #[test]
    fn scm_graph_impact_handles_transitive_chain_cycle_and_stop_vs_disable() {
        let services = vec![
            test_svc("RpcSs", ServiceStatus::up, ServiceStartMode::auto),
            test_svc("Netman", ServiceStatus::up, ServiceStartMode::auto),
            test_svc("WlanSvc", ServiceStatus::up, ServiceStartMode::manual),
            test_svc("Spooler", ServiceStatus::down, ServiceStartMode::auto),
            test_svc("CycA", ServiceStatus::up, ServiceStartMode::auto),
            test_svc("CycB", ServiceStatus::up, ServiceStartMode::auto),
        ];
        let deps = vec![
            ServiceDependency {
                id: "dep-0".into(),
                service_id: "Netman".into(),
                target_id: "RpcSs".into(),
                relation: DependencyRelation::Required,
            },
            ServiceDependency {
                id: "dep-1".into(),
                service_id: "WlanSvc".into(),
                target_id: "Netman".into(),
                relation: DependencyRelation::Required,
            },
            ServiceDependency {
                id: "dep-2".into(),
                service_id: "Spooler".into(),
                target_id: "RpcSs".into(),
                relation: DependencyRelation::Required,
            },
            ServiceDependency {
                id: "dep-3".into(),
                service_id: "CycA".into(),
                target_id: "RpcSs".into(),
                relation: DependencyRelation::Required,
            },
            ServiceDependency {
                id: "dep-4".into(),
                service_id: "CycB".into(),
                target_id: "CycA".into(),
                relation: DependencyRelation::Required,
            },
            ServiceDependency {
                id: "dep-5".into(),
                service_id: "CycA".into(),
                target_id: "CycB".into(),
                relation: DependencyRelation::Required,
            },
        ];

        let stop_plan = plan_service_impact("RpcSs", ServiceVerb::stop, &services, Ok(&deps));
        assert_eq!(stop_plan.coverage, CoverageState::Available);
        assert_eq!(
            stop_plan.immediate_confirmed,
            vec!["CycA", "CycB", "Netman", "WlanSvc"]
        );
        assert!(stop_plan.next_boot_confirmed.is_empty());

        let dis_plan = plan_service_impact("RpcSs", ServiceVerb::disable, &services, Ok(&deps));
        assert_eq!(dis_plan.coverage, CoverageState::Available);
        assert!(dis_plan.immediate_confirmed.is_empty());
        assert_eq!(
            dis_plan.next_boot_confirmed,
            vec!["CycA", "CycB", "Netman", "Spooler"]
        );
    }
}
