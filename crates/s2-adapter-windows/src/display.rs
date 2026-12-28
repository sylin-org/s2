//! Native Windows display monitor enumeration, hardware-accelerated DXGI Desktop Duplication,
//! GPU `ID3D11VideoContext::VideoProcessorBlt` capture, hot GDI fallback, and hot thread-local
//! WIC image encoding (`system.display.*`).
//!
//! Uses `EnumDisplayMonitors`, `GetMonitorInfoW`, `EnumDisplaySettingsW`, `EnumDisplayDevicesW`,
//! DXGI 1.2 `IDXGIOutputDuplication` + D3D11 `ID3D11VideoProcessor` GPU downscaling, RAII-guarded
//! GDI `GetDC`/`CreateCompatibleDC`/`CreateDIBSection`/`BitBlt`/`StretchBlt`, scoped 1 ms WinMM
//! timer granularity (`timeBeginPeriod(1)`), and Windows Imaging Component (WIC)
//! `IWICImagingFactory` for native PNG/JPEG encoding with localized, invariant-documented `unsafe`
//! blocks and zero handle/COM leaks.

use crate::win32_util::{from_wide_slice, to_wide};
use s2_engine::display::rgb_to_gray;
use s2_engine::{DisplayCaptureSession, EncodedDisplayImage, RawDisplayImage, S2Error};
use s2_spec::{DisplayCaptureOptions, DisplayColorMode, DisplayMonitorRecord};
use std::borrow::Cow;
use std::ffi::c_void;
use std::mem::ManuallyDrop;

use windows::Win32::Foundation::{
    GENERIC_READ, HGLOBAL, HMODULE, LPARAM, RECT, RPC_E_CHANGED_MODE, S_FALSE, S_OK, TRUE,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEX2D_VPIV,
    D3D11_TEX2D_VPOV, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
    D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_CONTENT_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_STREAM, D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
    D3D11_VPIV_DIMENSION_TEXTURE2D, D3D11_VPOV_DIMENSION_TEXTURE2D, D3D11CreateDevice,
    ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, ID3D11VideoContext, ID3D11VideoDevice,
    ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorInputView,
    ID3D11VideoProcessorOutputView,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    IDXGIAdapter, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication,
    IDXGIResource,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, COLORONCOLOR, CreateCompatibleDC,
    CreateDIBSection, DEVMODEW, DIB_RGB_COLORS, DISPLAY_DEVICE_ACTIVE, DISPLAY_DEVICEW, DeleteDC,
    DeleteObject, ENUM_CURRENT_SETTINGS, EnumDisplayDevicesW, EnumDisplayMonitors,
    EnumDisplaySettingsW, GdiFlush, GetDC, GetMonitorInfoW, HALFTONE, HBITMAP, HDC, HGDIOBJ,
    HMONITOR, MONITORINFO, MONITORINFOEXW, ReleaseDC, SRCCOPY, SelectObject, SetBrushOrgEx,
    SetStretchBltMode, StretchBlt,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_ContainerFormatPng,
    GUID_WICPixelFormat8bppGray, GUID_WICPixelFormat24bppBGR, GUID_WICPixelFormat24bppRGB,
    GUID_WICPixelFormat32bppBGR, GUID_WICPixelFormat32bppBGRA, IWICBitmapDecoder,
    IWICBitmapEncoder, IWICBitmapFrameEncode, IWICFormatConverter, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapEncoderNoCache, WICBitmapPaletteTypeMedianCut,
    WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::Media::{TIMERR_NOERROR, timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::Com::StructuredStorage::{
    CreateStreamOnHGlobal, IPropertyBag2, PROPBAG2,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    IStream, STATFLAG_NONAME, STATSTG, STGC_DEFAULT, STREAM_SEEK_SET,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
use windows::core::{BOOL, Interface, PCWSTR, PWSTR};

const HOST_LABEL: &str = "windows";

// ============================================================================
// RAII GDI Resource Guards (Zero Handle Leak Guarantee)
// ============================================================================

/// RAII guard for a desktop screen `HDC` acquired via `GetDC(None)`.
struct OwnedScreenDc(HDC);

impl OwnedScreenDc {
    fn acquire() -> Result<Self, S2Error> {
        // SAFETY: `GetDC(None)` acquires a device context for the entire virtual screen.
        let hdc = unsafe { GetDC(None) };
        if hdc.is_invalid() {
            return Err(S2Error::Adapter(
                "GetDC(None) failed to acquire desktop screen device context".into(),
            ));
        }
        Ok(Self(hdc))
    }

    fn raw(&self) -> HDC {
        self.0
    }
}

impl Drop for OwnedScreenDc {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` was acquired via `GetDC(None)` and is released once on drop.
            unsafe {
                let _ = ReleaseDC(None, self.0);
            }
        }
    }
}

/// RAII guard for a memory `HDC` acquired via `CreateCompatibleDC`.
struct OwnedCompatDc(HDC);

impl OwnedCompatDc {
    fn create(reference: HDC) -> Result<Self, S2Error> {
        // SAFETY: `reference` is a valid screen `HDC`.
        let hdc = unsafe { CreateCompatibleDC(Some(reference)) };
        if hdc.is_invalid() {
            return Err(S2Error::Adapter(
                "CreateCompatibleDC failed to create memory device context".into(),
            ));
        }
        Ok(Self(hdc))
    }

    fn raw(&self) -> HDC {
        self.0
    }
}

impl Drop for OwnedCompatDc {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` was created via `CreateCompatibleDC` and all selected objects
            // have already been restored before this guard drops.
            unsafe {
                let _ = DeleteDC(self.0);
            }
        }
    }
}

/// RAII guard for a GDI `HBITMAP` (such as a DIB section) deleted via `DeleteObject`.
struct OwnedBitmap(HBITMAP);

impl OwnedBitmap {
    fn raw(&self) -> HBITMAP {
        self.0
    }
}

impl Drop for OwnedBitmap {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an owned `HBITMAP` already unselected from any DC.
            unsafe {
                let _ = DeleteObject(self.0.into());
            }
        }
    }
}

/// RAII guard that selects a GDI object into a DC and restores the previous object on drop.
///
/// Must always be declared *after* both the DC and the selected GDI object so it drops first.
struct SelectedGdiObject {
    dc: HDC,
    prev: HGDIOBJ,
}

impl SelectedGdiObject {
    fn select(dc: HDC, obj: HGDIOBJ) -> Result<Self, S2Error> {
        // SAFETY: `dc` and `obj` are valid GDI handles; `SelectObject` returns the prior handle.
        let prev = unsafe { SelectObject(dc, obj) };
        if prev.is_invalid() || prev.0 == (-1_isize as *mut c_void) {
            return Err(S2Error::Adapter(
                "SelectObject failed to bind DIB bitmap into memory DC".into(),
            ));
        }
        Ok(Self { dc, prev })
    }
}

impl Drop for SelectedGdiObject {
    fn drop(&mut self) {
        if !self.dc.is_invalid() && !self.prev.is_invalid() {
            // SAFETY: Restores the original stock GDI object so the DIB bitmap can be deleted safely.
            unsafe {
                let _ = SelectObject(self.dc, self.prev);
            }
        }
    }
}

// ============================================================================
// Display Monitor Enumeration
// ============================================================================

#[derive(Clone, Debug)]
pub(crate) struct RawMonitorInfo {
    pub native_id: String,
    pub friendly_name: Option<String>,
    pub phys_width: u32,
    pub phys_height: u32,
    pub x: i32,
    pub y: i32,
    pub rc_w: u32,
    pub rc_h: u32,
    pub refresh_hz: u32,
    pub primary: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct EnumeratedMonitor {
    pub record: DisplayMonitorRecord,
    pub rc_left: i32,
    pub rc_top: i32,
    pub rc_w: u32,
    pub rc_h: u32,
}

/// Computes DPI scale ratio from physical (`dmPelsWidth`) and logical (`rcMonitor`) widths,
/// rounded to 2 decimals and clamped to `>= 1.0`.
pub(crate) fn compute_display_scale(phys_w: u32, logical_w: u32) -> f64 {
    if phys_w == 0 || logical_w == 0 {
        return 1.0;
    }
    let ratio = f64::from(phys_w) / f64::from(logical_w);
    let rounded = (ratio * 100.0).round() / 100.0;
    if rounded.is_finite() {
        rounded.max(1.0)
    } else {
        1.0
    }
}

/// Deterministically sorts raw monitors (primary first, then `(x, y)` ascending, then device name)
/// and assigns stable 1-indexed IDs (`mon-1`, `mon-2`, ...).
pub(crate) fn finalize_monitors(mut raw: Vec<RawMonitorInfo>) -> Vec<EnumeratedMonitor> {
    raw.sort_by(|a, b| {
        b.primary
            .cmp(&a.primary)
            .then_with(|| a.x.cmp(&b.x))
            .then_with(|| a.y.cmp(&b.y))
            .then_with(|| a.native_id.cmp(&b.native_id))
    });

    raw.into_iter()
        .enumerate()
        .map(|(idx, m)| {
            let ordinal = idx + 1;
            let width = if m.phys_width > 0 {
                m.phys_width
            } else {
                m.rc_w
            };
            let height = if m.phys_height > 0 {
                m.phys_height
            } else {
                m.rc_h
            };
            let scale = compute_display_scale(m.phys_width, m.rc_w);
            let native_id = if m.native_id.is_empty() {
                format!("\\\\.\\DISPLAY{ordinal}")
            } else {
                m.native_id
            };
            let name = m
                .friendly_name
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("Display {ordinal}"));

            EnumeratedMonitor {
                record: DisplayMonitorRecord {
                    id: format!("mon-{ordinal}"),
                    native_id,
                    name,
                    width,
                    height,
                    x: m.x,
                    y: m.y,
                    refresh_hz: m.refresh_hz,
                    scale,
                    primary: m.primary,
                },
                rc_left: m.x,
                rc_top: m.y,
                rc_w: m.rc_w,
                rc_h: m.rc_h,
            }
        })
        .collect()
}

