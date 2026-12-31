use windows::Win32::Devices::DeviceAndDriverInstallation::{
    HDEVINFO, SetupDiDestroyDeviceInfoList,
};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Registry::{
    HKEY, KEY_READ, REG_DWORD, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegOpenKeyExW,
    RegQueryValueExW,
};
use windows::Win32::System::Services::{CloseServiceHandle, SC_HANDLE};
use windows::core::{PCWSTR, PWSTR};

pub const MIB: u64 = 1024 * 1024;

/// Encode a Rust `&str` as a NUL-terminated UTF-16 buffer for Win32 `*W` calls.
pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Decode a NUL-terminated (or fixed-size) UTF-16 slice into a trimmed `String`.
pub fn from_wide_slice(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

/// Safely decode a Win32 `PWSTR` pointer if non-null.
///
/// # Safety
/// `ptr` must be either null or point to a valid NUL-terminated UTF-16 string.
pub unsafe fn from_pwstr(ptr: PWSTR) -> String {
    if ptr.is_null() {
        return String::new();
    }
    unsafe { ptr.to_string().unwrap_or_default() }
}

/// Convert raw bytes to MiB using integer division (rounded to nearest MiB for non-zero tiny pools? No, floor MiB).
pub fn bytes_to_mb(bytes: u64) -> u64 {
    bytes / MIB
}

/// RAII wrapper for a Win32 `HANDLE`.
pub struct OwnedHandle(pub HANDLE);

impl OwnedHandle {
    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// RAII wrapper for a Win32 Service Control Manager / Service `SC_HANDLE`.
pub struct OwnedScHandle(pub SC_HANDLE);

impl OwnedScHandle {
    pub fn raw(&self) -> SC_HANDLE {
        self.0
    }
}

impl Drop for OwnedScHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseServiceHandle(self.0);
            }
        }
    }
}

/// RAII wrapper for a Win32 Registry `HKEY`.
pub struct OwnedRegKey(pub HKEY);

impl Drop for OwnedRegKey {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

/// RAII wrapper for a SetupAPI `HDEVINFO` device information set.
pub struct OwnedDevInfo(pub HDEVINFO);

impl OwnedDevInfo {
    pub fn raw(&self) -> HDEVINFO {
        self.0
    }
}

impl Drop for OwnedDevInfo {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = SetupDiDestroyDeviceInfoList(self.0);
            }
        }
    }
}

/// Read a string (`REG_SZ` / `REG_EXPAND_SZ`) value from the Windows Registry.
pub fn read_reg_string(root: HKEY, subkey: &str, value_name: &str) -> Option<String> {
    read_reg_text(root, subkey, value_name, false).map(|wide| from_wide_slice(&wide))
}

/// A missing value on a readable key means an empty dependency list.
/// An unreadable key or malformed value is unknown.
pub fn read_reg_multi(root: HKEY, subkey: &str, value_name: &str) -> Option<Vec<String>> {
    let wide = read_reg_text(root, subkey, value_name, true)?;
    if !wide.is_empty() && !wide.ends_with(&[0, 0]) {
        return None;
    }
    wide.split(|&ch| ch == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf16(s).ok())
        .collect()
}

fn read_reg_text(root: HKEY, subkey: &str, value_name: &str, multi: bool) -> Option<Vec<u16>> {
    let subkey_w = to_wide(subkey);
    let value_w = to_wide(value_name);

    let mut hkey = HKEY::default();
    let status = unsafe {
        RegOpenKeyExW(
            root,
            PCWSTR(subkey_w.as_ptr()),
            Some(0),
            KEY_READ,
            &mut hkey,
        )
    };
    if status.is_err() {
        return None;
    }
    let _guard = OwnedRegKey(hkey);

    let mut value_type = REG_VALUE_TYPE::default();
    let mut byte_len: u32 = 0;
    let status = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(value_w.as_ptr()),
            None,
            Some(&mut value_type),
            None,
            Some(&mut byte_len),
        )
    };
    if multi && status == windows::Win32::Foundation::ERROR_FILE_NOT_FOUND {
        return Some(Vec::new());
    }
    if status.is_err() || byte_len == 0 || !byte_len.is_multiple_of(2) {
        return None;
    }
    let expected = value_type;
    if if multi {
        value_type != windows::Win32::System::Registry::REG_MULTI_SZ
    } else {
        value_type != REG_SZ && value_type != REG_EXPAND_SZ
    } {
        return None;
    }

    let mut buf = vec![0u8; byte_len as usize];
    let status = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(value_w.as_ptr()),
            None,
            Some(&mut value_type),
            Some(buf.as_mut_ptr()),
            Some(&mut byte_len),
        )
    };
    if status.is_err() || value_type != expected || byte_len as usize != buf.len() {
        return None;
    }

    let wide: Vec<u16> = buf
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&chunk| u16::from_ne_bytes(chunk))
        .collect();
    Some(wide)
}

/// Read a `REG_DWORD` (`u32`) value from the Windows Registry.
pub fn read_reg_u32(root: HKEY, subkey: &str, value_name: &str) -> Option<u32> {
    let subkey_w = to_wide(subkey);
    let value_w = to_wide(value_name);

    let mut hkey = HKEY::default();
    let status = unsafe {
        RegOpenKeyExW(
            root,
            PCWSTR(subkey_w.as_ptr()),
            Some(0),
            KEY_READ,
            &mut hkey,
        )
    };
    if status.is_err() {
        return None;
    }
    let _guard = OwnedRegKey(hkey);

    let mut value_type = REG_VALUE_TYPE::default();
    let mut data: u32 = 0;
    let mut byte_len: u32 = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(value_w.as_ptr()),
            None,
            Some(&mut value_type),
            Some((&mut data as *mut u32).cast::<u8>()),
            Some(&mut byte_len),
        )
    };
    if status.is_err() || value_type != REG_DWORD {
        return None;
    }
    Some(data)
}
