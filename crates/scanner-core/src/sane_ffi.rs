use crate::error::{Result, ScannerError};
use crate::scanner::{
    airscan_slot_alternates, backend_priority, is_valid_device_name, sanitize_device_field,
    ScanJobConfig, ScanProgress, ScannerCapabilities, ScannerDevice,
};
use image::codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder};
use image::{DynamicImage, ImageBuffer, ImageEncoder, Luma, Rgb, RgbImage};
use libloading::{Library, Symbol};
use std::collections::HashSet;
use std::ffi::{c_char, c_int, c_uchar, c_void, CStr, CString};
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[cfg(unix)]
struct StdoutSilencer {
    saved_fd: c_int,
    _devnull: File,
}

#[cfg(unix)]
impl StdoutSilencer {
    fn new() -> Option<Self> {
        use std::os::unix::io::AsRawFd;
        extern "C" {
            fn dup(oldfd: c_int) -> c_int;
            fn dup2(oldfd: c_int, newfd: c_int) -> c_int;
            fn close(fd: c_int) -> c_int;
            fn fflush(stream: *mut c_void) -> c_int;
        }
        let _ = std::io::stdout().flush();
        let devnull = OpenOptions::new().write(true).open("/dev/null").ok()?;
        unsafe {
            fflush(ptr::null_mut());
            let saved_fd = dup(1);
            if saved_fd < 0 {
                return None;
            }
            if dup2(devnull.as_raw_fd(), 1) < 0 {
                close(saved_fd);
                return None;
            }
            Some(Self {
                saved_fd,
                _devnull: devnull,
            })
        }
    }
}

#[cfg(unix)]
impl Drop for StdoutSilencer {
    fn drop(&mut self) {
        extern "C" {
            fn dup2(oldfd: c_int, newfd: c_int) -> c_int;
            fn close(fd: c_int) -> c_int;
            fn fflush(stream: *mut c_void) -> c_int;
        }
        unsafe {
            fflush(ptr::null_mut());
            let _ = dup2(self.saved_fd, 1);
            let _ = close(self.saved_fd);
        }
    }
}

#[cfg(not(unix))]
struct StdoutSilencer;

#[cfg(not(unix))]
impl StdoutSilencer {
    fn new() -> Option<Self> {
        Some(Self)
    }
}

type SaneWord = c_int;
type SaneBool = c_int;
type SaneInt = c_int;
type SaneFixed = c_int;
type SaneStatus = c_int;
type SaneHandle = *mut c_void;

const SANE_FIXED_SCALE_SHIFT: u32 = 16;

const SANE_STATUS_GOOD: SaneStatus = 0;
const SANE_STATUS_UNSUPPORTED: SaneStatus = 1;
const SANE_STATUS_CANCELLED: SaneStatus = 2;
const SANE_STATUS_INVAL: SaneStatus = 4;
const SANE_STATUS_EOF: SaneStatus = 5;
const SANE_STATUS_NO_DOCS: SaneStatus = 7;

const SANE_TYPE_INT: c_int = 1;
const SANE_TYPE_FIXED: c_int = 2;
const SANE_TYPE_STRING: c_int = 3;

const SANE_UNIT_MM: c_int = 3;

const SANE_CONSTRAINT_RANGE: c_int = 1;
const SANE_CONSTRAINT_WORD_LIST: c_int = 2;
const SANE_CONSTRAINT_STRING_LIST: c_int = 3;

const SANE_ACTION_GET_VALUE: c_int = 0;
const SANE_ACTION_SET_VALUE: c_int = 1;

const SANE_CAP_SOFT_SELECT: c_int = 1 << 0;
const SANE_CAP_INACTIVE: c_int = 1 << 5;

const SANE_INFO_RELOAD_OPTIONS: c_int = 1 << 1;

const SANE_FRAME_GRAY: c_int = 0;
const SANE_FRAME_RGB: c_int = 1;
const SANE_FRAME_RED: c_int = 2;
const SANE_FRAME_GREEN: c_int = 3;
const SANE_FRAME_BLUE: c_int = 4;

const SANE_FALSE: SaneBool = 0;
const SANE_TRUE: SaneBool = 1;

#[repr(C)]
struct SaneDevice {
    name: *const c_char,
    vendor: *const c_char,
    model: *const c_char,
    dev_type: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SaneRange {
    min: SaneWord,
    max: SaneWord,
    quant: SaneWord,
}

#[repr(C)]
#[derive(Clone, Copy)]
union SaneConstraint {
    string_list: *const *const c_char,
    word_list: *const SaneWord,
    range: *const SaneRange,
}

#[repr(C)]
struct SaneOptionDescriptor {
    name: *const c_char,
    title: *const c_char,
    desc: *const c_char,
    val_type: c_int,
    unit: c_int,
    size: SaneInt,
    cap: SaneInt,
    constraint_type: c_int,
    constraint: SaneConstraint,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SaneParameters {
    format: c_int,
    last_frame: SaneBool,
    bytes_per_line: SaneInt,
    pixels_per_line: SaneInt,
    lines: SaneInt,
    depth: SaneInt,
}

/// Decoded SANE frame geometry used by pure frame-decoding & progress helpers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SaneFrameParams {
    pub format: c_int,
    pub bytes_per_line: usize,
    pub pixels_per_line: usize,
    pub lines: isize,
    pub depth: usize,
}

impl From<&SaneParameters> for SaneFrameParams {
    fn from(p: &SaneParameters) -> Self {
        Self {
            format: p.format,
            bytes_per_line: p.bytes_per_line.max(0) as usize,
            pixels_per_line: p.pixels_per_line.max(0) as usize,
            lines: p.lines as isize,
            depth: p.depth.max(1) as usize,
        }
    }
}

pub(crate) fn fixed_to_f64(fixed: SaneFixed) -> f64 {
    (fixed as f64) / ((1i64 << SANE_FIXED_SCALE_SHIFT) as f64)
}

pub(crate) fn f64_to_fixed(val: f64) -> SaneFixed {
    (val * ((1i64 << SANE_FIXED_SCALE_SHIFT) as f64)).round() as SaneFixed
}

type FnSaneInit = unsafe extern "C" fn(*mut SaneInt, *const c_void) -> SaneStatus;
type FnSaneExit = unsafe extern "C" fn();
type FnSaneGetDevices = unsafe extern "C" fn(*mut *const *const SaneDevice, SaneBool) -> SaneStatus;
type FnSaneOpen = unsafe extern "C" fn(*const c_char, *mut SaneHandle) -> SaneStatus;
type FnSaneClose = unsafe extern "C" fn(SaneHandle);
type FnSaneGetOptionDescriptor =
    unsafe extern "C" fn(SaneHandle, SaneInt) -> *const SaneOptionDescriptor;
type FnSaneControlOption =
    unsafe extern "C" fn(SaneHandle, SaneInt, c_int, *mut c_void, *mut SaneInt) -> SaneStatus;
type FnSaneGetParameters = unsafe extern "C" fn(SaneHandle, *mut SaneParameters) -> SaneStatus;
type FnSaneStart = unsafe extern "C" fn(SaneHandle) -> SaneStatus;
type FnSaneRead =
    unsafe extern "C" fn(SaneHandle, *mut c_uchar, SaneInt, *mut SaneInt) -> SaneStatus;
type FnSaneCancel = unsafe extern "C" fn(SaneHandle);
type FnSaneSetIoMode = unsafe extern "C" fn(SaneHandle, SaneBool) -> SaneStatus;
type FnSaneStrStatus = unsafe extern "C" fn(SaneStatus) -> *const c_char;

struct SaneApi {
    _lib: Library,
    _sane_init: FnSaneInit,
    _sane_exit: FnSaneExit,
    sane_get_devices: FnSaneGetDevices,
    sane_open: FnSaneOpen,
    sane_close: FnSaneClose,
    sane_get_option_descriptor: FnSaneGetOptionDescriptor,
    sane_control_option: FnSaneControlOption,
    sane_get_parameters: FnSaneGetParameters,
    sane_start: FnSaneStart,
    sane_read: FnSaneRead,
    sane_cancel: FnSaneCancel,
    sane_set_io_mode: FnSaneSetIoMode,
    sane_strstatus: FnSaneStrStatus,
}

// `SaneApi` is only accessed through a single global `Mutex`.
unsafe impl Send for SaneApi {}
unsafe impl Sync for SaneApi {}

impl SaneApi {
    unsafe fn load_symbol<T: Copy>(lib: &Library, name: &[u8]) -> Option<T> {
        let sym: Symbol<'_, T> = lib.get(name).ok()?;
        Some(*sym)
    }