fn query_display_settings(device_name: &str) -> (u32, u32, u32) {
    if device_name.is_empty() {
        return (0, 0, 0);
    }
    let wide = to_wide(device_name);
    let mut dm = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: `wide` is NUL-terminated UTF-16 and `dm.dmSize` equals `size_of::<DEVMODEW>()`.
    let ok = unsafe { EnumDisplaySettingsW(PCWSTR(wide.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm) };
    if !ok.as_bool() {
        return (0, 0, 0);
    }
    (dm.dmPelsWidth, dm.dmPelsHeight, dm.dmDisplayFrequency)
}

fn query_monitor_friendly_name(device_name: &str) -> Option<String> {
    if device_name.is_empty() {
        return None;
    }
    let wide = to_wide(device_name);
    let mut fallback: Option<String> = None;

    for dev_num in 0u32..16 {
        let mut dd = DISPLAY_DEVICEW {
            cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        // SAFETY: `wide` is NUL-terminated UTF-16 and `dd.cb` equals `size_of::<DISPLAY_DEVICEW>()`.
        let ok = unsafe { EnumDisplayDevicesW(PCWSTR(wide.as_ptr()), dev_num, &mut dd, 0) };
        if !ok.as_bool() {
            break;
        }
        let desc = from_wide_slice(&dd.DeviceString).trim().to_owned();
        if desc.is_empty() {
            continue;
        }
        if (dd.StateFlags & DISPLAY_DEVICE_ACTIVE).0 != 0 {
            return Some(desc);
        }
        if fallback.is_none() {
            fallback = Some(desc);
        }
    }

    fallback
}

unsafe extern "system" fn enum_monitor_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _lprect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    if lparam.0 == 0 {
        return BOOL(1);
    }
    // SAFETY: `lparam.0` points to the stack-owned `Vec<RawMonitorInfo>` in `enumerate_monitors`,
    // which stays alive and exclusively borrowed for the synchronous `EnumDisplayMonitors` call.
    let out = unsafe { &mut *(lparam.0 as *mut Vec<RawMonitorInfo>) };

    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: `MONITORINFOEXW` starts with `MONITORINFO` (`#[repr(C)]`) and `cbSize` is set
    // to `size_of::<MONITORINFOEXW>()`, matching the Win32 `GetMonitorInfoW` contract.
    let ok = unsafe {
        GetMonitorInfoW(
            hmonitor,
            (&mut info as *mut MONITORINFOEXW).cast::<MONITORINFO>(),
        )
    };
    if !ok.as_bool() {
        return BOOL(1);
    }

    let rc = info.monitorInfo.rcMonitor;
    let rc_w = rc.right.saturating_sub(rc.left).max(0) as u32;
    let rc_h = rc.bottom.saturating_sub(rc.top).max(0) as u32;
    let native_id = from_wide_slice(&info.szDevice).trim().to_owned();
    let primary = (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0;

    let (phys_width, phys_height, refresh_hz) = query_display_settings(&native_id);
    let friendly_name = query_monitor_friendly_name(&native_id);

    out.push(RawMonitorInfo {
        native_id,
        friendly_name,
        phys_width,
        phys_height,
        x: rc.left,
        y: rc.top,
        rc_w,
        rc_h,
        refresh_hz,
        primary,
    });

    BOOL(1)
}

fn enumerate_monitors() -> Vec<EnumeratedMonitor> {
    let mut raw: Vec<RawMonitorInfo> = Vec::new();
    let lparam = LPARAM((&mut raw as *mut Vec<RawMonitorInfo>) as isize);

    // SAFETY: `enum_monitor_proc` only writes to `raw` via `lparam` during this synchronous call.
    let ok = unsafe { EnumDisplayMonitors(None, None, Some(enum_monitor_proc), lparam) };
    if !ok.as_bool() && raw.is_empty() {
        return Vec::new();
    }
    finalize_monitors(raw)
}

/// Backend identifier for Windows WDDM Indirect Display / virtual display status.
pub const VIRTUAL_DISPLAY_BACKEND: &str = "windows/wddm-idd";
/// Setup check item ID linking `system.display.virtual` to `s2 setup --check`.
pub const VIRTUAL_DISPLAY_SETUP_ITEM_ID: &str = "media-virtual-display";

/// Passive snapshot of Windows physical display and WDDM Indirect Display (IDD) virtual driver readiness.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowsVirtualDisplayStatus {
    pub backend: &'static str,
    pub available: bool,
    pub active: bool,
    pub physical_monitors: usize,
    pub virtual_drivers: Vec<String>,
    pub reason: Option<String>,
}

/// Recognizes common Windows WDDM Indirect Display (IDD) and virtual display adapters
/// from display adapter / device description strings without fabricating any synthetic state.
pub fn detect_virtual_display_drivers(adapter_names: &[&str]) -> Vec<String> {
    const PATTERNS: &[&str] = &[
        "virtual display",
        "indirect display",
        "iddsampledriver",
        "parsec virtual display",
        "chrome remote desktop",
        "displaylink",
        "sudomaker",
    ];

    let mut detected: Vec<String> = Vec::new();
    for &raw in adapter_names {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let low = trimmed.to_ascii_lowercase();
        if PATTERNS.iter().any(|pat| low.contains(pat))
            && !detected
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(trimmed))
        {
            detected.push(trimmed.to_owned());
        }
    }
    detected
}

fn push_unique_ci(out: &mut Vec<String>, candidate: &str) {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return;
    }
    if !out.iter().any(|s| s.eq_ignore_ascii_case(trimmed)) {
        out.push(trimmed.to_owned());
    }
}

/// Passively enumerates installed Windows display adapter description strings via
/// `EnumDisplayDevicesW` and DXGI `EnumAdapters1` (zero subprocesses, 0% idle load).
pub fn enumerate_display_adapter_names() -> Vec<String> {
    let mut names = Vec::new();

    for dev_num in 0u32..64 {
        let mut dd = DISPLAY_DEVICEW {
            cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        // SAFETY: `PCWSTR::null()` enumerates all installed display adapters; `dd.cb` is initialized.
        let ok = unsafe { EnumDisplayDevicesW(PCWSTR::null(), dev_num, &mut dd, 0) };
        if !ok.as_bool() {
            break;
        }
        let desc = from_wide_slice(&dd.DeviceString);
        push_unique_ci(&mut names, &desc);
    }

    // SAFETY: Standard read-only DXGI 1.1 factory enumeration.
    if let Ok(factory) = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() } {
        let mut adapter_idx = 0u32;
        loop {
            // SAFETY: Enumerates DXGI adapters sequentially until `DXGI_ERROR_NOT_FOUND`.
            let Ok(adapter) = (unsafe { factory.EnumAdapters1(adapter_idx) }) else {
                break;
            };
            // SAFETY: `GetDesc1` populates `DXGI_ADAPTER_DESC1` for the adapter.
            if let Ok(desc) = unsafe { adapter.GetDesc1() } {
                let adapter_desc = from_wide_slice(&desc.Description);
                push_unique_ci(&mut names, &adapter_desc);
            }
            adapter_idx += 1;
        }
    }

    names
}

/// Passively probes Windows active monitors and installed WDDM Indirect Display (IDD)
/// virtual display drivers (0% idle load — never creates or starts virtual displays).
pub fn probe_virtual_display_status() -> WindowsVirtualDisplayStatus {
    let monitors = enumerate_monitors();
    let adapter_names = enumerate_display_adapter_names();
    let name_refs: Vec<&str> = adapter_names.iter().map(String::as_str).collect();
    let virtual_drivers = detect_virtual_display_drivers(&name_refs);

    let physical_monitors = monitors.len();
    let has_virtual = !virtual_drivers.is_empty();
    let available = physical_monitors > 0 || has_virtual;
    let active = has_virtual;
    let reason = if available {
        None
    } else {
        Some(
            "no active physical display or Windows WDDM Indirect Display (IDD) virtual display driver detected"
                .to_owned(),
        )
    };

    WindowsVirtualDisplayStatus {
        backend: VIRTUAL_DISPLAY_BACKEND,
        available,
        active,
        physical_monitors,
        virtual_drivers,
        reason,
    }
}

/// Enumerates all active Windows display monitors via Win32 GDI.
///
/// Returns an empty `Vec` cleanly in headless / Session-0 contexts with no active displays.
pub fn collect_display_monitors() -> Result<Vec<DisplayMonitorRecord>, S2Error> {
    Ok(enumerate_monitors().into_iter().map(|m| m.record).collect())
}

// ============================================================================
// Screenshot Capture & Pure DIB Pixel Helpers
// ============================================================================

/// Computes the 4-byte-aligned row stride in bytes for a 24-bit Win32 DIB.
pub(crate) const fn dib24_row_stride(width: u32) -> usize {
    ((width as usize) * 3 + 3) & !3
}

/// Computes target `(dst_w, dst_h)` for a capture rect `(src_w, src_h)` and optional `width`.
///
/// Downscales preserving aspect ratio only when `requested_w < src_w`; never upscales.
pub(crate) fn compute_capture_dims(src_w: u32, src_h: u32, requested_w: Option<u32>) -> (u32, u32) {
    if let Some(w) = requested_w
        && w < src_w
        && src_w > 0
        && src_h > 0
    {
        let dst_h = ((u64::from(w) * u64::from(src_h) + u64::from(src_w) / 2) / u64::from(src_w))
            .max(1) as u32;
        (w, dst_h)
    } else {
        (src_w, src_h)
    }
}

/// Converts a top-down 24-bit BGR Win32 DIB buffer (4-byte padded rows) into tightly packed
/// 24-bit RGB bytes of length `width * height * 3`.
pub(crate) fn bgr24_dib_to_rgb24(bgr: &[u8], width: u32, height: u32) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 {
        return Vec::new();
    }
    let stride = dib24_row_stride(width);
    let row_bytes = w * 3;
    let mut rgb = Vec::with_capacity(row_bytes * h);

    for y in 0..h {
        let row_start = y * stride;
        let row_end = row_start + row_bytes;
        let row = &bgr[row_start..row_end];
        for px in row.as_chunks::<3>().0 {
            rgb.push(px[2]); // R
            rgb.push(px[1]); // G
            rgb.push(px[0]); // B
        }
    }
    rgb
}

/// Converts a top-down 32-bit BGRA surface with arbitrary `row_pitch` (`>= width * 4`)
/// into tightly packed 24-bit RGB bytes of length `width * height * 3`.
pub(crate) fn bgra32_pitched_to_rgb24(
    bgra: &[u8],
    row_pitch: usize,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let row_bytes = w.saturating_mul(4);
    if w == 0 || h == 0 || row_pitch < row_bytes {
        return Vec::new();
    }
    let needed_src = (h - 1).saturating_mul(row_pitch).saturating_add(row_bytes);
    if bgra.len() < needed_src {
        return Vec::new();
    }

    let mut rgb = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        let row_start = y * row_pitch;
        let row = &bgra[row_start..row_start + row_bytes];
        for px in row.as_chunks::<4>().0 {
            rgb.push(px[2]); // R
            rgb.push(px[1]); // G
            rgb.push(px[0]); // B
        }
    }
    rgb
}

/// Resolves the target monitor by `None`/`"primary"`, or by `id`, `native_id`, or `name`
/// (all case-insensitive).
pub(crate) fn resolve_target_monitor<'a>(
    monitors: &'a [EnumeratedMonitor],
    monitor_key: Option<&str>,
) -> Result<&'a EnumeratedMonitor, S2Error> {
    let trimmed = monitor_key.map(str::trim).filter(|s| !s.is_empty());
    if monitors.is_empty() {
        let namespace = match trimmed {
            Some(k) if !k.eq_ignore_ascii_case("primary") => {
                format!("system.display.capture/{k}")
            }
            _ => "system.display.capture".into(),
        };
        return Err(S2Error::CapabilityUnavailable {
            namespace,
            host: HOST_LABEL.into(),
            reason: "no active display monitors detected in this Windows session".into(),
            siblings: Vec::new(),
        });
    }

    match trimmed {
        None => Ok(monitors
            .iter()
            .find(|m| m.record.primary)
            .unwrap_or(&monitors[0])),
        Some(k) if k.eq_ignore_ascii_case("primary") => Ok(monitors
            .iter()
            .find(|m| m.record.primary)
            .unwrap_or(&monitors[0])),
        Some(k) => monitors
            .iter()
            .find(|m| m.record.id.eq_ignore_ascii_case(k))
            .or_else(|| {
                monitors
                    .iter()
                    .find(|m| m.record.native_id.eq_ignore_ascii_case(k))
            })
            .or_else(|| {
                monitors
                    .iter()
                    .find(|m| m.record.name.eq_ignore_ascii_case(k))
            })
            .ok_or_else(|| {
                let available: Vec<&str> = monitors.iter().map(|m| m.record.id.as_str()).collect();
                S2Error::CapabilityUnavailable {
                    namespace: format!("system.display.capture/{k}"),
                    host: HOST_LABEL.into(),
                    reason: format!(
                        "display monitor `{k}` not found (available: {}; or `primary`)",
                        available.join(", ")
                    ),
                    siblings: available
                        .into_iter()
                        .map(|id| format!("system.display/{id}.capture"))
                        .collect(),
                }
            }),
    }
}

