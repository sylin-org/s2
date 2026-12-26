//! Native Windows console and remote session enumeration via WTS.

use crate::win32_util::from_pwstr;
use s2_engine::S2Error;
use std::ffi::c_void;
use windows::Win32::System::RemoteDesktop::{
    WTS_CURRENT_SERVER_HANDLE, WTS_SESSION_INFOW, WTSActive, WTSClientProtocolType, WTSConnected,
    WTSDisconnected, WTSEnumerateSessionsW, WTSFreeMemory, WTSINFOW, WTSIdle,
    WTSQuerySessionInformationW, WTSSessionInfo, WTSUserName,
};
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::core::PWSTR;

pub(crate) struct RawWtsSession {
    pub(crate) session_id: u32,
    pub(crate) win_station_name: String,
    pub(crate) state: String,
    pub(crate) user: String,
    pub(crate) client_protocol_type: u16,
    pub(crate) logon_filetime: Option<i64>,
}

struct OwnedWtsMemory(*mut c_void);

impl Drop for OwnedWtsMemory {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by a Win32 WTS* API (`WTSEnumerateSessionsW`
            // or `WTSQuerySessionInformationW`) and has not yet been freed.
            unsafe {
                WTSFreeMemory(self.0);
            }
        }
    }
}

pub(super) fn lock_workstation() -> Result<(), S2Error> {
    // SAFETY: `LockWorkStation` takes no arguments and safely locks the interactive desktop.
    unsafe { LockWorkStation() }
        .map_err(|e| S2Error::Adapter(format!("LockWorkStation failed: {e}")))
}

pub(super) fn enumerate_wts_sessions() -> Vec<RawWtsSession> {
    let mut p_sessions: *mut WTS_SESSION_INFOW = std::ptr::null_mut();
    let mut count: u32 = 0;

    // SAFETY: `WTS_CURRENT_SERVER_HANDLE` queries the local host; on success `p_sessions`
    // points to `count` contiguous `WTS_SESSION_INFOW` entries freed via `WTSFreeMemory`.
    let res = unsafe {
        WTSEnumerateSessionsW(
            Some(WTS_CURRENT_SERVER_HANDLE),
            0,
            1,
            &mut p_sessions,
            &mut count,
        )
    };
    if res.is_err() || p_sessions.is_null() || count == 0 {
        return Vec::new();
    }
    let _guard = OwnedWtsMemory(p_sessions.cast());

    // SAFETY: `p_sessions` is valid for `count` elements until `_guard` drops.
    let entries = unsafe { std::slice::from_raw_parts(p_sessions, count as usize) };
    let mut out = Vec::new();

    for entry in entries {
        let sid = entry.SessionId;
        // Session 0 is the non-interactive Windows Services session.
        if sid == 0 {
            continue;
        }
        let Some(user) = query_wts_string(sid, WTSUserName) else {
            continue;
        };
        if user.trim().is_empty() {
            continue;
        }

        // SAFETY: `pWinStationName` is a valid NUL-terminated UTF-16 string or null.
        let win_station_name = unsafe { from_pwstr(entry.pWinStationName) };
        let state = match entry.State {
            s if s == WTSActive => "active",
            s if s == WTSConnected => "connected",
            s if s == WTSDisconnected => "disconnected",
            s if s == WTSIdle => "idle",
            _ => "other",
        }
        .to_owned();

        let client_protocol_type = query_wts_u16(sid, WTSClientProtocolType).unwrap_or(0);
        let logon_filetime = query_wts_logon_filetime(sid);

        out.push(RawWtsSession {
            session_id: sid,
            win_station_name,
            state,
            user,
            client_protocol_type,
            logon_filetime,
        });
    }

    out
}

fn query_wts_string(
    session_id: u32,
    info_class: windows::Win32::System::RemoteDesktop::WTS_INFO_CLASS,
) -> Option<String> {
    let mut p_buf = PWSTR::null();
    let mut bytes: u32 = 0;
    // SAFETY: `p_buf` receives a WTS-allocated UTF-16 string buffer freed via `OwnedWtsMemory`.
    let res = unsafe {
        WTSQuerySessionInformationW(
            Some(WTS_CURRENT_SERVER_HANDLE),
            session_id,
            info_class,
            &mut p_buf,
            &mut bytes,
        )
    };
    if res.is_err() || p_buf.is_null() {
        return None;
    }
    let _guard = OwnedWtsMemory(p_buf.0.cast());
    // SAFETY: `p_buf` is a valid NUL-terminated UTF-16 string for `WTSUserName`.
    Some(unsafe { from_pwstr(p_buf) })
}

fn query_wts_u16(
    session_id: u32,
    info_class: windows::Win32::System::RemoteDesktop::WTS_INFO_CLASS,
) -> Option<u16> {
    let mut p_buf = PWSTR::null();
    let mut bytes: u32 = 0;
    // SAFETY: `p_buf` receives a WTS-allocated buffer freed via `OwnedWtsMemory`.
    let res = unsafe {
        WTSQuerySessionInformationW(
            Some(WTS_CURRENT_SERVER_HANDLE),
            session_id,
            info_class,
            &mut p_buf,
            &mut bytes,
        )
    };
    if res.is_err() || p_buf.is_null() || (bytes as usize) < std::mem::size_of::<u16>() {
        return None;
    }
    let _guard = OwnedWtsMemory(p_buf.0.cast());
    // SAFETY: `bytes >= size_of::<u16>()` and `p_buf` is non-null; `read_unaligned` is safe.
    Some(unsafe { std::ptr::read_unaligned(p_buf.0.cast::<u16>()) })
}

fn query_wts_logon_filetime(session_id: u32) -> Option<i64> {
    let mut p_buf = PWSTR::null();
    let mut bytes: u32 = 0;
    // SAFETY: `p_buf` receives a WTS-allocated `WTSINFOW` buffer freed via `OwnedWtsMemory`.
    let res = unsafe {
        WTSQuerySessionInformationW(
            Some(WTS_CURRENT_SERVER_HANDLE),
            session_id,
            WTSSessionInfo,
            &mut p_buf,
            &mut bytes,
        )
    };
    if res.is_err() || p_buf.is_null() || (bytes as usize) < std::mem::size_of::<WTSINFOW>() {
        return None;
    }
    let _guard = OwnedWtsMemory(p_buf.0.cast());
    // SAFETY: `bytes >= size_of::<WTSINFOW>()` and `p_buf` is valid for the duration of `_guard`.
    let info = unsafe { std::ptr::read_unaligned(p_buf.0.cast::<WTSINFOW>()) };
    (info.LogonTime > 0).then_some(info.LogonTime)
}