    fn load_and_init() -> Option<Self> {
        let lib =
            unsafe { Library::new("libsane.so.1").or_else(|_| Library::new("libsane.so")) }.ok()?;

        unsafe {
            let sane_init: FnSaneInit = Self::load_symbol(&lib, b"sane_init\0")?;
            let sane_exit: FnSaneExit = Self::load_symbol(&lib, b"sane_exit\0")?;
            let sane_get_devices: FnSaneGetDevices =
                Self::load_symbol(&lib, b"sane_get_devices\0")?;
            let sane_open: FnSaneOpen = Self::load_symbol(&lib, b"sane_open\0")?;
            let sane_close: FnSaneClose = Self::load_symbol(&lib, b"sane_close\0")?;
            let sane_get_option_descriptor: FnSaneGetOptionDescriptor =
                Self::load_symbol(&lib, b"sane_get_option_descriptor\0")?;
            let sane_control_option: FnSaneControlOption =
                Self::load_symbol(&lib, b"sane_control_option\0")?;
            let sane_get_parameters: FnSaneGetParameters =
                Self::load_symbol(&lib, b"sane_get_parameters\0")?;
            let sane_start: FnSaneStart = Self::load_symbol(&lib, b"sane_start\0")?;
            let sane_read: FnSaneRead = Self::load_symbol(&lib, b"sane_read\0")?;
            let sane_cancel: FnSaneCancel = Self::load_symbol(&lib, b"sane_cancel\0")?;
            let sane_set_io_mode: FnSaneSetIoMode = Self::load_symbol(&lib, b"sane_set_io_mode\0")?;
            let sane_strstatus: FnSaneStrStatus = Self::load_symbol(&lib, b"sane_strstatus\0")?;

            let mut version_code: SaneInt = 0;
            let _silence = StdoutSilencer::new();
            let status = sane_init(&mut version_code, ptr::null());
            drop(_silence);
            if status != SANE_STATUS_GOOD {
                return None;
            }

            Some(Self {
                _lib: lib,
                _sane_init: sane_init,
                _sane_exit: sane_exit,
                sane_get_devices,
                sane_open,
                sane_close,
                sane_get_option_descriptor,
                sane_control_option,
                sane_get_parameters,
                sane_start,
                sane_read,
                sane_cancel,
                sane_set_io_mode,
                sane_strstatus,
            })
        }
    }

    fn status_string(&self, status: SaneStatus) -> String {
        unsafe {
            let ptr = (self.sane_strstatus)(status);
            if ptr.is_null() {
                format!("SANE status {status}")
            } else {
                CStr::from_ptr(ptr).to_string_lossy().into_owned()
            }
        }
    }
}

static SANE_RUNTIME: OnceLock<Option<Mutex<SaneApi>>> = OnceLock::new();

fn sane_runtime() -> Option<&'static Mutex<SaneApi>> {
    if std::env::var("GNOME_SCANNER_BACKEND")
        .map(|v| v.trim().eq_ignore_ascii_case("cli"))
        .unwrap_or(false)
    {
        return None;
    }
    SANE_RUNTIME
        .get_or_init(|| SaneApi::load_and_init().map(Mutex::new))
        .as_ref()
}

/// Returns `true` when `libsane.so.1` / `libsane.so` loaded cleanly (and wasn't disabled via `GNOME_SCANNER_BACKEND=cli`).
pub fn is_available() -> bool {
    sane_runtime().is_some()
}

fn lock_api() -> Result<std::sync::MutexGuard<'static, SaneApi>> {
    let mutex = sane_runtime().ok_or(ScannerError::ScanImageMissing)?;
    Ok(mutex.lock().unwrap_or_else(|p| p.into_inner()))
}

struct SaneDeviceGuard<'a> {
    api: &'a SaneApi,
    handle: SaneHandle,
}

impl<'a> SaneDeviceGuard<'a> {
    fn open(
        api: &'a SaneApi,
        device: &str,
    ) -> std::result::Result<(Self, String), (SaneStatus, String)> {
        let c_name = CString::new(device).map_err(|_| {
            (
                SANE_STATUS_INVAL,
                format!("Invalid device name containing NUL: {device}"),
            )
        })?;
        let mut handle: SaneHandle = ptr::null_mut();
        let status = unsafe { (api.sane_open)(c_name.as_ptr(), &mut handle) };
        if status == SANE_STATUS_GOOD && !handle.is_null() {
            return Ok((Self { api, handle }, device.to_string()));
        }
        Err((
            status,
            format!(
                "open of device {device} failed: {}",
                api.status_string(status)
            ),
        ))
    }

    fn open_with_airscan_retry(api: &'a SaneApi, device: &str) -> Result<(Self, String)> {
        let (first_status, first_msg) = match Self::open(api, device) {
            Ok(ok) => return Ok(ok),
            Err(err) => err,
        };

        if first_status == SANE_STATUS_INVAL {
            let mut tried = HashSet::new();
            tried.insert(device.to_string());
            for alt in airscan_slot_alternates(device) {
                tried.insert(alt.clone());
                if let Ok(ok) = Self::open(api, &alt) {
                    return Ok(ok);
                }
            }

            if let Some(tail) = device
                .strip_prefix("airscan:")
                .and_then(|s| s.split_once(':'))
                .map(|(_, t)| t.to_string())
            {
                if let Ok(devs) = list_devices_locked(api, true) {
                    if let Some(live) = devs.into_iter().find(|d| {
                        d.name
                            .strip_prefix("airscan:")
                            .and_then(|s| s.split_once(':'))
                            .is_some_and(|(_, t)| t.eq_ignore_ascii_case(&tail))
                            && !tried.contains(&d.name)
                    }) {
                        if let Ok(ok) = Self::open(api, &live.name) {
                            return Ok(ok);
                        }
                    }
                }
            }
        }

        Err(ScannerError::ScannerCommandFailed(first_msg))
    }
}

impl Drop for SaneDeviceGuard<'_> {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                (self.api.sane_close)(self.handle);
            }
        }
    }
}

unsafe fn read_cstr(ptr: *const c_char) -> String {
    if ptr.is_null() {
        String::new()
    } else {
        CStr::from_ptr(ptr).to_string_lossy().into_owned()
    }
}