/// Captures a tightly packed 24-bit RGB screenshot of the requested Windows display monitor.
pub fn capture_display_screenshot(
    monitor_key: Option<&str>,
    opts: DisplayCaptureOptions,
) -> Result<RawDisplayImage, S2Error> {
    let validated_width =
        match opts.width {
            Some(w) => Some(DisplayCaptureOptions::validate_width(w).map_err(|message| {
                S2Error::Parse {
                    message,
                    hint: "Specify width between 32 and 3840 pixels (e.g. `width=320`).".into(),
                }
            })?),
            None => None,
        };

    let monitors = enumerate_monitors();
    let mon = resolve_target_monitor(&monitors, monitor_key)?;

    let src_w = mon.rc_w;
    let src_h = mon.rc_h;
    if src_w == 0 || src_h == 0 {
        return Err(S2Error::Adapter(format!(
            "display monitor `{}` reported empty capture rect ({src_w}x{src_h})",
            mon.record.id
        )));
    }

    let (dst_w, dst_h) = compute_capture_dims(src_w, src_h, validated_width);

    // Strict RAII declaration order ensures unwind drops in reverse order:
    // 1. `_selected` (unselects DIB from mem_dc)
    // 2. `_dib_bmp`  (DeleteObject)
    // 3. `mem_dc`    (DeleteDC)
    // 4. `screen_dc` (ReleaseDC)
    let screen_dc = OwnedScreenDc::acquire()?;
    let mem_dc = OwnedCompatDc::create(screen_dc.raw())?;

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: dst_w as i32,
            biHeight: -(dst_h as i32), // Negative height = top-down DIB (row 0 = top of screen)
            biPlanes: 1,
            biBitCount: 24,
            biCompression: BI_RGB.0,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [Default::default()],
    };

    let mut bits_ptr: *mut c_void = std::ptr::null_mut();
    // SAFETY: `mem_dc` is valid, `bmi` describes a top-down 24-bit BI_RGB DIB, and `bits_ptr`
    // receives the GDI-owned pixel buffer pointer valid while `_dib_bmp` is alive.
    let hbitmap = unsafe {
        CreateDIBSection(
            Some(mem_dc.raw()),
            &bmi,
            DIB_RGB_COLORS,
            &mut bits_ptr,
            None,
            0,
        )
    }
    .map_err(|e| S2Error::Adapter(format!("CreateDIBSection({dst_w}x{dst_h}) failed: {e}")))?;
    let dib_bmp = OwnedBitmap(hbitmap);
    if bits_ptr.is_null() {
        return Err(S2Error::Adapter(format!(
            "CreateDIBSection({dst_w}x{dst_h}) returned null pixel buffer"
        )));
    }

    let _selected = SelectedGdiObject::select(mem_dc.raw(), dib_bmp.raw().into())?;

    if dst_w == src_w && dst_h == src_h {
        // SAFETY: `mem_dc` has `dib_bmp` selected; `screen_dc` covers virtual screen coordinates
        // matching `GetMonitorInfoW().rcMonitor`.
        unsafe {
            BitBlt(
                mem_dc.raw(),
                0,
                0,
                dst_w as i32,
                dst_h as i32,
                Some(screen_dc.raw()),
                mon.rc_left,
                mon.rc_top,
                SRCCOPY,
            )
        }
        .map_err(|e| {
            S2Error::Adapter(format!(
                "BitBlt({dst_w}x{dst_h}) failed for `{}`: {e}",
                mon.record.id
            ))
        })?;
    } else {
        // SAFETY: `mem_dc` is a valid memory DC with `dib_bmp` selected; `SetBrushOrgEx(0, 0)`
        // is required by Win32 after `SetStretchBltMode(HALFTONE)`.
        unsafe {
            let _ = SetStretchBltMode(mem_dc.raw(), HALFTONE);
            let _ = SetBrushOrgEx(mem_dc.raw(), 0, 0, None);
            if !StretchBlt(
                mem_dc.raw(),
                0,
                0,
                dst_w as i32,
                dst_h as i32,
                Some(screen_dc.raw()),
                mon.rc_left,
                mon.rc_top,
                src_w as i32,
                src_h as i32,
                SRCCOPY,
            )
            .as_bool()
            {
                return Err(S2Error::Adapter(format!(
                    "StretchBlt({src_w}x{src_h} -> {dst_w}x{dst_h}) failed for `{}`",
                    mon.record.id
                )));
            }
        }
    }

    // SAFETY: Ensures all queued GDI blits have flushed into `bits_ptr` before reading.
    unsafe {
        let _ = GdiFlush();
    }

    let stride = dib24_row_stride(dst_w);
    let total_dib_bytes = stride
        .checked_mul(dst_h as usize)
        .ok_or_else(|| S2Error::Adapter("DIB buffer size overflow".into()))?;
    // SAFETY: `CreateDIBSection` guarantees `bits_ptr` points to `stride * dst_h` initialized bytes
    // owned by `dib_bmp`, which outlives `dib_slice`.
    let dib_slice = unsafe { std::slice::from_raw_parts(bits_ptr.cast::<u8>(), total_dib_bytes) };
    let rgb = bgr24_dib_to_rgb24(dib_slice, dst_w, dst_h);

    Ok(RawDisplayImage {
        monitor_id: mon.record.id.clone(),
        width: dst_w,
        height: dst_h,
        native_width: mon.record.width,
        native_height: mon.record.height,
        rgb,
    })
}

// ============================================================================
// Persistent High-FPS Windows Display Capture Session
// (DXGI Desktop Duplication + GPU VideoProcessorBlt + Automatic Hot GDI Fallback)
// ============================================================================

/// Scoped RAII guard for Windows 1 ms multimedia timer granularity (`timeBeginPeriod(1)`).
///
/// Ensures 15/30/60 Hz pacing is not quantized to Windows' default 15.6 ms system tick,
/// and restores power-saving timer granularity immediately via `timeEndPeriod(1)` on drop.
struct TimerPeriodGuard {
    active: bool,
}

impl TimerPeriodGuard {
    fn acquire_1ms() -> Self {
        // SAFETY: `timeBeginPeriod(1)` requests 1 ms timer resolution (returns `TIMERR_NOERROR` on success).
        let rc = unsafe { timeBeginPeriod(1) };
        Self {
            active: rc == TIMERR_NOERROR,
        }
    }
}

impl Drop for TimerPeriodGuard {
    fn drop(&mut self) {
        if self.active {
            // SAFETY: Paired 1:1 with a successful `timeBeginPeriod(1)` call.
            unsafe {
                let _ = timeEndPeriod(1);
            }
        }
    }
}

#[derive(Clone, Debug)]
struct CachedMonitorTarget {
    monitor_id: String,
    native_id: String,
    rc_left: i32,
    rc_top: i32,
    rc_w: u32,
    rc_h: u32,
    native_w: u32,
    native_h: u32,
    dst_w: u32,
    dst_h: u32,
}

fn resolve_cached_monitor(
    monitor_key: Option<&str>,
    validated_width: Option<u32>,
) -> Result<CachedMonitorTarget, S2Error> {
    let monitors = enumerate_monitors();
    let mon = resolve_target_monitor(&monitors, monitor_key)?;
    if mon.rc_w == 0 || mon.rc_h == 0 {
        return Err(S2Error::Adapter(format!(
            "display monitor `{}` reported empty capture rect ({}x{})",
            mon.record.id, mon.rc_w, mon.rc_h
        )));
    }
    let (dst_w, dst_h) = compute_capture_dims(mon.rc_w, mon.rc_h, validated_width);
    Ok(CachedMonitorTarget {
        monitor_id: mon.record.id.clone(),
        native_id: mon.record.native_id.clone(),
        rc_left: mon.rc_left,
        rc_top: mon.rc_top,
        rc_w: mon.rc_w,
        rc_h: mon.rc_h,
        native_w: mon.record.width,
        native_h: mon.record.height,
        dst_w,
        dst_h,
    })
}

/// RAII guard ensuring `IDXGIOutputDuplication::ReleaseFrame()` is always invoked after a
/// successful `AcquireNextFrame()`.
struct AcquiredFrameGuard<'a>(&'a IDXGIOutputDuplication);

impl Drop for AcquiredFrameGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: Paired 1:1 with a successful `AcquireNextFrame` on `self.0`.
        unsafe {
            let _ = self.0.ReleaseFrame();
        }
    }
}

/// RAII guard ensuring `ID3D11DeviceContext::Unmap()` is always invoked after `Map()`.
struct MappedTextureGuard<'a> {
    ctx: &'a ID3D11DeviceContext,
    tex: &'a ID3D11Texture2D,
}

impl Drop for MappedTextureGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: Paired 1:1 with a successful `Map(self.tex, 0, ...)`.
        unsafe {
            self.ctx.Unmap(self.tex, 0);
        }
    }
}

enum DxgiFrameError {
    Timeout,
    AccessLost,
    Fatal,
}

struct VideoScaleResources {
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    gpu_out_tex: ID3D11Texture2D,
    output_view: ID3D11VideoProcessorOutputView,
    staging_tex: ID3D11Texture2D,
}

impl VideoScaleResources {
    fn create(
        device: &ID3D11Device,
        video_device: &ID3D11VideoDevice,
        video_ctx: &ID3D11VideoContext,
        src_w: u32,
        src_h: u32,
        dst_w: u32,
        dst_h: u32,
    ) -> Result<Self, String> {
        let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: DXGI_RATIONAL {
                Numerator: 60,
                Denominator: 1,
            },
            InputWidth: src_w,
            InputHeight: src_h,
            OutputFrameRate: DXGI_RATIONAL {
                Numerator: 60,
                Denominator: 1,
            },
            OutputWidth: dst_w,
            OutputHeight: dst_h,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        // SAFETY: `content_desc` specifies valid non-zero progressive video dimensions.
        let enumerator = unsafe { video_device.CreateVideoProcessorEnumerator(&content_desc) }
            .map_err(|e| {
                format!(
                    "CreateVideoProcessorEnumerator({src_w}x{src_h}->{dst_w}x{dst_h}) failed: {e}"
                )
            })?;
        // SAFETY: `enumerator` is valid and rate conversion index 0 always exists.
        let processor = unsafe { video_device.CreateVideoProcessor(&enumerator, 0) }
            .map_err(|e| format!("CreateVideoProcessor failed: {e}"))?;

        let src_rect = RECT {
            left: 0,
            top: 0,
            right: src_w as i32,
            bottom: src_h as i32,
        };
        let dst_rect = RECT {
            left: 0,
            top: 0,
            right: dst_w as i32,
            bottom: dst_h as i32,
        };
        // SAFETY: `processor` and `video_ctx` belong to the same `ID3D11Device`.
        // Disabling driver auto-processing preserves crisp desktop colors and text.
        unsafe {
            video_ctx.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            video_ctx.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&src_rect));
            video_ctx.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&dst_rect));
            video_ctx.VideoProcessorSetOutputTargetRect(&processor, true, Some(&dst_rect));
        }

        let gpu_out_desc = D3D11_TEXTURE2D_DESC {
            Width: dst_w,
            Height: dst_h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut gpu_out_opt: Option<ID3D11Texture2D> = None;
        // SAFETY: Standard D3D11 default BGRA render-target texture creation.
        unsafe { device.CreateTexture2D(&gpu_out_desc, None, Some(&mut gpu_out_opt)) }
            .map_err(|e| format!("CreateTexture2D(gpu_out {dst_w}x{dst_h}) failed: {e}"))?;
        let gpu_out_tex = gpu_out_opt.ok_or_else(|| "CreateTexture2D returned None".to_owned())?;

        let out_view_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };
        let mut out_view_opt: Option<ID3D11VideoProcessorOutputView> = None;
        // SAFETY: `gpu_out_tex` has `D3D11_BIND_RENDER_TARGET` and matches `enumerator`.
        unsafe {
            video_device.CreateVideoProcessorOutputView(
                &gpu_out_tex,
                &enumerator,
                &out_view_desc,
                Some(&mut out_view_opt),
            )
        }
        .map_err(|e| format!("CreateVideoProcessorOutputView failed: {e}"))?;
        let output_view = out_view_opt
            .ok_or_else(|| "CreateVideoProcessorOutputView returned None".to_owned())?;

        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: dst_w,
            Height: dst_h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging_opt: Option<ID3D11Texture2D> = None;
        // SAFETY: Standard D3D11 CPU-readable BGRA staging texture creation.
        unsafe { device.CreateTexture2D(&staging_desc, None, Some(&mut staging_opt)) }
            .map_err(|e| format!("CreateTexture2D(staging {dst_w}x{dst_h}) failed: {e}"))?;
        let staging_tex =
            staging_opt.ok_or_else(|| "CreateTexture2D(staging) returned None".to_owned())?;

        Ok(Self {
            src_w,
            src_h,
            dst_w,
            dst_h,
            enumerator,
            processor,
            gpu_out_tex,
            output_view,
            staging_tex,
        })
    }
}

fn find_dxgi_adapter_and_output(native_id: &str) -> Result<(IDXGIAdapter1, IDXGIOutput1), String> {
    // SAFETY: Standard DXGI 1.1 factory creation.
    let factory: IDXGIFactory1 =
        unsafe { CreateDXGIFactory1() }.map_err(|e| format!("CreateDXGIFactory1 failed: {e}"))?;

    let mut adapter_idx = 0u32;
    loop {
        // SAFETY: Enumerates DXGI adapters sequentially until `DXGI_ERROR_NOT_FOUND`.
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(adapter_idx) }) else {
            break;
        };
        let mut output_idx = 0u32;
        loop {
            // SAFETY: Enumerates outputs attached to `adapter`.
            let Ok(output) = (unsafe { adapter.EnumOutputs(output_idx) }) else {
                break;
            };
            // SAFETY: `GetDesc` populates `DXGI_OUTPUT_DESC` for the active output.
            if let Ok(desc) = unsafe { output.GetDesc() } {
                let dev_name = from_wide_slice(&desc.DeviceName).trim().to_owned();
                if dev_name.eq_ignore_ascii_case(native_id) {
                    let output1: IDXGIOutput1 = output
                        .cast()
                        .map_err(|e| format!("IDXGIOutput -> IDXGIOutput1 cast failed: {e}"))?;
                    return Ok((adapter, output1));
                }
            }
            output_idx += 1;
        }
        adapter_idx += 1;
    }

    Err(format!(
        "no DXGI output matched display device `{native_id}`"
    ))
}

