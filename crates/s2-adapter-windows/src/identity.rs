use crate::win32_util::OwnedHandle;
use s2_spec::{AdapterInfo, ElevationLevel};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// Cold, zero-hardware-probe caller identity and capability discovery.
pub fn adapter_info() -> AdapterInfo {
    let caller_user = detect_caller_user();
    let elevation = detect_elevation(&caller_user);
    AdapterInfo {
        adapter_id: "windows/win32+dxgi+scm".into(),
        os_family: "windows".into(),
        arch: std::env::consts::ARCH.into(),
        caller_user,
        elevation,
        capabilities: vec![
            "dxgi_vram".into(),
            "pdh_gpu_memory".into(),
            "win32_scm".into(),
            "win32_scm_notify".into(),
            "setupapi_cfgmgr32".into(),
            "iphelper_sockets".into(),
            "nt_process_info".into(),
            "ntfs_vss".into(),
        ],
    }
}

pub fn detect_caller_user() -> String {
    std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

pub fn detect_elevation(caller_user: &str) -> ElevationLevel {
    if is_process_token_elevated() {
        if caller_user.eq_ignore_ascii_case("SYSTEM")
            || caller_user.ends_with('$')
        {
            ElevationLevel::system
        } else {
            ElevationLevel::elevated
        }
    } else {
        ElevationLevel::standard
    }
}

/// Query the current process access token via `OpenProcessToken` + `GetTokenInformation(TokenElevation)`.
pub fn is_process_token_elevated() -> bool {
    let mut token = HANDLE::default();
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
    if ok.is_err() || token.is_invalid() {
        return false;
    }
    let _token_guard = OwnedHandle(token);

    let mut elevation = TOKEN_ELEVATION::default();
    let mut ret_len: u32 = 0;
    let res = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
    };
    res.is_ok() && elevation.TokenIsElevated != 0
}