fn list_devices_locked(api: &SaneApi, include_video: bool) -> Result<Vec<ScannerDevice>> {
    let mut device_list: *const *const SaneDevice = ptr::null();
    let _silence = StdoutSilencer::new();
    let status = unsafe { (api.sane_get_devices)(&mut device_list, SANE_FALSE) };
    drop(_silence);
    if status != SANE_STATUS_GOOD {
        return Err(ScannerError::ScannerCommandFailed(format!(
            "sane_get_devices failed: {}",
            api.status_string(status)
        )));
    }
    if device_list.is_null() {
        return Ok(Vec::new());
    }

    let mut devices = Vec::new();
    let mut seen = HashSet::new();
    let mut idx = 0usize;
    loop {
        let dev_ptr = unsafe { *device_list.add(idx) };
        if dev_ptr.is_null() {
            break;
        }
        idx += 1;

        let dev = unsafe { &*dev_ptr };
        let name = unsafe { read_cstr(dev.name) }.trim().to_string();
        if !is_valid_device_name(&name) || !seen.insert(name.clone()) {
            continue;
        }
        let vendor = sanitize_device_field(&unsafe { read_cstr(dev.vendor) });
        let model = sanitize_device_field(&unsafe { read_cstr(dev.model) });
        let device_type = sanitize_device_field(&unsafe { read_cstr(dev.dev_type) });

        let is_video_device = name.starts_with("v4l:")
            || device_type.to_lowercase().contains("video")
            || device_type.to_lowercase().contains("camera");

        if !include_video && is_video_device {
            continue;
        }

        devices.push(ScannerDevice {
            name,
            vendor,
            model,
            device_type,
            is_video_device,
        });
    }

    devices.sort_by_key(|d| (backend_priority(&d.name), d.name.clone()));
    Ok(devices)
}

/// Discovers SANE devices directly via `libsane` (`sane_get_devices`).
pub fn list_devices(include_video: bool) -> Result<Vec<ScannerDevice>> {
    let api = lock_api()?;
    list_devices_locked(&api, include_video)
}

fn num_options(api: &SaneApi, handle: SaneHandle) -> SaneInt {
    let mut count: SaneInt = 0;
    let status = unsafe {
        (api.sane_control_option)(
            handle,
            0,
            SANE_ACTION_GET_VALUE,
            (&mut count as *mut SaneInt).cast::<c_void>(),
            ptr::null_mut(),
        )
    };
    if status == SANE_STATUS_GOOD && count > 0 {
        count
    } else {
        1
    }
}

unsafe fn read_string_list(ptr: *const *const c_char) -> Vec<String> {
    if ptr.is_null() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut idx = 0usize;
    loop {
        let s_ptr = *ptr.add(idx);
        if s_ptr.is_null() {
            break;
        }
        let s = CStr::from_ptr(s_ptr).to_string_lossy().trim().to_string();
        if !s.is_empty() && !out.iter().any(|x| x == &s) {
            out.push(s);
        }
        idx += 1;
    }
    out
}

unsafe fn read_word_list(ptr: *const SaneWord) -> Vec<SaneWord> {
    if ptr.is_null() {
        return Vec::new();
    }
    let len = (*ptr).clamp(0, 4096) as usize;
    let mut out = Vec::with_capacity(len);
    for i in 1..=len {
        out.push(*ptr.add(i));
    }
    out
}

fn find_option_index(api: &SaneApi, handle: SaneHandle, opt_name: &str) -> Option<SaneInt> {
    let total = num_options(api, handle);
    for i in 1..total {
        let desc_ptr = unsafe { (api.sane_get_option_descriptor)(handle, i) };
        if desc_ptr.is_null() {
            continue;
        }
        let name = unsafe { read_cstr((*desc_ptr).name) };
        if name == opt_name {
            return Some(i);
        }
    }
    None
}

fn is_active_writable(desc: &SaneOptionDescriptor) -> bool {
    (desc.cap & SANE_CAP_INACTIVE) == 0 && (desc.cap & SANE_CAP_SOFT_SELECT) != 0
}

fn set_string_option(
    api: &SaneApi,
    handle: SaneHandle,
    opt_name: &str,
    value: &str,
) -> std::result::Result<bool, String> {
    let Some(idx) = find_option_index(api, handle, opt_name) else {
        return Ok(false);
    };
    let desc_ptr = unsafe { (api.sane_get_option_descriptor)(handle, idx) };
    if desc_ptr.is_null() {
        return Ok(false);
    }
    let desc = unsafe { &*desc_ptr };
    if !is_active_writable(desc) || desc.val_type != SANE_TYPE_STRING || desc.size <= 1 {
        return Ok(false);
    }

    let chosen = if desc.constraint_type == SANE_CONSTRAINT_STRING_LIST {
        let list = unsafe { read_string_list(desc.constraint.string_list) };
        if list.iter().any(|s| s == value) {
            value.to_string()
        } else if let Some(ci) = list.iter().find(|s| s.eq_ignore_ascii_case(value)) {
            ci.clone()
        } else {
            return Ok(false);
        }
    } else {
        value.to_string()
    };

    let buf_len = (desc.size as usize).max(chosen.len() + 1);
    let mut buf = vec![0u8; buf_len];
    let bytes = chosen.as_bytes();
    let copy_len = bytes.len().min(buf_len - 1);
    buf[..copy_len].copy_from_slice(&bytes[..copy_len]);

    let mut info: SaneInt = 0;
    let status = unsafe {
        (api.sane_control_option)(
            handle,
            idx,
            SANE_ACTION_SET_VALUE,
            buf.as_mut_ptr().cast::<c_void>(),
            &mut info,
        )
    };
    if status != SANE_STATUS_GOOD {
        return Err(format!(
            "Failed to set {opt_name}='{chosen}': {}",
            api.status_string(status)
        ));
    }
    Ok((info & SANE_INFO_RELOAD_OPTIONS) != 0)
}

fn word_to_f64(val_type: c_int, w: SaneWord) -> Option<f64> {
    match val_type {
        SANE_TYPE_INT => Some(w as f64),
        SANE_TYPE_FIXED => Some(fixed_to_f64(w)),
        _ => None,
    }
}

fn f64_to_word(val_type: c_int, v: f64) -> Option<SaneWord> {
    match val_type {
        SANE_TYPE_INT => Some(v.round() as SaneWord),
        SANE_TYPE_FIXED => Some(f64_to_fixed(v)),
        _ => None,
    }
}

fn set_numeric_option(
    api: &SaneApi,
    handle: SaneHandle,
    opt_name: &str,
    target_val: f64,
) -> std::result::Result<(), String> {
    let Some(idx) = find_option_index(api, handle, opt_name) else {
        return Ok(());
    };
    let desc_ptr = unsafe { (api.sane_get_option_descriptor)(handle, idx) };
    if desc_ptr.is_null() {
        return Ok(());
    }
    let desc = unsafe { &*desc_ptr };
    if !is_active_writable(desc) {
        return Ok(());
    }
    if desc.val_type != SANE_TYPE_INT && desc.val_type != SANE_TYPE_FIXED {
        return Ok(());
    }

    let mut adjusted = target_val;
    match desc.constraint_type {
        SANE_CONSTRAINT_RANGE => {
            let range_ptr = unsafe { desc.constraint.range };
            if !range_ptr.is_null() {
                let range = unsafe { *range_ptr };
                if let (Some(min_v), Some(max_v)) = (
                    word_to_f64(desc.val_type, range.min),
                    word_to_f64(desc.val_type, range.max),
                ) {
                    adjusted = adjusted.clamp(min_v, max_v);
                }
            }
        }
        SANE_CONSTRAINT_WORD_LIST => {
            let list = unsafe { read_word_list(desc.constraint.word_list) };
            if let Some(best) = list
                .into_iter()
                .filter_map(|w| word_to_f64(desc.val_type, w))
                .min_by(|a, b| (a - target_val).abs().total_cmp(&(b - target_val).abs()))
            {
                adjusted = best;
            }
        }
        _ => {}
    }

    let Some(mut word) = f64_to_word(desc.val_type, adjusted) else {
        return Ok(());
    };
    let mut info: SaneInt = 0;
    let status = unsafe {
        (api.sane_control_option)(
            handle,
            idx,
            SANE_ACTION_SET_VALUE,
            (&mut word as *mut SaneWord).cast::<c_void>(),
            &mut info,
        )
    };
    if status != SANE_STATUS_GOOD && status != SANE_STATUS_UNSUPPORTED {
        return Err(format!(
            "Failed to set {opt_name}={adjusted}: {}",
            api.status_string(status)
        ));
    }
    Ok(())
}