/// Hardware-accelerated DXGI 1.2 Desktop Duplication + D3D11 `VideoProcessorBlt` pipeline.
struct DxgiGpuPipeline {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    video_device: ID3D11VideoDevice,
    video_ctx: ID3D11VideoContext,
    dupl: IDXGIOutputDuplication,
    scaler: VideoScaleResources,
    #[cfg(test)]
    gpu_frames: usize,
}

impl DxgiGpuPipeline {
    fn open(target: &CachedMonitorTarget, validated_width: Option<u32>) -> Result<Self, String> {
        let (adapter1, output1) = find_dxgi_adapter_and_output(&target.native_id)?;
        let adapter: IDXGIAdapter = adapter1
            .cast()
            .map_err(|e| format!("IDXGIAdapter1 -> IDXGIAdapter cast failed: {e}"))?;

        let feature_levels = [
            D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_10_1,
            D3D_FEATURE_LEVEL_10_0,
        ];
        let mut device_opt: Option<ID3D11Device> = None;
        let mut context_opt: Option<ID3D11DeviceContext> = None;

        // SAFETY: `D3D_DRIVER_TYPE_UNKNOWN` is required when passing an explicit `IDXGIAdapter`.
        unsafe {
            D3D11CreateDevice(
                Some(&adapter),
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut device_opt),
                None,
                Some(&mut context_opt),
            )
        }
        .map_err(|e| format!("D3D11CreateDevice failed: {e}"))?;

        let device = device_opt.ok_or_else(|| "D3D11CreateDevice returned no device".to_owned())?;
        let context =
            context_opt.ok_or_else(|| "D3D11CreateDevice returned no context".to_owned())?;

        // SAFETY: `output1` belongs to `adapter`, which created `device`.
        let dupl = unsafe { output1.DuplicateOutput(&device) }
            .map_err(|e| format!("IDXGIOutput1::DuplicateOutput failed: {e}"))?;

        let video_device: ID3D11VideoDevice = device
            .cast()
            .map_err(|e| format!("ID3D11Device -> ID3D11VideoDevice failed: {e}"))?;
        let video_ctx: ID3D11VideoContext = context
            .cast()
            .map_err(|e| format!("ID3D11DeviceContext -> ID3D11VideoContext failed: {e}"))?;

        // SAFETY: `GetDesc` queries the duplicated desktop surface dimensions directly from DXGI.
        let dupl_desc = unsafe { dupl.GetDesc() };
        let src_w = if dupl_desc.ModeDesc.Width > 0 {
            dupl_desc.ModeDesc.Width
        } else {
            target.native_w.max(target.rc_w)
        };
        let src_h = if dupl_desc.ModeDesc.Height > 0 {
            dupl_desc.ModeDesc.Height
        } else {
            target.native_h.max(target.rc_h)
        };
        let (dst_w, dst_h) = compute_capture_dims(src_w, src_h, validated_width);

        let scaler = VideoScaleResources::create(
            &device,
            &video_device,
            &video_ctx,
            src_w,
            src_h,
            dst_w,
            dst_h,
        )?;

        Ok(Self {
            device,
            context,
            video_device,
            video_ctx,
            dupl,
            scaler,
            #[cfg(test)]
            gpu_frames: 0,
        })
    }

    fn acquire_and_scale(
        &mut self,
        timeout_ms: u32,
        validated_width: Option<u32>,
        monitor_id: &str,
    ) -> Result<RawDisplayImage, DxgiFrameError> {
        let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource_opt: Option<IDXGIResource> = None;

        // SAFETY: `frame_info` and `resource_opt` are valid stack out-parameters.
        let acq = unsafe {
            self.dupl
                .AcquireNextFrame(timeout_ms, &mut frame_info, &mut resource_opt)
        };
        if let Err(err) = acq {
            let code = err.code();
            if code == DXGI_ERROR_WAIT_TIMEOUT {
                return Err(DxgiFrameError::Timeout);
            }
            if code == DXGI_ERROR_ACCESS_LOST {
                return Err(DxgiFrameError::AccessLost);
            }
            return Err(DxgiFrameError::Fatal);
        }

        // RAII guard guarantees `ReleaseFrame()` runs on every return path from this point on.
        let _release_guard = AcquiredFrameGuard(&self.dupl);

        let resource = resource_opt.ok_or(DxgiFrameError::Fatal)?;
        let desktop_tex: ID3D11Texture2D = resource.cast().map_err(|_| DxgiFrameError::Fatal)?;

        let mut tex_desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: Queries the actual acquired desktop texture dimensions.
        unsafe { desktop_tex.GetDesc(&mut tex_desc) };
        if tex_desc.Width == 0 || tex_desc.Height == 0 {
            return Err(DxgiFrameError::Fatal);
        }

        if tex_desc.Width != self.scaler.src_w || tex_desc.Height != self.scaler.src_h {
            let (new_dst_w, new_dst_h) =
                compute_capture_dims(tex_desc.Width, tex_desc.Height, validated_width);
            self.scaler = VideoScaleResources::create(
                &self.device,
                &self.video_device,
                &self.video_ctx,
                tex_desc.Width,
                tex_desc.Height,
                new_dst_w,
                new_dst_h,
            )
            .map_err(|_| DxgiFrameError::Fatal)?;
        }

        let in_view_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV {
                    MipSlice: 0,
                    ArraySlice: 0,
                },
            },
        };
        let mut in_view_opt: Option<ID3D11VideoProcessorInputView> = None;
        // SAFETY: `desktop_tex` is a valid 2D GPU texture matching `self.scaler.enumerator`.
        unsafe {
            self.video_device.CreateVideoProcessorInputView(
                &desktop_tex,
                &self.scaler.enumerator,
                &in_view_desc,
                Some(&mut in_view_opt),
            )
        }
        .map_err(|_| DxgiFrameError::Fatal)?;
        let in_view = in_view_opt.ok_or(DxgiFrameError::Fatal)?;

        let mut streams = [D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: TRUE,
            OutputIndex: 0,
            InputFrameOrField: 0,
            PastFrames: 0,
            FutureFrames: 0,
            ppPastSurfaces: std::ptr::null_mut(),
            pInputSurface: ManuallyDrop::new(Some(in_view)),
            ppFutureSurfaces: std::ptr::null_mut(),
            ppPastSurfacesRight: std::ptr::null_mut(),
            pInputSurfaceRight: ManuallyDrop::new(None),
            ppFutureSurfacesRight: std::ptr::null_mut(),
        }];

        // SAFETY: `streams[0].pInputSurface` is a valid input view for `desktop_tex`;
        // we immediately drop `ManuallyDrop` right after `VideoProcessorBlt` to prevent COM leaks.
        let blt_res = unsafe {
            self.video_ctx.VideoProcessorBlt(
                &self.scaler.processor,
                &self.scaler.output_view,
                0,
                &streams,
            )
        };
        // SAFETY: `streams[0].pInputSurface` is no longer accessed after `VideoProcessorBlt`.
        unsafe {
            ManuallyDrop::drop(&mut streams[0].pInputSurface);
        }
        blt_res.map_err(|_| DxgiFrameError::Fatal)?;

        // SAFETY: `staging_tex` and `gpu_out_tex` share identical dimensions and `B8G8R8A8_UNORM` format.
        unsafe {
            self.context
                .CopyResource(&self.scaler.staging_tex, &self.scaler.gpu_out_tex);
        }

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: `staging_tex` was created with `D3D11_USAGE_STAGING | D3D11_CPU_ACCESS_READ`.
        unsafe {
            self.context.Map(
                &self.scaler.staging_tex,
                0,
                D3D11_MAP_READ,
                0,
                Some(&mut mapped),
            )
        }
        .map_err(|_| DxgiFrameError::Fatal)?;
        let _map_guard = MappedTextureGuard {
            ctx: &self.context,
            tex: &self.scaler.staging_tex,
        };

        if mapped.pData.is_null() {
            return Err(DxgiFrameError::Fatal);
        }

        let dst_w = self.scaler.dst_w;
        let dst_h = self.scaler.dst_h;
        let row_pitch = mapped.RowPitch as usize;
        let total_mapped = row_pitch
            .checked_mul(dst_h as usize)
            .ok_or(DxgiFrameError::Fatal)?;
        // SAFETY: D3D11 guarantees `mapped.pData` is readable for `RowPitch * dst_h` bytes until `Unmap`.
        let bgra_slice =
            unsafe { std::slice::from_raw_parts(mapped.pData.cast::<u8>(), total_mapped) };
        let rgb = bgra32_pitched_to_rgb24(bgra_slice, row_pitch, dst_w, dst_h);

        #[cfg(test)]
        {
            self.gpu_frames += 1;
        }

        Ok(RawDisplayImage {
            monitor_id: monitor_id.to_owned(),
            width: dst_w,
            height: dst_h,
            native_width: tex_desc.Width,
            native_height: tex_desc.Height,
            rgb,
        })
    }
}

/// Persistent hot GDI fallback pipeline reusing one screen DC, one memory DC, and one DIB section
/// across all frames with fast `COLORONCOLOR` downscaling.
struct HotGdiPipeline {
    target: CachedMonitorTarget,
    // Strict field declaration order enforces reverse-acquisition drop order:
    // 1. `_selected` restores stock bitmap into `mem_dc`
    // 2. `_dib_bmp`  deletes the DIB section (`DeleteObject`)
    // 3. `mem_dc`    deletes the memory DC (`DeleteDC`)
    // 4. `screen_dc` releases the desktop DC (`ReleaseDC`)
    _selected: SelectedGdiObject,
    _dib_bmp: OwnedBitmap,
    mem_dc: OwnedCompatDc,
    screen_dc: OwnedScreenDc,
    bits_ptr: *const u8,
    total_dib_bytes: usize,
}

impl HotGdiPipeline {
    fn open(target: &CachedMonitorTarget) -> Result<Self, S2Error> {
        let dst_w = target.dst_w;
        let dst_h = target.dst_h;
        let screen_dc = OwnedScreenDc::acquire()?;
        let mem_dc = OwnedCompatDc::create(screen_dc.raw())?;

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: dst_w as i32,
                biHeight: -(dst_h as i32), // Negative height = top-down DIB
                biPlanes: 1,
                biBitCount: 24,
                biCompression: BI_RGB.0,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [Default::default()],
        };

        let mut bits_ptr: *mut c_void = std::ptr::null_mut();
        // SAFETY: `mem_dc` is valid and `bmi` describes a top-down 24-bit BI_RGB DIB.
        let hbitmap = unsafe {
            CreateDIBSection(
                Some(mem_dc.raw()),
                &bmi,
                DIB_RGB_COLORS,
                &mut bits_ptr,
                None,
                0,
            )
        }
        .map_err(|e| S2Error::Adapter(format!("CreateDIBSection({dst_w}x{dst_h}) failed: {e}")))?;
        let dib_bmp = OwnedBitmap(hbitmap);
        if bits_ptr.is_null() {
            return Err(S2Error::Adapter(format!(
                "CreateDIBSection({dst_w}x{dst_h}) returned null pixel buffer"
            )));
        }

        let selected = SelectedGdiObject::select(mem_dc.raw(), dib_bmp.raw().into())?;
        // SAFETY: `mem_dc` is valid; `COLORONCOLOR` provides fast single-pass downscaling for live streams.
        unsafe {
            let _ = SetStretchBltMode(mem_dc.raw(), COLORONCOLOR);
        }

        let stride = dib24_row_stride(dst_w);
        let total_dib_bytes = stride
            .checked_mul(dst_h as usize)
            .ok_or_else(|| S2Error::Adapter("DIB buffer size overflow".into()))?;

