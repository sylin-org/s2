//! Native Win32 GDI display monitor enumeration, screenshot capture, and WIC image encoding
//! (`system.display.*`).
//!
//! Uses `EnumDisplayMonitors`, `GetMonitorInfoW`, `EnumDisplaySettingsW`, `EnumDisplayDevicesW`,
//! RAII-guarded GDI `GetDC`/`CreateCompatibleDC`/`CreateDIBSection`/`BitBlt`/`StretchBlt`,
//! and Windows Imaging Component (WIC) `IWICImagingFactory` for native PNG/JPEG encoding
//! with localized, invariant-documented `unsafe` blocks and zero handle/COM leaks.

use crate::win32_util::{from_wide_slice, to_wide};
use s2_engine::display::rgb_to_gray;
use s2_engine::{EncodedDisplayImage, RawDisplayImage, S2Error};
use s2_spec::{DisplayCaptureOptions, DisplayColorMode, DisplayMonitorRecord};
use std::borrow::Cow;
use std::ffi::c_void;

use windows::Win32::Foundation::{HGLOBAL, LPARAM, RECT, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DISPLAY_DEVICE_ACTIVE, DISPLAY_DEVICEW, DEVMODEW, DeleteDC, DeleteObject,
    ENUM_CURRENT_SETTINGS, EnumDisplayDevicesW, EnumDisplayMonitors, EnumDisplaySettingsW,
    GdiFlush, GetDC, GetMonitorInfoW, HALFTONE, HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITORINFO,
    MONITORINFOEXW, ReleaseDC, SRCCOPY, SelectObject, SetBrushOrgEx, SetStretchBltMode, StretchBlt,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_ContainerFormatPng,
    GUID_WICPixelFormat8bppGray, GUID_WICPixelFormat24bppBGR, GUID_WICPixelFormat24bppRGB,
    GUID_WICPixelFormat32bppBGR, GUID_WICPixelFormat32bppBGRA, IWICBitmapEncoder,
    IWICBitmapFrameEncode, IWICImagingFactory, WICBitmapEncoderNoCache,
};
use windows::Win32::System::Com::StructuredStorage::{
    CreateStreamOnHGlobal, IPropertyBag2, PROPBAG2,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    IStream, STATFLAG_NONAME, STATSTG, STGC_DEFAULT, STREAM_SEEK_SET,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
use windows::core::{BOOL, PCWSTR, PWSTR};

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
    let ok = unsafe {
        EnumDisplaySettingsW(PCWSTR(wide.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm)
    };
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

/// Enumerates all active Windows display monitors via Win32 GDI.
///
/// Returns an empty `Vec` cleanly in headless / Session-0 contexts with no active displays.
pub fn collect_display_monitors() -> Result<Vec<DisplayMonitorRecord>, S2Error> {
    Ok(enumerate_monitors()
        .into_iter()
        .map(|m| m.record)
        .collect())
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
pub(crate) fn compute_capture_dims(
    src_w: u32,
    src_h: u32,
    requested_w: Option<u32>,
) -> (u32, u32) {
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
                format!("system.display.monitors/{k}.screenshot")
            }
            _ => "system.display.screenshot".into(),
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
                    namespace: format!("system.display.monitors/{k}.screenshot"),
                    host: HOST_LABEL.into(),
                    reason: format!(
                        "display monitor `{k}` not found (available: {}; or `primary`)",
                        available.join(", ")
                    ),
                    siblings: available
                        .into_iter()
                        .map(|id| format!("system.display.monitors/{id}.screenshot"))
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
    let validated_width = match opts.width {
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
// Native Windows Imaging Component (WIC) PNG & JPEG Encoding
// ============================================================================

/// RAII guard for COM apartment initialization on the calling thread.
///
/// Calls `CoUninitialize` on drop ONLY when this guard actually incremented the thread's
/// COM init count (`S_OK` or `S_FALSE`). If COM was already initialized with a different
/// apartment model (`RPC_E_CHANGED_MODE`), proceeds safely without calling `CoUninitialize`.
struct CoUninitGuard {
    should_uninit: bool,
}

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

impl Drop for CoUninitGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: Paired 1:1 with a successful `CoInitializeEx` on the same thread;
            // all COM interfaces are dropped before this guard via `encode_with_wic_inner`.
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
/// using Windows Imaging Component (WIC) in memory.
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

    // Hold `_com` strictly outside `encode_with_wic_inner` so every COM pointer
    // (`IWICBitmapFrameEncode`, `IPropertyBag2`, `IWICBitmapEncoder`, `IStream`,
    // `IWICImagingFactory`) is released BEFORE `CoUninitialize()` runs.
    let _com = CoUninitGuard::init_multithreaded()?;
    encode_with_wic_inner(img, &img.rgb[..expected_rgb_len], opts, prefer_jpeg)
}

fn encode_with_wic_inner(
    img: &RawDisplayImage,
    rgb: &[u8],
    opts: DisplayCaptureOptions,
    prefer_jpeg: bool,
) -> Option<EncodedDisplayImage> {
    // SAFETY: COM is initialized on this thread via `CoUninitGuard`.
    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }.ok()?;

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
        assert_eq!(resolve_target_monitor(&monitors, None).unwrap().record.id, "mon-1");
        assert_eq!(
            resolve_target_monitor(&monitors, Some("PRIMARY")).unwrap().record.id,
            "mon-1"
        );
        assert_eq!(
            resolve_target_monitor(&monitors, Some("MON-3")).unwrap().record.id,
            "mon-3"
        );
        assert_eq!(
            resolve_target_monitor(&monitors, Some("\\\\.\\display2")).unwrap().record.id,
            "mon-2"
        );
        assert_eq!(
            resolve_target_monitor(&monitors, Some("side monitor")).unwrap().record.id,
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
        let img = capture_display_screenshot(None, rgb_opts)
            .expect("capture 256px live desktop preview");
        let raw_bytes = img.rgb.len();
        assert_eq!(raw_bytes, (img.width as usize) * (img.height as usize) * 3);

        // 1. WIC PNG (RGB)
        let wic_png =
            encode_with_wic(&img, rgb_opts, false).expect("WIC PNG encode on live preview");
        assert_eq!(wic_png.mime, "image/png");
        assert_eq!(wic_png.encoder, "windows/wic-png");
        assert!(wic_png.bytes.len() > 8);
        assert_eq!(&wic_png.bytes[..8], &PNG_SIG);
        assert!(
            wic_png.bytes.len() < raw_bytes,
            "expected WIC PNG ({} B) < raw RGB ({raw_bytes} B)",
            wic_png.bytes.len()
        );

        // 2. WIC JPEG (RGB)
        let wic_jpeg =
            encode_with_wic(&img, rgb_opts, true).expect("WIC JPEG encode on live preview");
        assert_eq!(wic_jpeg.mime, "image/jpeg");
        assert_eq!(wic_jpeg.encoder, "windows/wic-jpeg");
        assert!(wic_jpeg.bytes.len() > 5);
        assert_eq!(&wic_jpeg.bytes[..3], &[0xFF, 0xD8, 0xFF]);
        assert_eq!(&wic_jpeg.bytes[wic_jpeg.bytes.len() - 2..], &[0xFF, 0xD9]);
        assert!(
            wic_jpeg.bytes.len() < wic_png.bytes.len(),
            "expected WIC JPEG ({} B) < WIC PNG ({} B)",
            wic_jpeg.bytes.len(),
            wic_png.bytes.len()
        );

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
        let gray_png =
            encode_with_wic(&img, gray_opts, false).expect("WIC PNG encode (gray)");
        assert_eq!(gray_png.mime, "image/png");
        assert_eq!(gray_png.encoder, "windows/wic-png");
        assert_eq!(&gray_png.bytes[..8], &PNG_SIG);

        let gray_jpeg =
            encode_with_wic(&img, gray_opts, true).expect("WIC JPEG encode (gray)");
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
}