fn read_mm_range(desc: &SaneOptionDescriptor) -> Option<(f32, f32)> {
    if desc.unit != SANE_UNIT_MM || desc.constraint_type != SANE_CONSTRAINT_RANGE {
        return None;
    }
    let range_ptr = unsafe { desc.constraint.range };
    if range_ptr.is_null() {
        return None;
    }
    let range = unsafe { *range_ptr };
    let min_v = word_to_f64(desc.val_type, range.min)?;
    let max_v = word_to_f64(desc.val_type, range.max)?;
    if max_v.is_finite() && max_v >= 20.0 {
        Some((min_v as f32, max_v as f32))
    } else {
        None
    }
}

fn extract_capabilities(api: &SaneApi, handle: SaneHandle) -> ScannerCapabilities {
    let mut sources: Vec<String> = Vec::new();
    let mut modes: Vec<String> = Vec::new();
    let mut resolutions: Vec<u32> = Vec::new();
    let mut max_width_mm: Option<f32> = None;
    let mut max_height_mm: Option<f32> = None;
    let mut has_duplex_option = false;

    let total = num_options(api, handle);
    for i in 1..total {
        let desc_ptr = unsafe { (api.sane_get_option_descriptor)(handle, i) };
        if desc_ptr.is_null() {
            continue;
        }
        let desc = unsafe { &*desc_ptr };
        if (desc.cap & SANE_CAP_INACTIVE) != 0 {
            continue;
        }
        let opt_name = unsafe { read_cstr(desc.name) };
        match opt_name.as_str() {
            "source" if desc.constraint_type == SANE_CONSTRAINT_STRING_LIST => {
                for item in unsafe { read_string_list(desc.constraint.string_list) } {
                    if !sources.iter().any(|s| s == &item) {
                        sources.push(item);
                    }
                }
            }
            "mode" if desc.constraint_type == SANE_CONSTRAINT_STRING_LIST => {
                for item in unsafe { read_string_list(desc.constraint.string_list) } {
                    if !modes.iter().any(|m| m == &item) {
                        modes.push(item);
                    }
                }
            }
            "resolution" => match desc.constraint_type {
                SANE_CONSTRAINT_WORD_LIST => {
                    for w in unsafe { read_word_list(desc.constraint.word_list) } {
                        if let Some(val) = word_to_f64(desc.val_type, w) {
                            let dpi = val.round() as u32;
                            if dpi >= 25 && !resolutions.contains(&dpi) {
                                resolutions.push(dpi);
                            }
                        }
                    }
                }
                SANE_CONSTRAINT_RANGE => {
                    let range_ptr = unsafe { desc.constraint.range };
                    if !range_ptr.is_null() {
                        let range = unsafe { *range_ptr };
                        let min_dpi = word_to_f64(desc.val_type, range.min)
                            .map(|v| v.round() as u32)
                            .unwrap_or(50);
                        let max_dpi = word_to_f64(desc.val_type, range.max)
                            .map(|v| v.round() as u32)
                            .unwrap_or(600);
                        for preset in [75u32, 100, 150, 200, 300, 400, 600, 1200] {
                            if preset >= min_dpi
                                && preset <= max_dpi
                                && !resolutions.contains(&preset)
                            {
                                resolutions.push(preset);
                            }
                        }
                    }
                }
                _ => {}
            },
            "br-x" => {
                if let Some((_, max_mm)) = read_mm_range(desc) {
                    max_width_mm = Some(max_mm);
                }
            }
            "br-y" => {
                if let Some((_, max_mm)) = read_mm_range(desc) {
                    max_height_mm = Some(max_mm);
                }
            }
            "duplex" => {
                has_duplex_option = true;
            }
            _ => {}
        }
    }

    if sources.is_empty() {
        sources.push("Flatbed".to_string());
    }
    if modes.is_empty() {
        modes = vec![
            "Color".to_string(),
            "Gray".to_string(),
            "Lineart".to_string(),
        ];
    }
    if resolutions.is_empty() {
        resolutions = vec![150, 300, 600];
    }
    resolutions.sort_unstable();

    let adf_source_name = sources
        .iter()
        .find(|s| crate::scanner::is_adf_name(s))
        .cloned();
    let flatbed_source_name = sources
        .iter()
        .find(|s| crate::scanner::is_flatbed_name(s))
        .cloned();
    let has_adf = adf_source_name.is_some();
    let supports_duplex = has_duplex_option
        || sources
            .iter()
            .any(|s| s.to_ascii_lowercase().contains("duplex"));

    ScannerCapabilities {
        sources,
        modes,
        resolutions,
        has_adf,
        adf_source_name,
        flatbed_source_name,
        max_width_mm,
        max_height_mm,
        supports_duplex,
    }
}

/// Queries option descriptors directly from `libsane` (optionally setting `source` first),
/// returning both the resolved SANE device name (after any `airscan` slot retry) and capabilities.
pub fn probe_capabilities_for_source_resolved(
    device: &str,
    source: Option<&str>,
) -> Result<(String, ScannerCapabilities)> {
    let api = lock_api()?;
    let (guard, resolved_name) = SaneDeviceGuard::open_with_airscan_retry(&api, device)?;
    if let Some(src) = source.filter(|s| !s.trim().is_empty()) {
        let _ = set_string_option(&api, guard.handle, "source", src);
    }
    Ok((resolved_name, extract_capabilities(&api, guard.handle)))
}

/// Queries option descriptors directly from `libsane` (optionally setting `source` first).
pub fn probe_capabilities_for_source(
    device: &str,
    source: Option<&str>,
) -> Result<ScannerCapabilities> {
    probe_capabilities_for_source_resolved(device, source).map(|(_, caps)| caps)
}

fn reset_full_scan_area(api: &SaneApi, handle: SaneHandle) {
    let total = num_options(api, handle);
    for i in 1..total {
        let desc_ptr = unsafe { (api.sane_get_option_descriptor)(handle, i) };
        if desc_ptr.is_null() {
            continue;
        }
        let desc = unsafe { &*desc_ptr };
        if !is_active_writable(desc) {
            continue;
        }
        let name = unsafe { read_cstr(desc.name) };
        let Some((min_mm, max_mm)) = read_mm_range(desc) else {
            continue;
        };
        match name.as_str() {
            "tl-x" | "tl-y" => {
                let _ = set_numeric_option(api, handle, &name, min_mm as f64);
            }
            "br-x" | "br-y" => {
                let _ = set_numeric_option(api, handle, &name, max_mm as f64);
            }
            _ => {}
        }
    }
}

fn read_br_y_max_mm(api: &SaneApi, handle: SaneHandle) -> f32 {
    if let Some(idx) = find_option_index(api, handle, "br-y") {
        let desc_ptr = unsafe { (api.sane_get_option_descriptor)(handle, idx) };
        if !desc_ptr.is_null() {
            let desc = unsafe { &*desc_ptr };
            if let Some((_, max_mm)) = read_mm_range(desc) {
                return max_mm;
            }
        }
    }
    297.0
}