        Ok(Self {
            target: target.clone(),
            _selected: selected,
            _dib_bmp: dib_bmp,
            mem_dc,
            screen_dc,
            bits_ptr: bits_ptr.cast::<u8>(),
            total_dib_bytes,
        })
    }

    fn capture(&mut self) -> Result<RawDisplayImage, S2Error> {
        let t = &self.target;
        if t.dst_w == t.rc_w && t.dst_h == t.rc_h {
            // SAFETY: `mem_dc` has `_dib_bmp` selected; `screen_dc` covers virtual screen coordinates.
            unsafe {
                BitBlt(
                    self.mem_dc.raw(),
                    0,
                    0,
                    t.dst_w as i32,
                    t.dst_h as i32,
                    Some(self.screen_dc.raw()),
                    t.rc_left,
                    t.rc_top,
                    SRCCOPY,
                )
            }
            .map_err(|e| {
                S2Error::Adapter(format!(
                    "hot GDI BitBlt({}x{}) failed for `{}`: {e}",
                    t.dst_w, t.dst_h, t.monitor_id
                ))
            })?;
        } else {
            // SAFETY: `mem_dc` has `_dib_bmp` selected and `COLORONCOLOR` stretch mode configured.
            let ok = unsafe {
                StretchBlt(
                    self.mem_dc.raw(),
                    0,
                    0,
                    t.dst_w as i32,
                    t.dst_h as i32,
                    Some(self.screen_dc.raw()),
                    t.rc_left,
                    t.rc_top,
                    t.rc_w as i32,
                    t.rc_h as i32,
                    SRCCOPY,
                )
            };
            if !ok.as_bool() {
                return Err(S2Error::Adapter(format!(
                    "hot GDI StretchBlt({}x{} -> {}x{}) failed for `{}`",
                    t.rc_w, t.rc_h, t.dst_w, t.dst_h, t.monitor_id
                )));
            }
        }

        // SAFETY: Flushes queued GDI operations before reading the DIB pixel buffer.
        unsafe {
            let _ = GdiFlush();
        }

        // SAFETY: `bits_ptr` points to `total_dib_bytes` owned by `self._dib_bmp`, alive for `&self`.
        let dib_slice = unsafe { std::slice::from_raw_parts(self.bits_ptr, self.total_dib_bytes) };
        let rgb = bgr24_dib_to_rgb24(dib_slice, t.dst_w, t.dst_h);

        Ok(RawDisplayImage {
            monitor_id: t.monitor_id.clone(),
            width: t.dst_w,
            height: t.dst_h,
            native_width: t.native_w,
            native_height: t.native_h,
            rgb,
        })
    }
}

enum CapturePipeline {
    Uninitialized,
    Dxgi(Box<DxgiGpuPipeline>),
    HotGdi(HotGdiPipeline),
}

/// Persistent Windows display capture session implementing [`DisplayCaptureSession`].
///
/// Lazily initializes COM/D3D11/DXGI or hot-GDI resources on the first `capture_next()` call
/// inside the dedicated capture worker thread, keeping COM/GDI affinity strictly single-threaded.
pub struct WindowsDisplaySession {
    monitor_key: Option<String>,
    validated_width: Option<u32>,
    target: CachedMonitorTarget,
    pipeline: CapturePipeline,
    has_captured_first: bool,
    _timer_guard: TimerPeriodGuard,
}

// SAFETY: `WindowsDisplaySession` is constructed in `CapturePipeline::Uninitialized` (plain Rust
// config + `TimerPeriodGuard`, zero COM/D3D11/DXGI/GDI handles) and moved once to the single
// owning capture worker thread (`DisplayCaptureHub`). All GPU/GDI handles are lazily created,
// exclusively accessed via `&mut self`, and dropped on that owning thread (`!Sync`).
unsafe impl Send for WindowsDisplaySession {}

impl WindowsDisplaySession {
    fn ensure_initialized(&mut self) -> Result<(), S2Error> {
        if !matches!(self.pipeline, CapturePipeline::Uninitialized) {
            return Ok(());
        }
        match DxgiGpuPipeline::open(&self.target, self.validated_width) {
            Ok(dxgi) => {
                self.pipeline = CapturePipeline::Dxgi(Box::new(dxgi));
                Ok(())
            }
            Err(_) => {
                let gdi = HotGdiPipeline::open(&self.target)?;
                self.pipeline = CapturePipeline::HotGdi(gdi);
                Ok(())
            }
        }
    }

    fn capture_initial_fallback_frame(&self) -> Result<RawDisplayImage, S2Error> {
        let mut gdi = HotGdiPipeline::open(&self.target)?;
        gdi.capture()
    }

    fn recover_after_dxgi_loss(&mut self) -> Result<Option<RawDisplayImage>, S2Error> {
        // Release the stale DXGI duplication BEFORE re-creating a new one.
        self.pipeline = CapturePipeline::Uninitialized;

        // Re-enumerate monitor geometry ONCE after resolution/DPI/HDR/hot-plug/UAC change.
        self.target = resolve_cached_monitor(self.monitor_key.as_deref(), self.validated_width)?;

        match DxgiGpuPipeline::open(&self.target, self.validated_width) {
            Ok(mut new_dxgi) => {
                let attempt =
                    new_dxgi.acquire_and_scale(33, self.validated_width, &self.target.monitor_id);
                match attempt {
                    Ok(img) => {
                        self.pipeline = CapturePipeline::Dxgi(Box::new(new_dxgi));
                        self.has_captured_first = true;
                        Ok(Some(img))
                    }
                    Err(DxgiFrameError::Timeout) => {
                        self.pipeline = CapturePipeline::Dxgi(Box::new(new_dxgi));
                        if self.has_captured_first {
                            Ok(None)
                        } else {
                            let img = self.capture_initial_fallback_frame()?;
                            self.has_captured_first = true;
                            Ok(Some(img))
                        }
                    }
                    Err(DxgiFrameError::AccessLost | DxgiFrameError::Fatal) => {
                        drop(new_dxgi);
                        let mut gdi = HotGdiPipeline::open(&self.target)?;
                        let img = gdi.capture()?;
                        self.pipeline = CapturePipeline::HotGdi(gdi);
                        self.has_captured_first = true;
                        Ok(Some(img))
                    }
                }
            }
            Err(_) => {
                let mut gdi = HotGdiPipeline::open(&self.target)?;
                let img = gdi.capture()?;
                self.pipeline = CapturePipeline::HotGdi(gdi);
                self.has_captured_first = true;
                Ok(Some(img))
            }
        }
    }

    #[cfg(test)]
    fn backend_label(&self) -> &'static str {
        match self.pipeline {
            CapturePipeline::Uninitialized => "uninitialized",
            CapturePipeline::Dxgi(_) => "dxgi-gpu-video-processor",
            CapturePipeline::HotGdi(_) => "hot-gdi-fallback",
        }
    }

    #[cfg(test)]
    fn gpu_frames_captured(&self) -> usize {
        match &self.pipeline {
            CapturePipeline::Dxgi(dxgi) => dxgi.gpu_frames,
            _ => 0,
        }
    }
}

impl DisplayCaptureSession for WindowsDisplaySession {
    fn capture_next(&mut self) -> Result<Option<RawDisplayImage>, S2Error> {
        self.ensure_initialized()?;

        match &mut self.pipeline {
            CapturePipeline::Uninitialized => unreachable!("ensure_initialized populated pipeline"),
            CapturePipeline::HotGdi(gdi) => {
                let img = gdi.capture()?;
                self.has_captured_first = true;
                Ok(Some(img))
            }
            CapturePipeline::Dxgi(dxgi) => {
                let monitor_id = self.target.monitor_id.clone();
                match dxgi.acquire_and_scale(0, self.validated_width, &monitor_id) {
                    Ok(img) => {
                        self.has_captured_first = true;
                        Ok(Some(img))
                    }
                    Err(DxgiFrameError::Timeout) => {
                        if self.has_captured_first {
                            return Ok(None);
                        }
                        // First frame on a completely static desktop: try ONE 33 ms wait, then
                        // seed with a single HotGDI grab so subscribers never see a blank screen.
                        match dxgi.acquire_and_scale(33, self.validated_width, &monitor_id) {
                            Ok(img) => {
                                self.has_captured_first = true;
                                Ok(Some(img))
                            }
                            Err(DxgiFrameError::Timeout) => {
                                let img = self.capture_initial_fallback_frame()?;
                                self.has_captured_first = true;
                                Ok(Some(img))
                            }
                            Err(DxgiFrameError::AccessLost | DxgiFrameError::Fatal) => {
                                self.recover_after_dxgi_loss()
                            }
                        }
                    }
                    Err(DxgiFrameError::AccessLost | DxgiFrameError::Fatal) => {
                        self.recover_after_dxgi_loss()
                    }
                }
            }
        }
    }
}

/// Opens a persistent high-FPS Windows display capture session backed by DXGI Desktop Duplication
/// + GPU `VideoProcessorBlt` scaling (with automatic hot-GDI fallback).
pub fn open_display_session(
    monitor_key: Option<&str>,
    opts: DisplayCaptureOptions,
) -> Result<Box<dyn DisplayCaptureSession>, S2Error> {
    let validated_width =
        match opts.width {
            Some(w) => Some(DisplayCaptureOptions::validate_width(w).map_err(|message| {
                S2Error::Parse {
                    message,
                    hint: "Specify width between 32 and 3840 pixels (e.g. `width=320`).".into(),
                }
            })?),
            None => None,
        };

    let target = resolve_cached_monitor(monitor_key, validated_width)?;
    let timer_guard = TimerPeriodGuard::acquire_1ms();

    Ok(Box::new(WindowsDisplaySession {
        monitor_key: monitor_key.map(str::to_owned),
        validated_width,
        target,
        pipeline: CapturePipeline::Uninitialized,
        has_captured_first: false,
        _timer_guard: timer_guard,
    }))
}

// ============================================================================
// Native Windows Imaging Component (WIC) PNG & JPEG Encoding (Hot Thread-Local)
// ============================================================================

/// Thread-local cached COM + `IWICImagingFactory` state.
///
/// Reuses one `IWICImagingFactory` across every WIC encode on the calling thread and calls
/// `CoUninitialize` ONLY on thread exit after dropping `factory`.
struct WicThreadState {
    factory: Option<IWICImagingFactory>,
    co_uninit: bool,
}

impl WicThreadState {
    fn init() -> Option<Self> {
        // SAFETY: Standard per-thread COM initialization with `COINIT_MULTITHREADED`.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let co_uninit = if hr == S_OK || hr == S_FALSE {
            true
        } else if hr == RPC_E_CHANGED_MODE {
            false
        } else {
            return None;
        };

        // SAFETY: COM is initialized on this thread.
        let factory: IWICImagingFactory =
            match unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
            {
                Ok(f) => f,
                Err(_) => {
                    if co_uninit {
                        // SAFETY: Balances the successful `CoInitializeEx` on creation failure.
                        unsafe {
                            CoUninitialize();
                        }
                    }
                    return None;
                }
            };

        Some(Self {
            factory: Some(factory),
            co_uninit,
        })
    }

    fn factory(&self) -> Option<&IWICImagingFactory> {
        self.factory.as_ref()
    }
}

