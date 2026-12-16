use std::collections::HashMap;
use std::sync::Mutex;

use windows::core::w;
use windows::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhOpenQueryW, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_MORE_DATA,
};

/// Stateful Windows PDH `GPU Engine` utilization sampler.
///
/// Key engineering & efficiency properties:
/// 1. Only opens a PDH query when at least one Roblox PID is actively tracked.
/// 2. Requires two consecutive `PdhCollectQueryData` samples before reporting rate counters
///    (never fabricates `0.0%` on the initial priming sample — returns `None` until primed).
/// 3. Immediately closes and releases the PDH handle (`PdhCloseQuery`) when `hibernate()` is
///    called at zero active sessions so idle CPU remains ~0.0%.
pub struct GpuEngineSampler {
    inner: Mutex<GpuSamplerInner>,
}

struct GpuSamplerInner {
    query_handle: isize,
    counter_handle: isize,
    primed: bool,
    permanently_unavailable: bool,
}

impl Default for GpuEngineSampler {
    fn default() -> Self {
        Self::new()
    }
}

impl GpuEngineSampler {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(GpuSamplerInner {
                query_handle: 0,
                counter_handle: 0,
                primed: false,
                permanently_unavailable: false,
            }),
        }
    }

    pub fn sample_for_pids(&self, target_pids: &[u32]) -> Option<HashMap<u32, f32>> {
        if target_pids.is_empty() {
            self.hibernate();
            return Some(HashMap::new());
        }

        let Ok(mut guard) = self.inner.lock() else {
            return None;
        };

        if guard.permanently_unavailable {
            return None;
        }

        if guard.query_handle == 0 {
            let mut query: isize = 0;
            // SAFETY: `PdhOpenQueryW` writes a PDH_HQUERY (`isize`) into `query`.
            let status = unsafe { PdhOpenQueryW(None, 0, &mut query) };
            if status != 0 || query == 0 {
                guard.permanently_unavailable = true;
                return None;
            }

            let mut counter: isize = 0;
            // SAFETY: Adds English wildcard counter independent of OS UI locale.
            let add_status = unsafe {
                PdhAddEnglishCounterW(
                    query,
                    w!("\\GPU Engine(*)\\Utilization Percentage"),
                    0,
                    &mut counter,
                )
            };
            if add_status != 0 || counter == 0 {
                // SAFETY: `query` was opened above and is closed immediately on failure.
                unsafe {
                    let _ = PdhCloseQuery(query);
                }
                guard.permanently_unavailable = true;
                return None;
            }

            // First priming collection required by PDH rate counters.
            // SAFETY: `query` is a valid PDH query handle.
            let _ = unsafe { PdhCollectQueryData(query) };
            guard.query_handle = query;
            guard.counter_handle = counter;
            guard.primed = false;
            return None;
        }

        // Collect fresh data point.
        // SAFETY: `guard.query_handle` is a live PDH query protected by `self.inner` mutex.
        let collect_status = unsafe { PdhCollectQueryData(guard.query_handle) };
        if collect_status != 0 {
            return None;
        }

        let mut buffer_bytes: u32 = 0;
        let mut item_count: u32 = 0;
        // SAFETY: First call with `None` queries required byte buffer size (`PDH_MORE_DATA`).
        let size_status = unsafe {
            PdhGetFormattedCounterArrayW(
                guard.counter_handle,
                PDH_FMT_DOUBLE,
                &mut buffer_bytes,
                &mut item_count,
                None,
            )
        };

        if size_status != PDH_MORE_DATA && size_status != 0 {
            guard.primed = true;
            return Some(HashMap::new());
        }
        if buffer_bytes == 0 || item_count == 0 {
            return Some(HashMap::new());
        }

        // Allocate 8-byte aligned backing storage for `PDH_FMT_COUNTERVALUE_ITEM_W` + trailing UTF-16 strings.
        let u64_len = (buffer_bytes as usize).div_ceil(8) + 8;
        let mut aligned_buf = vec![0u64; u64_len];
        let mut actual_bytes = (u64_len * 8) as u32;
        let items_ptr = aligned_buf
            .as_mut_ptr()
            .cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();

        // SAFETY: `items_ptr` points to 8-byte aligned memory of `actual_bytes >= buffer_bytes`.
        let fmt_status = unsafe {
            PdhGetFormattedCounterArrayW(
                guard.counter_handle,
                PDH_FMT_DOUBLE,
                &mut actual_bytes,
                &mut item_count,
                Some(items_ptr),
            )
        };
        if fmt_status != 0 {
            return None;
        }

        guard.primed = true;
        let mut totals: HashMap<u32, f32> = HashMap::new();
        for &pid in target_pids {
            totals.insert(pid, 0.0);
        }

        // SAFETY: `PdhGetFormattedCounterArrayW` succeeded and populated `item_count` valid items
        // inside `aligned_buf`, with each `szName` null-terminated inside the same buffer.
        let items = unsafe { std::slice::from_raw_parts(items_ptr, item_count as usize) };
        for item in items {
            if item.szName.is_null() {
                continue;
            }
            // SAFETY: `szName` is a valid null-terminated UTF-16 string inside `aligned_buf`.
            let name = unsafe { item.szName.to_string().unwrap_or_default() };
            if let Some(pid) = parse_pid_from_gpu_engine_instance(&name) {
                if let Some(acc) = totals.get_mut(&pid) {
                    // SAFETY: Requested `PDH_FMT_DOUBLE`, so union field `doubleValue` is active.
                    let val = unsafe { item.FmtValue.Anonymous.doubleValue } as f32;
                    if val.is_finite() && val > 0.0 {
                        *acc = (*acc + val).clamp(0.0, 100.0);
                    }
                }
            }
        }

        Some(totals)
    }

    pub fn hibernate(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            if guard.query_handle != 0 {
                // SAFETY: `guard.query_handle` is owned exclusively and reset to 0 immediately.
                unsafe {
                    let _ = PdhCloseQuery(guard.query_handle);
                }
                guard.query_handle = 0;
                guard.counter_handle = 0;
                guard.primed = false;
            }
        }
    }
}

impl Drop for GpuEngineSampler {
    fn drop(&mut self) {
        self.hibernate();
    }
}

/// Extracts `1234` from PDH GPU Engine instance names such as `pid_1234_luid_0x00000000_0x00012345_phys_0_eng_0_engtype_3D`.
pub fn parse_pid_from_gpu_engine_instance(instance_name: &str) -> Option<u32> {
    let lower = instance_name.to_ascii_lowercase();
    let after_prefix = lower.strip_prefix("pid_")?;
    let digits: String = after_prefix
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse::<u32>().ok()
    }
}