fn apply_scan_options(api: &SaneApi, handle: SaneHandle, config: &ScanJobConfig) -> Result<()> {
    if let Some(source) = config.source.as_deref().filter(|s| !s.trim().is_empty()) {
        if let Err(err) = set_string_option(api, handle, "source", source) {
            return Err(ScannerError::ScannerCommandFailed(err));
        }
    }
    if let Some(mode) = config.mode.as_deref().filter(|m| !m.trim().is_empty()) {
        if let Err(err) = set_string_option(api, handle, "mode", mode) {
            return Err(ScannerError::ScannerCommandFailed(err));
        }
    }
    if config.dpi > 0 {
        if let Err(err) = set_numeric_option(api, handle, "resolution", config.dpi as f64) {
            return Err(ScannerError::ScannerCommandFailed(err));
        }
    }

    if !config.batch_adf {
        if let Some(region) = config.region {
            if region.width_mm >= 1.0 && region.height_mm >= 1.0 {
                let x0 = region.left_mm.max(0.0) as f64;
                let y0 = region.top_mm.max(0.0) as f64;
                let x1 = (region.left_mm.max(0.0) + region.width_mm) as f64;
                let y1 = (region.top_mm.max(0.0) + region.height_mm) as f64;
                let _ = set_numeric_option(api, handle, "tl-x", x0);
                let _ = set_numeric_option(api, handle, "tl-y", y0);
                let _ = set_numeric_option(api, handle, "br-x", x1);
                let _ = set_numeric_option(api, handle, "br-y", y1);
            }
        } else {
            reset_full_scan_area(api, handle);
        }
    }

    Ok(())
}

/// Estimates total expected bytes for progress reporting using exact `lines` when known,
/// or platen height + DPI when a streaming backend reports `lines <= 0`.
pub(crate) fn estimate_expected_bytes(
    params: &SaneFrameParams,
    dpi: u32,
    max_height_mm: f32,
) -> (u64, bool) {
    let bpl = params.bytes_per_line as u64;
    if bpl == 0 {
        return (0, false);
    }
    if params.lines > 0 {
        (bpl.saturating_mul(params.lines as u64), true)
    } else {
        let est_lines = ((max_height_mm.max(50.0) / 25.4) * (dpi.max(50) as f32)).round() as u64;
        (bpl.saturating_mul(est_lines.max(1)), false)
    }
}

/// Maps `bytes_read / expected_bytes` to transfer progress `0.0..=0.90` (capping unknown-height streams at 85%).
pub(crate) fn compute_scan_progress(bytes_read: u64, expected_bytes: u64, is_exact: bool) -> f32 {
    if expected_bytes == 0 {
        return 0.05;
    }
    let ratio = (bytes_read as f32 / expected_bytes as f32).clamp(0.0, 1.0);
    let capped = if is_exact { ratio } else { ratio.min(0.95) };
    (capped * 0.90).clamp(0.0, 0.90)
}

/// Builds a downsampled RGB preview snapshot from a partially received SANE single-pass frame,
/// painting unscanned rows neutral gray with a subtle accent frontier line.
pub(crate) fn build_progressive_preview(
    params: &SaneFrameParams,
    raw: &[u8],
    expected_lines: usize,
    max_width: u32,
) -> Option<DynamicImage> {
    if params.pixels_per_line == 0 || params.bytes_per_line == 0 {
        return None;
    }
    if params.format != SANE_FRAME_RGB && params.format != SANE_FRAME_GRAY {
        return None;
    }
    let completed_lines = raw.len() / params.bytes_per_line;
    if completed_lines < 8 {
        return None;
    }
    let total_lines = if params.lines > 0 {
        (params.lines as usize).max(completed_lines)
    } else {
        expected_lines.max(completed_lines)
    };
    let w_src = params.pixels_per_line;
    let out_w = (w_src.min(max_width.max(32) as usize)).max(1);
    let out_h = ((total_lines.saturating_mul(out_w)) / w_src).clamp(1, 900);
    let completed_out_y =
        ((completed_lines.saturating_mul(out_h)) / total_lines.max(1)).clamp(1, out_h);

    let mut out = RgbImage::from_pixel(out_w as u32, out_h as u32, Rgb([238, 240, 244]));
    let raw_buf = out.as_mut();
    let frontier_start = completed_out_y.saturating_sub(2);

    for oy in 0..completed_out_y {
        let sy = ((oy * total_lines) / out_h).min(completed_lines - 1);
        let row_start = sy * params.bytes_per_line;
        let dst_row = oy * out_w * 3;
        if oy >= frontier_start && completed_out_y < out_h {
            for ox in 0..out_w {
                let d = dst_row + ox * 3;
                raw_buf[d] = 53;
                raw_buf[d + 1] = 132;
                raw_buf[d + 2] = 228;
            }
            continue;
        }

        for ox in 0..out_w {
            let sx = (ox * w_src) / out_w;
            let [r, g, b] = match params.format {
                SANE_FRAME_RGB => {
                    if params.depth <= 8 {
                        let off = row_start + sx * 3;
                        if off + 2 < raw.len() {
                            [raw[off], raw[off + 1], raw[off + 2]]
                        } else {
                            [255, 255, 255]
                        }
                    } else {
                        let off = row_start + sx * 6;
                        if off + 5 < raw.len() {
                            [
                                (u16::from_ne_bytes([raw[off], raw[off + 1]]) >> 8) as u8,
                                (u16::from_ne_bytes([raw[off + 2], raw[off + 3]]) >> 8) as u8,
                                (u16::from_ne_bytes([raw[off + 4], raw[off + 5]]) >> 8) as u8,
                            ]
                        } else {
                            [255, 255, 255]
                        }
                    }
                }
                SANE_FRAME_GRAY => {
                    let v = if params.depth == 1 {
                        let byte = raw.get(row_start + sx / 8).copied().unwrap_or(0);
                        let bit = (byte >> (7 - (sx % 8))) & 1;
                        if bit == 1 {
                            0
                        } else {
                            255
                        }
                    } else if params.depth <= 8 {
                        raw.get(row_start + sx).copied().unwrap_or(255)
                    } else {
                        let off = row_start + sx * 2;
                        if off + 1 < raw.len() {
                            (u16::from_ne_bytes([raw[off], raw[off + 1]]) >> 8) as u8
                        } else {
                            255
                        }
                    };
                    [v, v, v]
                }
                _ => [255, 255, 255],
            };
            let d = dst_row + ox * 3;
            raw_buf[d] = r;
            raw_buf[d + 1] = g;
            raw_buf[d + 2] = b;
        }
    }

    Some(DynamicImage::ImageRgb8(out))
}