impl Drop for WicThreadState {
    fn drop(&mut self) {
        // Drop the COM factory BEFORE calling `CoUninitialize()`.
        self.factory = None;
        if self.co_uninit {
            // SAFETY: Paired 1:1 with a successful `CoInitializeEx` on this thread;
            // `self.factory` has already been released.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

thread_local! {
    static WIC_THREAD_STATE: Option<WicThreadState> = WicThreadState::init();
}

/// RAII guard for COM apartment initialization on the calling thread (test helper).
#[cfg(test)]
struct CoUninitGuard {
    should_uninit: bool,
}

#[cfg(test)]
impl CoUninitGuard {
    fn init_multithreaded() -> Option<Self> {
        // SAFETY: Standard per-thread COM initialization with `COINIT_MULTITHREADED`.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == S_OK || hr == S_FALSE {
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

#[cfg(test)]
impl Drop for CoUninitGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: Paired 1:1 with a successful `CoInitializeEx` on the same thread.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// Converts tightly packed RGB24 pixels into tightly packed BGR24 pixels (`R <-> B` swap).
pub(crate) fn rgb24_to_bgr24(rgb: &[u8]) -> Vec<u8> {
    let mut bgr = Vec::with_capacity(rgb.len());
    for px in rgb.as_chunks::<3>().0 {
        bgr.push(px[2]); // B
        bgr.push(px[1]); // G
        bgr.push(px[0]); // R
    }
    bgr
}

/// Encodes a [`RawDisplayImage`] into PNG (`windows/wic-png`) or JPEG (`windows/wic-jpeg`)
/// using a hot thread-local Windows Imaging Component (WIC) `IWICImagingFactory`.
///
/// Returns `None` on any COM/WIC error so `s2_engine::encode_display_with_ladder` falls back
/// cleanly to `rust/deflate-png` with zero panics.
pub fn encode_with_wic(
    img: &RawDisplayImage,
    opts: DisplayCaptureOptions,
    prefer_jpeg: bool,
) -> Option<EncodedDisplayImage> {
    if img.width == 0 || img.height == 0 {
        return None;
    }
    let expected_rgb_len = (img.width as usize)
        .checked_mul(img.height as usize)?
        .checked_mul(3)?;
    if img.rgb.len() < expected_rgb_len {
        return None;
    }

    WIC_THREAD_STATE
        .try_with(|state| {
            let factory = state.as_ref()?.factory()?;
            encode_with_wic_inner(
                factory,
                img,
                &img.rgb[..expected_rgb_len],
                opts,
                prefer_jpeg,
            )
        })
        .ok()
        .flatten()
}

fn encode_with_wic_inner(
    factory: &IWICImagingFactory,
    img: &RawDisplayImage,
    rgb: &[u8],
    opts: DisplayCaptureOptions,
    prefer_jpeg: bool,
) -> Option<EncodedDisplayImage> {
    // SAFETY: `HGLOBAL::default()` allocates a fresh auto-freed in-memory global handle.
    let stream: IStream = unsafe { CreateStreamOnHGlobal(HGLOBAL::default(), true) }.ok()?;

    let (container_guid, mime, encoder_name) = if prefer_jpeg {
        (GUID_ContainerFormatJpeg, "image/jpeg", "windows/wic-jpeg")
    } else {
        (GUID_ContainerFormatPng, "image/png", "windows/wic-png")
    };

    // SAFETY: `factory` is a valid `IWICImagingFactory`; `null()` accepts any preferred vendor.
    let encoder: IWICBitmapEncoder =
        unsafe { factory.CreateEncoder(&container_guid, std::ptr::null()) }.ok()?;

    // SAFETY: `stream` is a valid empty in-memory `IStream`.
    unsafe { encoder.Initialize(&stream, WICBitmapEncoderNoCache) }.ok()?;

    let mut frame_opt: Option<IWICBitmapFrameEncode> = None;
    let mut props_opt: Option<IPropertyBag2> = None;
    // SAFETY: Out-parameters are initialized to `None` and populated by `CreateNewFrame`.
    unsafe { encoder.CreateNewFrame(&mut frame_opt, &mut props_opt) }.ok()?;
    let frame = frame_opt?;

    if prefer_jpeg && let Some(ref bag) = props_opt {
        let mut prop_name = to_wide("ImageQuality");
        let prop = PROPBAG2 {
            pstrName: PWSTR(prop_name.as_mut_ptr()),
            ..Default::default()
        };
        let quality = VARIANT::from(0.80_f32);
        // SAFETY: `prop_name` stays alive across `bag.Write`; `prop` and `quality` are valid
        // single-element pointers matching `cproperties = 1`. Best-effort hint only.
        let _ = unsafe { bag.Write(1, &prop, &quality) };
    }

    // SAFETY: `frame` is newly created; `props_opt.as_ref()` is optional per WIC contract.
    unsafe { frame.Initialize(props_opt.as_ref()) }.ok()?;
    // SAFETY: `img.width > 0` and `img.height > 0` verified by caller.
    unsafe { frame.SetSize(img.width, img.height) }.ok()?;

    let (stride, pixels): (u32, Cow<'_, [u8]>) = match opts.mode {
        DisplayColorMode::Gray => {
            let gray = rgb_to_gray(rgb);
            let mut pixel_format = GUID_WICPixelFormat8bppGray;
            // SAFETY: `SetPixelFormat` negotiates and returns the closest encoder-supported format.
            unsafe { frame.SetPixelFormat(&mut pixel_format) }.ok()?;

            if pixel_format == GUID_WICPixelFormat8bppGray {
                (img.width, Cow::Owned(gray))
            } else if pixel_format == GUID_WICPixelFormat24bppBGR
                || pixel_format == GUID_WICPixelFormat24bppRGB
            {
                let mut expanded = Vec::with_capacity(gray.len().checked_mul(3)?);
                for g in gray {
                    expanded.push(g);
                    expanded.push(g);
                    expanded.push(g);
                }
                (img.width.checked_mul(3)?, Cow::Owned(expanded))
            } else {
                return None;
            }
        }
        DisplayColorMode::Rgb => {
            let mut pixel_format = GUID_WICPixelFormat24bppRGB;
            // SAFETY: `SetPixelFormat` writes back the format the encoder actually accepted
            // (WIC PNG/JPEG commonly negotiate `24bppRGB` -> `24bppBGR`).
            unsafe { frame.SetPixelFormat(&mut pixel_format) }.ok()?;

            if pixel_format == GUID_WICPixelFormat24bppRGB {
                (img.width.checked_mul(3)?, Cow::Borrowed(rgb))
            } else if pixel_format == GUID_WICPixelFormat24bppBGR {
                (img.width.checked_mul(3)?, Cow::Owned(rgb24_to_bgr24(rgb)))
            } else if pixel_format == GUID_WICPixelFormat32bppBGR
                || pixel_format == GUID_WICPixelFormat32bppBGRA
            {
                let px_count = (img.width as usize).checked_mul(img.height as usize)?;
                let mut bgra = Vec::with_capacity(px_count.checked_mul(4)?);
                for px in rgb.as_chunks::<3>().0 {
                    bgra.push(px[2]);
                    bgra.push(px[1]);
                    bgra.push(px[0]);
                    bgra.push(255);
                }
                (img.width.checked_mul(4)?, Cow::Owned(bgra))
            } else {
                return None;
            }
        }
    };

    let required_bytes = (stride as usize).checked_mul(img.height as usize)?;
    if pixels.len() < required_bytes {
        return None;
    }

    // SAFETY: `pixels` contains at least `stride * img.height` bytes in the negotiated pixel format.
    unsafe { frame.WritePixels(img.height, stride, &pixels[..required_bytes]) }.ok()?;
    // SAFETY: Finalizes the encoded image frame, container, and backing in-memory stream.
    unsafe { frame.Commit() }.ok()?;
    unsafe { encoder.Commit() }.ok()?;
    unsafe { stream.Commit(STGC_DEFAULT) }.ok()?;

    let mut stat = STATSTG::default();
    // SAFETY: `STATFLAG_NONAME` avoids allocating a `pwcsName` COM string.
    unsafe { stream.Stat(&mut stat, STATFLAG_NONAME) }.ok()?;
    let total_len = usize::try_from(stat.cbSize).ok()?;
    if total_len == 0 {
        return None;
    }

    // SAFETY: Rewinds the in-memory stream cursor back to byte offset 0 before reading.
    unsafe { stream.Seek(0, STREAM_SEEK_SET, None) }.ok()?;

    let mut bytes = vec![0u8; total_len];
    let mut read_total = 0usize;
    while read_total < total_len {
        let remaining = total_len - read_total;
        let chunk_len = u32::try_from(remaining).unwrap_or(u32::MAX);
        let mut bytes_read = 0u32;
        // SAFETY: `bytes[read_total..]` has at least `chunk_len` writable bytes.
        let hr = unsafe {
            stream.Read(
                bytes[read_total..].as_mut_ptr().cast::<c_void>(),
                chunk_len,
                Some(&mut bytes_read),
            )
        };
        if hr.is_err() {
            return None;
        }
        if bytes_read == 0 {
            break;
        }
        read_total += bytes_read as usize;
    }

    if read_total == 0 {
        return None;
    }
    bytes.truncate(read_total);

    Some(EncodedDisplayImage {
        mime: mime.to_owned(),
        encoder: encoder_name.to_owned(),
        bytes,
    })
}

/// Decodes a local image file (`.jpg`, `.jpeg`, `.png`, `.bmp`, `.webp`, `.gif`, `.tif`, etc.)
/// into tightly packed 24-bit RGB [`RawDisplayImage`] using the hot thread-local WIC
/// `IWICImagingFactory` with zero external crates.
pub fn decode_image_file_with_wic(path: &str) -> Result<RawDisplayImage, S2Error> {
    let normalized = s2_engine::pipeline::normalize_file_path(path);
    if normalized.is_empty() {
        return Err(S2Error::Adapter(
            "cannot decode empty image file path with WIC".into(),
        ));
    }

    WIC_THREAD_STATE
        .try_with(|state| {
            let factory = state
                .as_ref()
                .and_then(WicThreadState::factory)
                .ok_or_else(|| {
                    S2Error::Adapter(
                        "failed to initialize Windows Imaging Component (WIC) factory".into(),
                    )
                })?;
            decode_image_file_with_wic_inner(factory, &normalized)
        })
        .map_err(|e| S2Error::Adapter(format!("WIC thread-local state unavailable: {e}")))?
}

fn decode_image_file_with_wic_inner(
    factory: &IWICImagingFactory,
    path: &str,
) -> Result<RawDisplayImage, S2Error> {
    let wide_path = to_wide(path);

    // SAFETY: `factory` is a valid `IWICImagingFactory`; `wide_path` is NUL-terminated UTF-16.
    let decoder: IWICBitmapDecoder = unsafe {
        factory.CreateDecoderFromFilename(
            PCWSTR(wide_path.as_ptr()),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )
    }
    .map_err(|e| {
        S2Error::Adapter(format!(
            "WIC CreateDecoderFromFilename(`{path}`) failed: {e}"
        ))
    })?;

    // SAFETY: `decoder` succeeded and exposes at least frame 0 for all valid image containers.
    let frame = unsafe { decoder.GetFrame(0) }
        .map_err(|e| S2Error::Adapter(format!("WIC GetFrame(0) for `{path}` failed: {e}")))?;

    let mut w = 0u32;
    let mut h = 0u32;
    // SAFETY: `w` and `h` are valid writable out-parameters.
    unsafe { frame.GetSize(&mut w, &mut h) }
        .map_err(|e| S2Error::Adapter(format!("WIC GetSize for `{path}` failed: {e}")))?;

    if w == 0 || h == 0 {
        return Err(S2Error::Adapter(format!(
            "WIC decoded empty image dimensions ({w}x{h}) for `{path}`"
        )));
    }

    let stride = w.checked_mul(3).ok_or_else(|| {
        S2Error::Adapter(format!("WIC row stride overflow for `{path}` ({w}x{h})"))
    })?;
    let total_bytes = (stride as usize).checked_mul(h as usize).ok_or_else(|| {
        S2Error::Adapter(format!("WIC pixel buffer overflow for `{path}` ({w}x{h})"))
    })?;

    // SAFETY: `factory` is valid; creates an `IWICFormatConverter` to convert any decoded pixel
    // format (indexed, BGRA, grayscale, CMYK, etc.) into tightly packed 24-bit RGB.
    let converter: IWICFormatConverter = unsafe { factory.CreateFormatConverter() }
        .map_err(|e| S2Error::Adapter(format!("WIC CreateFormatConverter failed: {e}")))?;

    // SAFETY: `frame` is a valid `IWICBitmapSource` and `GUID_WICPixelFormat24bppRGB` is a built-in
    // WIC pixel format.
    unsafe {
        converter.Initialize(
            &frame,
            &GUID_WICPixelFormat24bppRGB,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeMedianCut,
        )
    }
    .map_err(|e| {
        S2Error::Adapter(format!(
            "WIC format conversion to RGB24 failed for `{path}`: {e}"
        ))
    })?;

    let mut rgb = vec![0u8; total_bytes];
    // SAFETY: `rgb` has length `stride * h`, matching the full unclipped image rect (`null()`).
    unsafe { converter.CopyPixels(std::ptr::null(), stride, &mut rgb) }
        .map_err(|e| S2Error::Adapter(format!("WIC CopyPixels failed for `{path}`: {e}")))?;

    let monitor_id = std::path::Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(path)
        .to_owned();

    Ok(RawDisplayImage {
        monitor_id,
        width: w,
        height: h,
        native_width: w,
        native_height: h,
        rgb,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dib24_stride_rounds_up_to_4_byte_boundary() {
        // 1px * 3 = 3 -> padded to 4
        assert_eq!(dib24_row_stride(1), 4);
        // 2px * 3 = 6 -> padded to 8
        assert_eq!(dib24_row_stride(2), 8);
        // 3px * 3 = 9 -> padded to 12
        assert_eq!(dib24_row_stride(3), 12);
        // 4px * 3 = 12 -> already 4-byte aligned
        assert_eq!(dib24_row_stride(4), 12);
        // 5px * 3 = 15 -> padded to 16
        assert_eq!(dib24_row_stride(5), 16);
        // 320px * 3 = 960 -> already 4-byte aligned
        assert_eq!(dib24_row_stride(320), 960);
        // 321px * 3 = 963 -> padded to 964
        assert_eq!(dib24_row_stride(321), 964);
    }

    #[test]
    fn bgr24_dib_to_rgb24_handles_padding_and_channel_swap() {
        // 3x2 image: each row is 9 bytes + 3 padding bytes = 12-byte stride.
        // Row 0: (R=10, G=20, B=30), (R=40, G=50, B=60), (R=70, G=80, B=90)
        // Row 1: (R=255, G=0, B=128), (R=1, G=2, B=3), (R=200, G=210, B=220)
        let dib: Vec<u8> = vec![
            // Row 0 in BGR + 3 padding sentinel bytes (0xEE)
            30, 20, 10, 60, 50, 40, 90, 80, 70, 0xEE, 0xEE, 0xEE,
            // Row 1 in BGR + 3 padding sentinel bytes (0xDD)
            128, 0, 255, 3, 2, 1, 220, 210, 200, 0xDD, 0xDD, 0xDD,
        ];
        let rgb = bgr24_dib_to_rgb24(&dib, 3, 2);
        assert_eq!(
            rgb,
            vec![
                10, 20, 30, 40, 50, 60, 70, 80, 90, // Row 0
                255, 0, 128, 1, 2, 3, 200, 210, 220, // Row 1
            ]
        );
    }

    #[test]
    fn bgr24_dib_to_rgb24_1px_wide_strips_1_byte_padding() {
        // 1x2 image: each row is 3 bytes + 1 padding byte = 4-byte stride.
        let dib = vec![0x33, 0x22, 0x11, 0xFF, 0xCC, 0xBB, 0xAA, 0xFF];
        let rgb = bgr24_dib_to_rgb24(&dib, 1, 2);
        assert_eq!(rgb, vec![0x11, 0x22, 0x33, 0xAA, 0xBB, 0xCC]);
    }

    #[test]
    fn compute_capture_dims_preserves_aspect_and_never_upscales() {
        assert_eq!(compute_capture_dims(1920, 1080, Some(320)), (320, 180));
        assert_eq!(compute_capture_dims(2560, 1440, Some(640)), (640, 360));
        assert_eq!(compute_capture_dims(1920, 1080, None), (1920, 1080));
        // Requested width >= src_w does not upscale
        assert_eq!(compute_capture_dims(800, 600, Some(1200)), (800, 600));
        assert_eq!(compute_capture_dims(800, 600, Some(800)), (800, 600));
    }

    #[test]
    fn compute_display_scale_rounds_and_clamps() {
        assert_eq!(compute_display_scale(1920, 1920), 1.0);
        assert_eq!(compute_display_scale(1920, 1536), 1.25);
        assert_eq!(compute_display_scale(3840, 2560), 1.5);
        assert_eq!(compute_display_scale(3840, 1920), 2.0);
        // Never drops below 1.0
        assert_eq!(compute_display_scale(1280, 1920), 1.0);
        assert_eq!(compute_display_scale(0, 1920), 1.0);
    }

    #[test]
    fn finalize_monitors_sorts_deterministically_and_resolves_keys() {
        let raw = vec![
            RawMonitorInfo {
                native_id: "\\\\.\\DISPLAY3".into(),
                friendly_name: Some("Side Monitor".into()),
                phys_width: 2560,
                phys_height: 1440,
                x: 1920,
                y: 0,
                rc_w: 2560,
                rc_h: 1440,
                refresh_hz: 60,
                primary: false,
            },
            RawMonitorInfo {
                native_id: "\\\\.\\DISPLAY2".into(),
                friendly_name: None,
                phys_width: 1920,
                phys_height: 1080,
                x: -1920,
                y: 0,
                rc_w: 1920,
                rc_h: 1080,
                refresh_hz: 75,
                primary: false,
            },
            RawMonitorInfo {
                native_id: "\\\\.\\DISPLAY1".into(),
                friendly_name: Some("Primary OLED".into()),
                phys_width: 3840,
                phys_height: 2160,
                x: 0,
                y: 0,
                rc_w: 2560,
                rc_h: 1440,
                refresh_hz: 144,
                primary: true,
            },
        ];

        let monitors = finalize_monitors(raw);
        assert_eq!(monitors.len(), 3);
        // Primary first, then (-1920, 0), then (1920, 0)
        assert_eq!(monitors[0].record.id, "mon-1");
        assert!(monitors[0].record.primary);
        assert_eq!(monitors[0].record.scale, 1.5);
        assert_eq!(monitors[0].record.name, "Primary OLED");

        assert_eq!(monitors[1].record.id, "mon-2");
        assert_eq!(monitors[1].record.x, -1920);
        assert_eq!(monitors[1].record.name, "Display 2");

        assert_eq!(monitors[2].record.id, "mon-3");
        assert_eq!(monitors[2].record.x, 1920);

        // Resolution by None, "primary", id, native_id, and name (case-insensitive)
        assert_eq!(
            resolve_target_monitor(&monitors, None).unwrap().record.id,
            "mon-1"
        );
        assert_eq!(
            resolve_target_monitor(&monitors, Some("PRIMARY"))
                .unwrap()
                .record
                .id,
            "mon-1"
        );
        assert_eq!(
            resolve_target_monitor(&monitors, Some("MON-3"))
                .unwrap()
                .record
                .id,
            "mon-3"
        );
        assert_eq!(
            resolve_target_monitor(&monitors, Some("\\\\.\\display2"))
                .unwrap()
                .record
                .id,
            "mon-2"
        );
        assert_eq!(
            resolve_target_monitor(&monitors, Some("side monitor"))
                .unwrap()
                .record
                .id,
            "mon-3"
        );

        // Missing monitor includes available IDs in reason and siblings
        let err = resolve_target_monitor(&monitors, Some("mon-99")).unwrap_err();
        match err {
            S2Error::CapabilityUnavailable {
                reason, siblings, ..
            } => {
                assert!(reason.contains("mon-1"));
                assert!(reason.contains("mon-2"));
                assert!(reason.contains("mon-3"));
                assert_eq!(siblings.len(), 3);
            }
            other => panic!("expected S2Error::CapabilityUnavailable, got {other:?}"),
        }

        // Empty monitor list returns CapabilityUnavailable cleanly
        let empty_err = resolve_target_monitor(&[], None).unwrap_err();
        assert!(matches!(empty_err, S2Error::CapabilityUnavailable { .. }));
    }

    #[test]
    fn rgb24_to_bgr24_swaps_red_and_blue_channels() {
        let rgb = vec![255, 0, 16, 10, 20, 30];
        assert_eq!(rgb24_to_bgr24(&rgb), vec![16, 0, 255, 30, 20, 10]);
    }

    #[test]
    fn wic_rejects_empty_or_truncated_images_cleanly() {
        let empty = RawDisplayImage {
            monitor_id: "mon-1".into(),
            width: 0,
            height: 10,
            native_width: 0,
            native_height: 10,
            rgb: Vec::new(),
        };
        assert!(encode_with_wic(&empty, DisplayCaptureOptions::default(), false).is_none());
        assert!(encode_with_wic(&empty, DisplayCaptureOptions::default(), true).is_none());

        let truncated = RawDisplayImage {
            monitor_id: "mon-1".into(),
            width: 4,
            height: 4,
            native_width: 4,
            native_height: 4,
            rgb: vec![0u8; 10],
        };
        assert!(encode_with_wic(&truncated, DisplayCaptureOptions::default(), false).is_none());
    }

    /// Test-only helper: decodes PNG/JPEG bytes via WIC into tightly packed 24-bit RGB
    /// (`GUID_WICPixelFormat24bppRGB`) so tests can verify exact decoded channels.
    fn decode_image_bytes_to_rgb24_with_wic(encoded: &[u8]) -> (u32, u32, Vec<u8>) {
        use windows::Win32::Graphics::Imaging::{
            IWICBitmapDecoder, IWICFormatConverter, WICBitmapDitherTypeNone,
            WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnLoad,
        };

        let _com = CoUninitGuard::init_multithreaded().expect("COM init for WIC decode");

        // Inner block guarantees COM interfaces release before `_com` drops.
        let result = (|| -> windows::core::Result<(u32, u32, Vec<u8>)> {
            let factory: IWICImagingFactory =
                unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? };
            let stream: IStream = unsafe { CreateStreamOnHGlobal(HGLOBAL::default(), true)? };
            let mut written = 0u32;
            unsafe {
                stream
                    .Write(
                        encoded.as_ptr().cast::<c_void>(),
                        encoded.len() as u32,
                        Some(&mut written),
                    )
                    .ok()?;
                stream.Seek(0, STREAM_SEEK_SET, None)?;
            }
            assert_eq!(written as usize, encoded.len());

            let decoder: IWICBitmapDecoder = unsafe {
                factory.CreateDecoderFromStream(
                    &stream,
                    std::ptr::null(),
                    WICDecodeMetadataCacheOnLoad,
                )?
            };
            let frame = unsafe { decoder.GetFrame(0)? };
            let mut w = 0u32;
            let mut h = 0u32;
            unsafe { frame.GetSize(&mut w, &mut h)? };

            let converter: IWICFormatConverter = unsafe { factory.CreateFormatConverter()? };
            unsafe {
                converter.Initialize(
                    &frame,
                    &GUID_WICPixelFormat24bppRGB,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )?;
            }

            let stride = w * 3;
            let mut rgb = vec![0u8; (stride as usize) * (h as usize)];
            unsafe { converter.CopyPixels(std::ptr::null(), stride, &mut rgb)? };
            Ok((w, h, rgb))
        })();

        result.expect("WIC decode to RGB24")
    }

    #[test]
    fn live_wic_encodes_valid_png_and_jpeg_rgb_and_gray() {
        const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

        let rgb_opts = DisplayCaptureOptions {
            width: Some(256),
            mode: DisplayColorMode::Rgb,
            ..DisplayCaptureOptions::default()
        };
        let img =
            capture_display_screenshot(None, rgb_opts).expect("capture 256px live desktop preview");
        let raw_bytes = img.rgb.len();
        assert_eq!(raw_bytes, (img.width as usize) * (img.height as usize) * 3);

        // 1. WIC PNG (RGB)
        let wic_png =
            encode_with_wic(&img, rgb_opts, false).expect("WIC PNG encode on live preview");
        assert_eq!(wic_png.mime, "image/png");
        assert_eq!(wic_png.encoder, "windows/wic-png");
        assert!(wic_png.bytes.len() > 8);
        assert_eq!(&wic_png.bytes[..8], &PNG_SIG);
        // Compression depends on the actual desktop. A flat desktop can encode
        // smaller as PNG, and a noisy one can exceed the uncompressed byte count.
        let (w, h, decoded) = decode_image_bytes_to_rgb24_with_wic(&wic_png.bytes);
        assert_eq!((w, h), (img.width, img.height));
        assert!(decoded == img.rgb, "lossless desktop pixels changed");

        // 2. WIC JPEG (RGB)
        let wic_jpeg =
            encode_with_wic(&img, rgb_opts, true).expect("WIC JPEG encode on live preview");
        assert_eq!(wic_jpeg.mime, "image/jpeg");
        assert_eq!(wic_jpeg.encoder, "windows/wic-jpeg");
        assert!(wic_jpeg.bytes.len() > 5);
        assert_eq!(&wic_jpeg.bytes[..3], &[0xFF, 0xD8, 0xFF]);
        assert_eq!(&wic_jpeg.bytes[wic_jpeg.bytes.len() - 2..], &[0xFF, 0xD9]);
        let (w, h, decoded) = decode_image_bytes_to_rgb24_with_wic(&wic_jpeg.bytes);
        assert_eq!((w, h), (img.width, img.height));
        assert_eq!(decoded.len(), raw_bytes);

        eprintln!(
            "[WIC live {}x{}] raw={} B | wic-png={} B | wic-jpeg={} B",
            img.width,
            img.height,
            raw_bytes,
            wic_png.bytes.len(),
            wic_jpeg.bytes.len()
        );

        // 3. Grayscale mode for both PNG and JPEG
        let gray_opts = DisplayCaptureOptions {
            width: Some(256),
            mode: DisplayColorMode::Gray,
            ..DisplayCaptureOptions::default()
        };
        let gray_png = encode_with_wic(&img, gray_opts, false).expect("WIC PNG encode (gray)");
        assert_eq!(gray_png.mime, "image/png");
        assert_eq!(gray_png.encoder, "windows/wic-png");
        assert_eq!(&gray_png.bytes[..8], &PNG_SIG);

        let gray_jpeg = encode_with_wic(&img, gray_opts, true).expect("WIC JPEG encode (gray)");
        assert_eq!(gray_jpeg.mime, "image/jpeg");
        assert_eq!(gray_jpeg.encoder, "windows/wic-jpeg");
        assert_eq!(&gray_jpeg.bytes[..3], &[0xFF, 0xD8, 0xFF]);
        assert_eq!(&gray_jpeg.bytes[gray_jpeg.bytes.len() - 2..], &[0xFF, 0xD9]);

        // 4. Synthetic pure-red (255, 0, 0) image must preserve non-inverted RGB channels!
        let red_w = 16u32;
        let red_h = 16u32;
        let mut red_rgb = Vec::with_capacity((red_w * red_h * 3) as usize);
        for _ in 0..(red_w * red_h) {
            red_rgb.extend_from_slice(&[255, 0, 0]);
        }
        let red_img = RawDisplayImage {
            monitor_id: "synthetic-red".into(),
            width: red_w,
            height: red_h,
            native_width: red_w,
            native_height: red_h,
            rgb: red_rgb,
        };
        let red_opts = DisplayCaptureOptions {
            width: None,
            mode: DisplayColorMode::Rgb,
            ..DisplayCaptureOptions::default()
        };

        let red_png = encode_with_wic(&red_img, red_opts, false).expect("WIC PNG pure red");
        assert_eq!(&red_png.bytes[..8], &PNG_SIG);
        let (dec_w, dec_h, dec_rgb) = decode_image_bytes_to_rgb24_with_wic(&red_png.bytes);
        assert_eq!((dec_w, dec_h), (red_w, red_h));
        for px in dec_rgb.as_chunks::<3>().0 {
            assert_eq!(
                px,
                &[255, 0, 0],
                "WIC PNG must preserve pure red (255, 0, 0) without R<->B channel inversion"
            );
        }

        let red_jpeg = encode_with_wic(&red_img, red_opts, true).expect("WIC JPEG pure red");
        assert_eq!(&red_jpeg.bytes[..3], &[0xFF, 0xD8, 0xFF]);
        let (jw, jh, jrgb) = decode_image_bytes_to_rgb24_with_wic(&red_jpeg.bytes);
        assert_eq!((jw, jh), (red_w, red_h));
        for px in jrgb.as_chunks::<3>().0 {
            assert!(
                px[0] > 230 && px[1] < 25 && px[2] < 25,
                "WIC JPEG must preserve red channel without R<->B swap, got {px:?}"
            );
        }
    }

    #[test]
    fn bgra32_pitched_to_rgb24_strips_row_pitch_padding_and_swaps_channels() {
        // 3x2 BGRA32 surface with RowPitch = 16 bytes (3 * 4 = 12 pixel bytes + 4 padding bytes).
        // Row 0: (R=10, G=20, B=30, A=255), (R=40, G=50, B=60, A=128), (R=70, G=80, B=90, A=0)
        // Row 1: (R=255, G=0, B=128, A=255), (R=1, G=2, B=3, A=4), (R=200, G=210, B=220, A=255)
        let bgra = vec![
            // Row 0 (12 bytes BGRA + 4 padding sentinel bytes)
            30, 20, 10, 255, 60, 50, 40, 128, 90, 80, 70, 0, 0xDE, 0xAD, 0xBE, 0xEF,
            // Row 1 (12 bytes BGRA + 4 padding sentinel bytes)
            128, 0, 255, 255, 3, 2, 1, 4, 220, 210, 200, 255, 0xCA, 0xFE, 0xBA, 0xBE,
        ];
        let rgb = bgra32_pitched_to_rgb24(&bgra, 16, 3, 2);
        assert_eq!(
            rgb,
            vec![
                10, 20, 30, 40, 50, 60, 70, 80, 90, // Row 0
                255, 0, 128, 1, 2, 3, 200, 210, 220, // Row 1
            ]
        );

        // Edge cases: pitch smaller than width*4 or truncated buffer return empty cleanly.
        assert!(bgra32_pitched_to_rgb24(&bgra, 8, 3, 2).is_empty());
        assert!(bgra32_pitched_to_rgb24(&bgra[..10], 16, 3, 2).is_empty());
        assert!(bgra32_pitched_to_rgb24(&bgra, 16, 0, 2).is_empty());
    }

    #[test]
    fn live_dxgi_session_captures_fast_and_reuses_hot_wic() {
        use s2_spec::DisplayCompression;
        use std::time::Instant;

        let opts = DisplayCaptureOptions {
            width: Some(256),
            mode: DisplayColorMode::Rgb,
            compression: DisplayCompression::Lossy,
        };
        let validated_width = opts
            .width
            .map(|w| DisplayCaptureOptions::validate_width(w).unwrap());
        let target =
            resolve_cached_monitor(None, validated_width).expect("resolve primary monitor");
        let mut session = WindowsDisplaySession {
            monitor_key: None,
            validated_width,
            target,
            pipeline: CapturePipeline::Uninitialized,
            has_captured_first: false,
            _timer_guard: TimerPeriodGuard::acquire_1ms(),
        };

        // 1. Capture initial frame (must never be None/blank).
        let t_open = Instant::now();
        let initial = session
            .capture_next()
            .expect("initial capture_next")
            .expect("initial frame must be Some(RawDisplayImage)");
        let first_ms = t_open.elapsed().as_secs_f64() * 1000.0;

        assert_eq!(initial.width, 256);
        assert!(initial.height > 0);
        assert_eq!(
            initial.rgb.len(),
            (initial.width as usize) * (initial.height as usize) * 3
        );
        let init_jpeg =
            encode_with_wic(&initial, opts, true).expect("hot WIC JPEG encode on initial frame");
        assert_eq!(init_jpeg.mime, "image/jpeg");
        assert_eq!(init_jpeg.encoder, "windows/wic-jpeg");
        assert!(init_jpeg.bytes.len() > 5);
        assert_eq!(&init_jpeg.bytes[..3], &[0xFF, 0xD8, 0xFF]);

        // 2. Run 30 consecutive iterations of capture_next() + hot WIC encode.
        const ITERS: usize = 30;
        let mut new_frames = 0usize;
        let mut unchanged_hits = 0usize;
        let mut last_jpeg_bytes = init_jpeg.bytes.len();

        let t_loop = Instant::now();
        for _ in 0..ITERS {
            match session.capture_next().expect("steady-state capture_next") {
                Some(img) => {
                    assert_eq!(img.width, 256);
                    assert_eq!(
                        img.rgb.len(),
                        (img.width as usize) * (img.height as usize) * 3
                    );
                    let enc =
                        encode_with_wic(&img, opts, true).expect("hot WIC JPEG encode in loop");
                    assert_eq!(&enc.bytes[..3], &[0xFF, 0xD8, 0xFF]);
                    last_jpeg_bytes = enc.bytes.len();
                    new_frames += 1;
                }
                None => {
                    unchanged_hits += 1;
                }
            }
        }
        let loop_ms = t_loop.elapsed().as_secs_f64() * 1000.0;
        let ms_per_iter = loop_ms / (ITERS as f64);
        let eff_fps = if loop_ms > 0.0 {
            (ITERS as f64) * 1000.0 / loop_ms
        } else {
            f64::INFINITY
        };

        // Also benchmark 30 pure hot-WIC JPEG encodes on the captured 256xH frame.
        let t_wic = Instant::now();
        for _ in 0..ITERS {
            let enc = encode_with_wic(&initial, opts, true).expect("hot WIC JPEG bench");
            assert_eq!(&enc.bytes[..3], &[0xFF, 0xD8, 0xFF]);
        }
        let wic_ms = t_wic.elapsed().as_secs_f64() * 1000.0;

        eprintln!(
            "[WindowsDisplaySession {}] {}x{} | init={:.2} ms | gpu_frames={} | {} iters={:.2} ms ({:.3} ms/iter, {:.1} eff fps) | new={} unchanged={} | hot-WIC JPEG {}x={:.2} ms ({:.3} ms/frame, {} B)",
            session.backend_label(),
            initial.width,
            initial.height,
            first_ms,
            session.gpu_frames_captured(),
            ITERS,
            loop_ms,
            ms_per_iter,
            eff_fps,
            new_frames,
            unchanged_hits,
            ITERS,
            wic_ms,
            wic_ms / (ITERS as f64),
            last_jpeg_bytes,
        );

        assert!(
            loop_ms < 5_000.0,
            "30 capture iterations took unexpectedly long: {loop_ms:.2} ms"
        );
    }

    #[test]
    fn live_wic_decodes_encoded_png_and_jpeg_files() {
        let w = 64u32;
        let h = 48u32;
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                let r = ((x * 255) / (w - 1)) as u8;
                let g = ((y * 255) / (h - 1)) as u8;
                let b = 180u8;
                rgb.extend_from_slice(&[r, g, b]);
            }
        }
        let src = RawDisplayImage {
            monitor_id: "synthetic-gradient".into(),
            width: w,
            height: h,
            native_width: w,
            native_height: h,
            rgb,
        };
        let opts = DisplayCaptureOptions {
            width: None,
            mode: DisplayColorMode::Rgb,
            ..DisplayCaptureOptions::default()
        };

        let encoded_png = encode_with_wic(&src, opts, false).expect("WIC PNG encode");
        let encoded_jpg = encode_with_wic(&src, opts, true).expect("WIC JPEG encode");

        let unique = format!(
            "s2_wic_decode_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let tmp_dir = std::env::temp_dir();
        let png_path = tmp_dir.join(format!("{unique}.png"));
        let jpg_path = tmp_dir.join(format!("{unique}.jpg"));

        std::fs::write(&png_path, &encoded_png.bytes).expect("write temp PNG");
        std::fs::write(&jpg_path, &encoded_jpg.bytes).expect("write temp JPEG");

        let png_res = decode_image_file_with_wic(png_path.to_str().unwrap());
        let jpg_res = decode_image_file_with_wic(jpg_path.to_str().unwrap());

        let _ = std::fs::remove_file(&png_path);
        let _ = std::fs::remove_file(&jpg_path);

        let dec_png = png_res.expect("WIC decode PNG file");
        assert_eq!(dec_png.width, w);
        assert_eq!(dec_png.height, h);
        assert_eq!(dec_png.native_width, w);
        assert_eq!(dec_png.native_height, h);
        assert_eq!(dec_png.rgb.len(), (w * h * 3) as usize);
        assert_eq!(
            dec_png.rgb, src.rgb,
            "lossless PNG roundtrip must match exact RGB"
        );
        assert!(dec_png.monitor_id.ends_with(".png"));

        let dec_jpg = jpg_res.expect("WIC decode JPEG file");
        assert_eq!(dec_jpg.width, w);
        assert_eq!(dec_jpg.height, h);
        assert_eq!(dec_jpg.native_width, w);
        assert_eq!(dec_jpg.native_height, h);
        assert_eq!(dec_jpg.rgb.len(), (w * h * 3) as usize);
        assert!(dec_jpg.rgb.iter().any(|&v| v > 0));
        assert!(dec_jpg.monitor_id.ends_with(".jpg"));
        // Verify corner pixel (bottom-right: R~255, G~255, B~180) without R/B inversion
        let br_idx = (((h - 1) * w + (w - 1)) * 3) as usize;
        assert!(
            dec_jpg.rgb[br_idx] > 220
                && dec_jpg.rgb[br_idx + 1] > 220
                && dec_jpg.rgb[br_idx + 2] > 140,
            "JPEG bottom-right pixel mismatch: {:?}",
            &dec_jpg.rgb[br_idx..br_idx + 3]
        );
    }

    #[test]
    fn detect_virtual_display_drivers_recognizes_wddm_idd_and_ignores_physical_gpus() {
        let adapters = [
            "AMD Radeon RX 7900 XTX",
            "NVIDIA GeForce RTX 4090",
            "Intel(R) UHD Graphics 770",
            "Microsoft Basic Display Adapter",
            "Parsec Virtual Display Adapter",
            "Chrome Remote Desktop Display Driver",
            "IddSampleDriver Device HDR",
            "SudoMaker Virtual Display",
            "DisplayLink USB Device",
            "Virtual Display Driver (WDDM Indirect Display)",
            "parsec virtual display adapter", // case-insensitive duplicate must be deduplicated
            "   ",
        ];

        let detected = detect_virtual_display_drivers(&adapters);
        assert_eq!(
            detected,
            vec![
                "Parsec Virtual Display Adapter",
                "Chrome Remote Desktop Display Driver",
                "IddSampleDriver Device HDR",
                "SudoMaker Virtual Display",
                "DisplayLink USB Device",
                "Virtual Display Driver (WDDM Indirect Display)",
            ]
        );

        let physical_only = [
            "AMD Radeon RX 7900 XTX",
            "NVIDIA GeForce RTX 4090",
            "Intel(R) Arc(TM) A770 Graphics",
        ];
        assert!(detect_virtual_display_drivers(&physical_only).is_empty());
        assert!(detect_virtual_display_drivers(&[]).is_empty());
    }
}
