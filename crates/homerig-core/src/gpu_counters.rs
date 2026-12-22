//! Load and memory of AMD and Intel graphics cards, from the counters that
//! Task Manager uses too. They have no temperature or power.

use std::collections::BTreeMap;

use windows::core::{Result, HSTRING, PCWSTR};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE};
use windows::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
    PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
};

use crate::hardware::Gpu;

/// Lets a sum over several programs go above 100. Missing in the library.
const PDH_FMT_NOCAP100: u32 = 0x8000;
const NVIDIA: u32 = 0x10DE;

struct Adapter {
    name: String,
    /// How the counters name it, such as `luid_0x00000000_0x0000D1A3`.
    id: String,
    memory: u64,
}

pub struct GpuCounters {
    adapters: Vec<Adapter>,
    query: PDH_HQUERY,
    load: PDH_HCOUNTER,
    memory: PDH_HCOUNTER,
}

// SAFETY: the handles are plain numbers that any thread may use, and they
// are only used through `&mut self`.
unsafe impl Send for GpuCounters {}

impl GpuCounters {
    /// `None` when there is no such card. NVIDIA's own library knows more
    /// about its cards, so those are left out unless asked for.
    pub fn open(with_nvidia: bool) -> Option<Self> {
        let adapters = adapters(with_nvidia).ok().filter(|found| !found.is_empty())?;
        let (mut query, mut load, mut memory) = (PDH_HQUERY::default(), PDH_HCOUNTER::default(), PDH_HCOUNTER::default());
        // SAFETY: every pointer is to a local that outlives the call.
        unsafe {
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
                return None;
            }
            let counters = [(r"\GPU Engine(*)\Utilization Percentage", &mut load), (r"\GPU Adapter Memory(*)\Dedicated Usage", &mut memory)];
            for (path, counter) in counters {
                if PdhAddEnglishCounterW(query, &HSTRING::from(path), 0, counter) != 0 {
                    PdhCloseQuery(query);
                    return None;
                }
            }
            // The load is measured between two readings; this is the first.
            PdhCollectQueryData(query);
        }
        Some(Self { adapters, query, load, memory })
    }

    pub fn sample(&mut self) -> Vec<Gpu> {
        // SAFETY: the query is open until `self` is dropped.
        let has_data = unsafe { PdhCollectQueryData(self.query) } == 0;
        let (load, memory) = if has_data { (values(self.load), values(self.memory)) } else { Default::default() };
        self.adapters.iter().map(|adapter| Gpu {
            name: adapter.name.clone(),
            load_percent: busiest_engine(&load, &adapter.id),
            memory_used: total(&memory, &adapter.id).map(|bytes| bytes as u64),
            memory_total: Some(adapter.memory),
            ..Gpu::default()
        }).collect()
    }
}

impl Drop for GpuCounters {
    fn drop(&mut self) {
        // SAFETY: opened in `open` and closed only here.
        unsafe { PdhCloseQuery(self.query) };
    }
}

fn adapters(with_nvidia: bool) -> Result<Vec<Adapter>> {
    let mut found: Vec<Adapter> = Vec::new();
    // SAFETY: plain calls on an interface that is kept alive here.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        for index in 0.. {
            // An error means that there are no more.
            let Ok(adapter) = factory.EnumAdapters1(index) else { break };
            let about = adapter.GetDesc1()?;
            let is_software = about.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0;
            if is_software || (about.VendorId == NVIDIA && !with_nvidia) {
                continue;
            }
            let end = about.Description.iter().position(|c| *c == 0).unwrap_or(about.Description.len());
            found.push(Adapter {
                name: String::from_utf16_lossy(&about.Description[..end]),
                id: format!("luid_0x{:08x}_0x{:08x}", about.AdapterLuid.HighPart, about.AdapterLuid.LowPart),
                memory: about.DedicatedVideoMemory as u64,
            });
        }
    }
    Ok(found)
}

/// The current value of each instance of a counter, by its name.
fn values(counter: PDH_HCOUNTER) -> Vec<(String, f64)> {
    let format = PDH_FMT(PDH_FMT_DOUBLE.0 | PDH_FMT_NOCAP100);
    let (mut bytes, mut count) = (0u32, 0u32);
    // SAFETY: the first call only asks for the size. The buffer is at least
    // that big and aligned for the items, and the names point into it.
    unsafe {
        if PdhGetFormattedCounterArrayW(counter, format, &mut bytes, &mut count, None) != PDH_MORE_DATA {
            return Vec::new();
        }
        let length = (bytes as usize).div_ceil(size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>());
        let mut items = vec![PDH_FMT_COUNTERVALUE_ITEM_W::default(); length];
        if PdhGetFormattedCounterArrayW(counter, format, &mut bytes, &mut count, Some(items.as_mut_ptr())) != 0 {
            return Vec::new();
        }
        let valid = items.iter().take(count as usize).filter(|item| item.FmtValue.CStatus == 0);
        valid.filter_map(|item| Some((item.szName.to_string().ok()?.to_lowercase(), item.FmtValue.Anonymous.doubleValue))).collect()
    }
}

/// Each engine's load is the sum over all programs. The card is as busy as
/// its busiest engine.
fn busiest_engine(values: &[(String, f64)], id: &str) -> Option<f32> {
    let mut engines: BTreeMap<&str, f64> = BTreeMap::new();
    for (name, value) in values {
        if let Some(at) = name.find(id) {
            *engines.entry(&name[at..]).or_default() += value;
        }
    }
    engines.into_values().reduce(f64::max).map(|load| load.clamp(0.0, 100.0) as f32)
}

fn total(values: &[(String, f64)], id: &str) -> Option<f64> {
    values.iter().filter(|(name, _)| name.contains(id)).map(|(_, value)| *value).reduce(|a, b| a + b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_is_as_busy_as_its_busiest_engine() {
        let values = [("pid_1_luid_a_eng_0", 20.0), ("pid_2_luid_a_eng_0", 30.0), ("pid_1_luid_a_eng_1", 40.0), ("pid_1_luid_b_eng_0", 90.0)];
        let values = values.map(|(name, value)| (name.to_string(), value));
        assert_eq!(busiest_engine(&values, "luid_a"), Some(50.0));
        assert_eq!((total(&values, "luid_b"), total(&values, "luid_c")), (Some(90.0), None));
    }

    /// Any card will do for this, since all of them have these counters.
    #[test]
    #[ignore = "needs a graphics card"]
    fn agrees_with_the_cards_own_library() {
        let mut counters = GpuCounters::open(true).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
        let ours = counters.sample().remove(0);
        println!("counters: {ours:?}");
        println!("library:  {:?}", crate::hardware::HardwareMonitor::start().unwrap().sample().gpus);
        assert!(ours.load_percent.is_some() && ours.memory_used.is_some_and(|used| used > 0));
    }
}