pub(crate) fn decode_single_frame(params: &SaneFrameParams, raw: &[u8]) -> Result<DynamicImage> {
    let w = params.pixels_per_line;
    if w == 0 || params.bytes_per_line == 0 {
        return Err(ScannerError::ScannerCommandFailed(
            "Scanner returned empty frame geometry".to_string(),
        ));
    }
    let h = if params.lines > 0 {
        params.lines as usize
    } else {
        raw.len() / params.bytes_per_line
    };
    if h == 0 {
        return Err(ScannerError::ScannerCommandFailed(
            "Scanner returned 0 lines of image data".to_string(),
        ));
    }

    match params.format {
        SANE_FRAME_RGB => {
            let mut rgb = Vec::with_capacity(w * h * 3);
            if params.depth <= 8 {
                let row_bytes = w * 3;
                for y in 0..h {
                    let row_start = y * params.bytes_per_line;
                    if row_start + row_bytes > raw.len() {
                        break;
                    }
                    rgb.extend_from_slice(&raw[row_start..row_start + row_bytes]);
                }
            } else {
                let row_bytes = w * 6;
                for y in 0..h {
                    let row_start = y * params.bytes_per_line;
                    if row_start + row_bytes > raw.len() {
                        break;
                    }
                    for chunk in raw[row_start..row_start + row_bytes].chunks_exact(2) {
                        let v16 = u16::from_ne_bytes([chunk[0], chunk[1]]);
                        rgb.push((v16 >> 8) as u8);
                    }
                }
            }
            let actual_h = (rgb.len() / (w * 3)) as u32;
            let img = ImageBuffer::<Rgb<u8>, Vec<u8>>::from_raw(w as u32, actual_h, rgb)
                .ok_or_else(|| {
                    ScannerError::ScannerCommandFailed("Failed to construct RGB image".into())
                })?;
            Ok(DynamicImage::ImageRgb8(img))
        }
        SANE_FRAME_GRAY => {
            let mut gray = Vec::with_capacity(w * h);
            if params.depth == 1 {
                // SANE 1-bit Lineart packs MSB first where 1 = black ink and 0 = white paper.
                for y in 0..h {
                    let row_start = y * params.bytes_per_line;
                    if row_start >= raw.len() {
                        break;
                    }
                    let row_slice =
                        &raw[row_start..(row_start + params.bytes_per_line).min(raw.len())];
                    for x in 0..w {
                        let byte = row_slice.get(x / 8).copied().unwrap_or(0);
                        let bit = (byte >> (7 - (x % 8))) & 1;
                        gray.push(if bit == 1 { 0 } else { 255 });
                    }
                }
            } else if params.depth <= 8 {
                for y in 0..h {
                    let row_start = y * params.bytes_per_line;
                    if row_start + w > raw.len() {
                        break;
                    }
                    gray.extend_from_slice(&raw[row_start..row_start + w]);
                }
            } else {
                let row_bytes = w * 2;
                for y in 0..h {
                    let row_start = y * params.bytes_per_line;
                    if row_start + row_bytes > raw.len() {
                        break;
                    }
                    for chunk in raw[row_start..row_start + row_bytes].chunks_exact(2) {
                        let v16 = u16::from_ne_bytes([chunk[0], chunk[1]]);
                        gray.push((v16 >> 8) as u8);
                    }
                }
            }
            let actual_h = (gray.len() / w) as u32;
            let img = ImageBuffer::<Luma<u8>, Vec<u8>>::from_raw(w as u32, actual_h, gray)
                .ok_or_else(|| {
                    ScannerError::ScannerCommandFailed("Failed to construct Gray image".into())
                })?;
            Ok(DynamicImage::ImageLuma8(img))
        }
        other => Err(ScannerError::ScannerCommandFailed(format!(
            "Unsupported SANE frame format {other}"
        ))),
    }
}

pub(crate) fn decode_three_pass_rgb(
    params: &SaneFrameParams,
    r: &[u8],
    g: &[u8],
    b: &[u8],
) -> Result<DynamicImage> {
    let w = params.pixels_per_line;
    if w == 0 || params.bytes_per_line == 0 {
        return Err(ScannerError::ScannerCommandFailed(
            "Scanner returned empty 3-pass frame geometry".to_string(),
        ));
    }
    let min_len = r.len().min(g.len()).min(b.len());
    let h = if params.lines > 0 {
        (params.lines as usize).min(min_len / params.bytes_per_line)
    } else {
        min_len / params.bytes_per_line
    };
    if h == 0 {
        return Err(ScannerError::ScannerCommandFailed(
            "Scanner returned 0 lines in 3-pass RGB frame".to_string(),
        ));
    }

    let mut rgb = Vec::with_capacity(w * h * 3);
    if params.depth <= 8 {
        for y in 0..h {
            let start = y * params.bytes_per_line;
            for x in 0..w {
                rgb.push(r[start + x]);
                rgb.push(g[start + x]);
                rgb.push(b[start + x]);
            }
        }
    } else {
        for y in 0..h {
            let start = y * params.bytes_per_line;
            for x in 0..w {
                let off = start + x * 2;
                rgb.push((u16::from_ne_bytes([r[off], r[off + 1]]) >> 8) as u8);
                rgb.push((u16::from_ne_bytes([g[off], g[off + 1]]) >> 8) as u8);
                rgb.push((u16::from_ne_bytes([b[off], b[off + 1]]) >> 8) as u8);
            }
        }
    }

    let img =
        ImageBuffer::<Rgb<u8>, Vec<u8>>::from_raw(w as u32, h as u32, rgb).ok_or_else(|| {
            ScannerError::ScannerCommandFailed("Failed to build 3-pass RGB image".into())
        })?;
    Ok(DynamicImage::ImageRgb8(img))
}

fn save_fast_png(img: &DynamicImage, output_path: &Path) -> Result<()> {
    let file = File::create(output_path)?;
    let writer = BufWriter::new(file);
    let encoder =
        PngEncoder::new_with_quality(writer, CompressionType::Fast, PngFilterType::Adaptive);
    match img {
        DynamicImage::ImageRgb8(rgb) => encoder
            .write_image(
                rgb.as_raw(),
                rgb.width(),
                rgb.height(),
                image::ExtendedColorType::Rgb8,
            )
            .map_err(ScannerError::Image),
        DynamicImage::ImageLuma8(gray) => encoder
            .write_image(
                gray.as_raw(),
                gray.width(),
                gray.height(),
                image::ExtendedColorType::L8,
            )
            .map_err(ScannerError::Image),
        other => {
            let rgb = other.to_rgb8();
            encoder
                .write_image(
                    rgb.as_raw(),
                    rgb.width(),
                    rgb.height(),
                    image::ExtendedColorType::Rgb8,
                )
                .map_err(ScannerError::Image)
        }
    }
}

struct AcquireContext<'a> {
    dpi: u32,
    max_height_mm: f32,
    page_number: Option<usize>,
    timeout: Duration,
    cancel: Option<&'a Arc<AtomicBool>>,
}

fn acquire_page_image<F>(
    api: &SaneApi,
    handle: SaneHandle,
    ctx: AcquireContext<'_>,
    on_progress: &mut F,
) -> Result<DynamicImage>
where
    F: FnMut(ScanProgress),
{
    let start_time = Instant::now();
    let mut red_buf: Option<Vec<u8>> = None;
    let mut green_buf: Option<Vec<u8>> = None;
    let mut blue_buf: Option<Vec<u8>> = None;
    let mut final_params: Option<SaneParameters>;
    let mut single_frame_buf: Option<Vec<u8>> = None;
    let mut last_pct: Option<u32> = None;
    let mut last_emit = Instant::now() - Duration::from_millis(200);
    let mut last_preview_emit = Instant::now() - Duration::from_secs(1);
    let mut total_bytes_read: u64 = 0;

    let mut frame_index = 0usize;
    loop {
        let mut params = SaneParameters::default();
        let status = unsafe { (api.sane_get_parameters)(handle, &mut params) };
        if status != SANE_STATUS_GOOD {
            unsafe { (api.sane_cancel)(handle) };
            return Err(ScannerError::ScannerCommandFailed(format!(
                "sane_get_parameters failed: {}",
                api.status_string(status)
            )));
        }
        final_params = Some(params);
        let frame_params = SaneFrameParams::from(&params);
        let (expected_single, is_exact) =
            estimate_expected_bytes(&frame_params, ctx.dpi, ctx.max_height_mm);
        let expected_total = if matches!(
            params.format,
            SANE_FRAME_RED | SANE_FRAME_GREEN | SANE_FRAME_BLUE
        ) {
            expected_single.saturating_mul(3)
        } else {
            expected_single
        };

        let mut frame_data = if is_exact && expected_single <= 1024 * 1024 * 1024 {
            Vec::with_capacity(expected_single as usize)
        } else {
            Vec::new()
        };

        // Enable non-blocking reads when backend supports it so cancellation stays responsive.
        unsafe {
            let _ = (api.sane_set_io_mode)(handle, SANE_TRUE);
        }

        let mut chunk = [0u8; 32 * 1024];
        loop {
            if ctx.cancel.is_some_and(|f| f.load(Ordering::Relaxed)) {
                unsafe { (api.sane_cancel)(handle) };
                return Err(ScannerError::Cancelled);
            }
            if start_time.elapsed() >= ctx.timeout {
                unsafe { (api.sane_cancel)(handle) };
                return Err(ScannerError::ScannerTimeout(ctx.timeout.as_secs()));
            }

            let mut read_len: SaneInt = 0;
            let status = unsafe {
                (api.sane_read)(
                    handle,
                    chunk.as_mut_ptr(),
                    chunk.len() as SaneInt,
                    &mut read_len,
                )
            };

            if read_len > 0 {
                let n = (read_len as usize).min(chunk.len());
                frame_data.extend_from_slice(&chunk[..n]);
                total_bytes_read = total_bytes_read.saturating_add(n as u64);

                let fraction = compute_scan_progress(total_bytes_read, expected_total, is_exact);
                let pct = (fraction * 100.0).round() as u32;
                let emit_preview = (params.format == SANE_FRAME_RGB
                    || params.format == SANE_FRAME_GRAY)
                    && last_preview_emit.elapsed() >= Duration::from_millis(350);
                if last_pct != Some(pct)
                    || emit_preview
                    || last_emit.elapsed() >= Duration::from_millis(100)
                {
                    last_pct = Some(pct);
                    last_emit = Instant::now();
                    let preview_image = if emit_preview {
                        last_preview_emit = Instant::now();
                        let est_lines = if frame_params.lines > 0 {
                            frame_params.lines as usize
                        } else {
                            ((ctx.max_height_mm.max(50.0) / 25.4) * (ctx.dpi.max(50) as f32))
                                .round() as usize
                        };
                        build_progressive_preview(&frame_params, &frame_data, est_lines, 560)
                            .map(Arc::new)
                    } else {
                        None
                    };
                    let message = match ctx.page_number {
                        Some(p) => format!("Scanning ADF page {p}... {pct}%"),
                        None => format!("Scanning page... {pct}%"),
                    };
                    on_progress(ScanProgress {
                        fraction,
                        page_number: ctx.page_number,
                        message,
                        preview_image,
                    });
                }
            }

            match status {
                SANE_STATUS_GOOD => {
                    if read_len == 0 {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
                SANE_STATUS_EOF => break,
                SANE_STATUS_CANCELLED => {
                    unsafe { (api.sane_cancel)(handle) };
                    return Err(ScannerError::Cancelled);
                }
                err_status => {
                    unsafe { (api.sane_cancel)(handle) };
                    return Err(ScannerError::ScannerCommandFailed(format!(
                        "sane_read failed: {}",
                        api.status_string(err_status)
                    )));
                }
            }
        }

        match params.format {
            SANE_FRAME_RED => red_buf = Some(frame_data),
            SANE_FRAME_GREEN => green_buf = Some(frame_data),
            SANE_FRAME_BLUE => blue_buf = Some(frame_data),
            _ => single_frame_buf = Some(frame_data),
        }

        if params.last_frame != SANE_FALSE || frame_index >= 2 {
            break;
        }
        frame_index += 1;

        let next_status = unsafe { (api.sane_start)(handle) };
        if next_status != SANE_STATUS_GOOD {
            unsafe { (api.sane_cancel)(handle) };
            return Err(ScannerError::ScannerCommandFailed(format!(
                "sane_start for next color frame failed: {}",
                api.status_string(next_status)
            )));
        }
    }

    on_progress(ScanProgress {
        fraction: 0.92,
        page_number: ctx.page_number,
        message: match ctx.page_number {
            Some(p) => format!("Encoding ADF page {p}... 92%"),
            None => "Encoding PNG... 92%".to_string(),
        },
        preview_image: None,
    });

    let params = final_params
        .ok_or_else(|| ScannerError::ScannerCommandFailed("Scanner produced no frames".into()))?;
    let frame_params = SaneFrameParams::from(&params);
    if let (Some(r), Some(g), Some(b)) = (red_buf, green_buf, blue_buf) {
        decode_three_pass_rgb(&frame_params, &r, &g, &b)
    } else if let Some(buf) = single_frame_buf {
        decode_single_frame(&frame_params, &buf)
    } else {
        Err(ScannerError::ScannerCommandFailed(
            "Scanner produced no image frames".to_string(),
        ))
    }
}

/// Scans a single page directly through `libsane` with live chunk-level `%` progress and clean cancellation.
pub fn scan_single_cancellable<F>(
    config: &ScanJobConfig,
    output_path: &Path,
    timeout: Duration,
    cancel: Option<Arc<AtomicBool>>,
    on_progress: F,
) -> Result<PathBuf>
where
    F: FnMut(ScanProgress) + Send + 'static,
{
    scan_single_with_decoded(config, output_path, timeout, cancel, on_progress).map(|(p, _)| p)
}

/// Scans a single page directly through `libsane` and returns both the saved PNG path and the
/// in-memory `DynamicImage` (eliminating a disk re-decode when populating UI caches).
pub fn scan_single_with_decoded<F>(
    config: &ScanJobConfig,
    output_path: &Path,
    timeout: Duration,
    cancel: Option<Arc<AtomicBool>>,
    mut on_progress: F,
) -> Result<(PathBuf, Option<DynamicImage>)>
where
    F: FnMut(ScanProgress) + Send + 'static,
{
    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let api = lock_api()?;
    let (guard, _) = SaneDeviceGuard::open_with_airscan_retry(&api, &config.device)?;
    apply_scan_options(&api, guard.handle, config)?;
    let max_height_mm = read_br_y_max_mm(&api, guard.handle);

    if cancel.as_ref().is_some_and(|f| f.load(Ordering::Relaxed)) {
        return Err(ScannerError::Cancelled);
    }

    let status = unsafe { (api.sane_start)(guard.handle) };
    if status != SANE_STATUS_GOOD {
        unsafe { (api.sane_cancel)(guard.handle) };
        return Err(match status {
            SANE_STATUS_CANCELLED => ScannerError::Cancelled,
            _ => ScannerError::ScannerCommandFailed(format!(
                "sane_start failed: {}",
                api.status_string(status)
            )),
        });
    }

    let img = acquire_page_image(
        &api,
        guard.handle,
        AcquireContext {
            dpi: config.dpi,
            max_height_mm,
            page_number: None,
            timeout,
            cancel: cancel.as_ref(),
        },
        &mut on_progress,
    )?;
    unsafe { (api.sane_cancel)(guard.handle) };

    save_fast_png(&img, output_path)?;
    on_progress(ScanProgress {
        fraction: 1.0,
        page_number: None,
        message: "Scan complete (100%)".to_string(),
        preview_image: None,
    });
    Ok((output_path.to_path_buf(), Some(img)))
}

/// Scans pages from an ADF directly through `libsane` with live per-page `%` progress and clean cancellation.
pub fn scan_adf_batch_cancellable<FP, FG>(
    config: &ScanJobConfig,
    output_dir: &Path,
    timeout: Duration,
    cancel: Option<Arc<AtomicBool>>,
    mut on_page_scanned: FP,
    on_progress: FG,
) -> Result<Vec<PathBuf>>
where
    FP: FnMut(PathBuf),
    FG: FnMut(ScanProgress) + Send + 'static,
{
    scan_adf_batch_with_decoded(
        config,
        output_dir,
        timeout,
        cancel,
        move |p, _| on_page_scanned(p),
        on_progress,
    )
}

/// Scans pages from an ADF directly through `libsane` and passes each decoded `DynamicImage`
/// alongside its saved PNG path.
pub fn scan_adf_batch_with_decoded<FP, FG>(
    config: &ScanJobConfig,
    output_dir: &Path,
    timeout: Duration,
    cancel: Option<Arc<AtomicBool>>,
    mut on_page_scanned: FP,
    mut on_progress: FG,
) -> Result<Vec<PathBuf>>
where
    FP: FnMut(PathBuf, Option<DynamicImage>),
    FG: FnMut(ScanProgress) + Send + 'static,
{
    std::fs::create_dir_all(output_dir)?;

    let api = lock_api()?;
    let (guard, _) = SaneDeviceGuard::open_with_airscan_retry(&api, &config.device)?;
    let mut adf_cfg = config.clone();
    adf_cfg.batch_adf = true;
    apply_scan_options(&api, guard.handle, &adf_cfg)?;
    let max_height_mm = read_br_y_max_mm(&api, guard.handle);

    let batch_start = Instant::now();
    let mut pages = Vec::new();
    let max_pages = config.max_pages.filter(|&n| n > 0);

    loop {
        if cancel.as_ref().is_some_and(|f| f.load(Ordering::Relaxed)) {
            unsafe { (api.sane_cancel)(guard.handle) };
            return Err(ScannerError::Cancelled);
        }
        if let Some(limit) = max_pages {
            if pages.len() >= limit as usize {
                break;
            }
        }
        let elapsed = batch_start.elapsed();
        if elapsed >= timeout {
            unsafe { (api.sane_cancel)(guard.handle) };
            return Err(ScannerError::ScannerTimeout(timeout.as_secs()));
        }

        let status = unsafe { (api.sane_start)(guard.handle) };
        match status {
            SANE_STATUS_GOOD => {}
            SANE_STATUS_NO_DOCS | SANE_STATUS_EOF => break,
            SANE_STATUS_CANCELLED => {
                unsafe { (api.sane_cancel)(guard.handle) };
                return Err(ScannerError::Cancelled);
            }
            err_status => {
                unsafe { (api.sane_cancel)(guard.handle) };
                if pages.is_empty() {
                    return Err(ScannerError::ScannerCommandFailed(format!(
                        "ADF sane_start failed: {}",
                        api.status_string(err_status)
                    )));
                }
                break;
            }
        }

        let page_num = pages.len() + 1;
        let remaining = timeout.saturating_sub(batch_start.elapsed());
        let img = acquire_page_image(
            &api,
            guard.handle,
            AcquireContext {
                dpi: config.dpi,
                max_height_mm,
                page_number: Some(page_num),
                timeout: remaining,
                cancel: cancel.as_ref(),
            },
            &mut on_progress,
        )?;

        let out_path = output_dir.join(format!("page_{page_num:04}.png"));
        save_fast_png(&img, &out_path)?;
        on_progress(ScanProgress {
            fraction: 1.0,
            page_number: Some(page_num),
            message: format!("ADF page {page_num} complete (100%)"),
            preview_image: None,
        });
        on_page_scanned(out_path.clone(), Some(img));
        pages.push(out_path);
    }

    unsafe { (api.sane_cancel)(guard.handle) };

    if pages.is_empty() {
        return Err(ScannerError::ScannerCommandFailed(
            "No pages were scanned from the feeder".to_string(),
        ));
    }

    Ok(pages)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_point_conversion_round_trips() {
        let f = f64_to_fixed(215.9);
        assert!((fixed_to_f64(f) - 215.9).abs() < 0.001);
        assert_eq!(f64_to_fixed(150.0) >> SANE_FIXED_SCALE_SHIFT, 150);
    }

    #[test]
    fn decodes_sane_rgb8_rgb16_gray8_lineart1_and_three_pass() {
        // RGB 8-bit 2x2 with 1 byte row stride padding
        let p_rgb8 = SaneFrameParams {
            format: SANE_FRAME_RGB,
            bytes_per_line: 7,
            pixels_per_line: 2,
            lines: 2,
            depth: 8,
        };
        let raw_rgb8 = vec![
            10, 20, 30, 40, 50, 60, 0, // row 0 + pad
            70, 80, 90, 100, 110, 120, 0, // row 1 + pad
        ];
        let img = decode_single_frame(&p_rgb8, &raw_rgb8).unwrap().to_rgb8();
        assert_eq!(img.dimensions(), (2, 2));
        assert_eq!(img.get_pixel(1, 1).0, [100, 110, 120]);

        // Gray 1-bit Lineart (8 pixels in 1 byte: 10100000 -> black, white, black, white...)
        let p_bw = SaneFrameParams {
            format: SANE_FRAME_GRAY,
            bytes_per_line: 1,
            pixels_per_line: 4,
            lines: 1,
            depth: 1,
        };
        let gray = decode_single_frame(&p_bw, &[0b1010_0000])
            .unwrap()
            .to_luma8();
        assert_eq!(gray.get_pixel(0, 0).0, [0]);
        assert_eq!(gray.get_pixel(1, 0).0, [255]);
        assert_eq!(gray.get_pixel(2, 0).0, [0]);
        assert_eq!(gray.get_pixel(3, 0).0, [255]);

        // 3-pass RGB8
        let p_3 = SaneFrameParams {
            format: SANE_FRAME_RED,
            bytes_per_line: 2,
            pixels_per_line: 2,
            lines: 1,
            depth: 8,
        };
        let img3 = decode_three_pass_rgb(&p_3, &[11, 12], &[21, 22], &[31, 32])
            .unwrap()
            .to_rgb8();
        assert_eq!(img3.get_pixel(0, 0).0, [11, 21, 31]);
        assert_eq!(img3.get_pixel(1, 0).0, [12, 22, 32]);
    }

    #[test]
    fn computes_progress_for_known_and_unknown_line_counts() {
        let known = SaneFrameParams {
            format: SANE_FRAME_RGB,
            bytes_per_line: 1000,
            pixels_per_line: 300,
            lines: 100,
            depth: 8,
        };
        let (exp, is_exact) = estimate_expected_bytes(&known, 300, 297.0);
        assert!(is_exact);
        assert_eq!(exp, 100_000);
        assert!((compute_scan_progress(50_000, exp, true) - 0.45).abs() < 1e-4);
        assert!((compute_scan_progress(100_000, exp, true) - 0.90).abs() < 1e-4);

        let unknown = SaneFrameParams {
            format: SANE_FRAME_RGB,
            bytes_per_line: 1000,
            pixels_per_line: 300,
            lines: -1,
            depth: 8,
        };
        let (est, exact2) = estimate_expected_bytes(&unknown, 300, 254.0);
        assert!(!exact2);
        assert_eq!(est, 3_000_000);
        assert!(compute_scan_progress(3_000_000, est, false) <= 0.855 + 1e-4);
    }

    #[test]
    fn libsane_availability_check_does_not_panic() {
        let _ = is_available();
    }

    #[test]
    fn builds_progressive_preview_for_partial_frames() {
        let params = SaneFrameParams {
            format: SANE_FRAME_RGB,
            bytes_per_line: 300,
            pixels_per_line: 100,
            lines: 100,
            depth: 8,
        };
        // 25 lines out of 100 received
        let raw = vec![20u8; 300 * 25];
        let preview = build_progressive_preview(&params, &raw, 100, 100)
            .unwrap()
            .to_rgb8();
        assert_eq!(preview.dimensions(), (100, 100));
        assert_eq!(preview.get_pixel(10, 5).0, [20, 20, 20]);
        assert_eq!(preview.get_pixel(10, 80).0, [238, 240, 244]);

        let p_gray = SaneFrameParams {
            format: SANE_FRAME_GRAY,
            bytes_per_line: 64,
            pixels_per_line: 64,
            lines: -1,
            depth: 8,
        };
        let gray_prev = build_progressive_preview(&p_gray, &vec![200u8; 64 * 16], 64, 64)
            .unwrap()
            .to_rgb8();
        assert_eq!(gray_prev.dimensions(), (64, 64));
        assert_eq!(gray_prev.get_pixel(5, 5).0, [200, 200, 200]);
    }

    #[test]
    fn stdout_silencer_restores_fd_cleanly() {
        let silencer = StdoutSilencer::new();
        assert!(silencer.is_some());
        drop(silencer);
    }
}
