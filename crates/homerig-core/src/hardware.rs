//! Live readings of this computer: processor, memory, drives and graphics
//! card. A reading that is not available stays `None`; nothing is guessed.

use std::time::{Duration, Instant};

use nvml_wrapper::enum_wrappers::device::TemperatureSensor;
use nvml_wrapper::Nvml;
use serde::Serialize;
use serde_json::Value;
use sysinfo::{CpuRefreshKind, Disks, MemoryRefreshKind, RefreshKind, System};

use crate::error::{Error, Result};
#[cfg(windows)]
use crate::gpu_counters::GpuCounters;

/// Where LibreHardwareMonitor's own web server listens. Windows gives apps
/// no real processor temperature, so it is read from there.
const SENSOR_URL: &str = "http://127.0.0.1:8085/data.json";
const SENSOR_TIMEOUT: Duration = Duration::from_millis(400);

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Gpu {
    pub name: String,
    pub load_percent: Option<f32>,
    pub temperature: Option<f32>,
    pub memory_used: Option<u64>,
    pub memory_total: Option<u64>,
    pub power_watts: Option<f32>,
    pub power_limit_watts: Option<f32>,
    pub fan_percent: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Drive {
    pub name: String,
    pub read_per_second: f64,
    pub written_per_second: f64,
    pub used: u64,
    pub total: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hardware {
    pub cpu_name: String,
    pub cpu_threads: usize,
    pub cpu_percent: f32,
    pub memory_used: u64,
    pub memory_total: u64,
    pub gpus: Vec<Gpu>,
    pub drives: Vec<Drive>,
    #[serde(flatten)]
    pub sensors: Sensors,
}

/// Temperatures that need another program to read them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sensors {
    pub cpu_temperature: Option<f32>,
    pub drive_temperature: Option<f32>,
}

pub struct HardwareMonitor {
    system: System,
    disks: Disks,
    last: Instant,
    nvidia: Option<Nvml>,
    #[cfg(windows)]
    others: Option<GpuCounters>,
}

impl HardwareMonitor {
    pub fn start() -> Result<Self> {
        let failed = |e: sysinfo::Error| Error::tool(format!("This computer's readings are not available: {e}"));
        let wanted = RefreshKind::nothing().with_cpu(CpuRefreshKind::everything()).with_memory(MemoryRefreshKind::nothing().with_ram());
        Ok(Self {
            system: System::new_with_specifics(wanted).map_err(failed)?,
            disks: Disks::new_with_refreshed_list().map_err(failed)?,
            last: Instant::now(),
            // Fails on computers without an NVIDIA card, which is fine.
            nvidia: Nvml::init().ok(),
            #[cfg(windows)]
            others: GpuCounters::open(false),
        })
    }

    /// Rates cover the time since the last call.
    pub fn sample(&mut self) -> Hardware {
        self.system.refresh_cpu_usage();
        self.system.refresh_memory();
        self.disks.refresh(true);
        let seconds = self.last.elapsed().as_secs_f64().max(0.001);
        self.last = Instant::now();
        let gpus = self.gpus();
        let cpus = self.system.cpus();
        Hardware {
            cpu_name: cpus.first().map(|c| c.brand().trim().to_string()).unwrap_or_default(),
            cpu_threads: cpus.len(),
            cpu_percent: self.system.global_cpu_usage(),
            memory_used: self.system.used_memory(),
            memory_total: self.system.total_memory(),
            gpus,
            drives: self.disks.iter().map(|disk| Drive {
                name: disk.mount_point().display().to_string(),
                read_per_second: disk.usage().read_bytes as f64 / seconds,
                written_per_second: disk.usage().written_bytes as f64 / seconds,
                used: disk.total_space().saturating_sub(disk.available_space()),
                total: disk.total_space(),
            }).collect(),
            sensors: Sensors::default(),
        }
    }

    fn gpus(&mut self) -> Vec<Gpu> {
        #[allow(unused_mut)]
        let mut all = self.nvidia.as_ref().map(gpus).unwrap_or_default();
        #[cfg(windows)]
        all.extend(self.others.as_mut().map(GpuCounters::sample).unwrap_or_default());
        // The strongest card first; it is the one that runs models.
        all.sort_by_key(|gpu| std::cmp::Reverse(gpu.memory_total));
        all
    }
}

fn gpus(nvidia: &Nvml) -> Vec<Gpu> {
    let devices = (0..nvidia.device_count().unwrap_or(0)).filter_map(|index| nvidia.device_by_index(index).ok());
    let watts = |milliwatts: u32| milliwatts as f32 / 1000.0;
    devices.map(|device| {
        let memory = device.memory_info().ok();
        Gpu {
            name: device.name().unwrap_or_else(|_| "Graphics card".into()),
            load_percent: device.utilization_rates().ok().map(|u| u.gpu as f32),
            temperature: device.temperature(TemperatureSensor::Gpu).ok().map(|t| t as f32),
            memory_used: memory.as_ref().map(|m| m.used),
            memory_total: memory.as_ref().map(|m| m.total),
            power_watts: device.power_usage().ok().map(watts),
            power_limit_watts: device.enforced_power_limit().ok().map(watts),
            fan_percent: device.fan_speed(0).ok(),
        }
    }).collect()
}

/// `None` when LibreHardwareMonitor is not running or shares nothing.
pub async fn read_sensors(client: &reqwest::Client) -> Option<Sensors> {
    let response = client.get(SENSOR_URL).timeout(SENSOR_TIMEOUT).send().await.ok()?;
    let sensors = parse_sensors(&response.json().await.ok()?);
    (sensors != Sensors::default()).then_some(sensors)
}

fn parse_sensors(tree: &Value) -> Sensors {
    let cpu = temperatures(tree, "cpu", false);
    let preferred = cpu.iter().find(|(name, _)| ["Tdie", "Package", "Core Average"].iter().any(|p| name.contains(p)));
    let drives = [temperatures(tree, "nvme", false), temperatures(tree, "ssd", false), temperatures(tree, "hdd", false)].concat();
    Sensors {
        cpu_temperature: preferred.or(cpu.first()).map(|(_, degrees)| *degrees),
        drive_temperature: drives.iter().map(|(_, degrees)| *degrees).reduce(f32::max),
    }
}

/// The temperatures below the devices whose icon is `icon`.
fn temperatures(node: &Value, icon: &str, inside: bool) -> Vec<(String, f32)> {
    let image = node["ImageURL"].as_str().unwrap_or_default();
    let inside = inside || image.ends_with(&format!("/{icon}.png"));
    let own = inside.then(|| {
        let degrees = node["Value"].as_str()?.strip_suffix("°C")?.trim().replace(',', ".").parse().ok()?;
        Some((node["Text"].as_str()?.to_string(), degrees))
    });
    let children = node["Children"].as_array().into_iter().flatten().flat_map(|child| temperatures(child, icon, inside));
    own.flatten().into_iter().chain(children).collect()
}

/// Whether a program is running, by the start of its file name.
pub fn is_running(name: &str) -> bool {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
    // Not knowing counts as no.
    let Ok(mut system) = System::new() else { return false };
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    system.processes().values().any(|p| p.name().to_string_lossy().starts_with(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_this_computer() {
        let hardware = HardwareMonitor::start().unwrap().sample();
        assert!(hardware.memory_total > 0 && hardware.memory_used <= hardware.memory_total);
        assert!(hardware.cpu_threads > 0);
        assert_eq!(hardware.sensors, Sensors::default(), "never made up");
    }

    #[test]
    fn finds_the_processor_temperature_in_the_sensor_tree() {
        let sensor = |name: &str, value: &str| json!({ "Text": name, "Value": value, "Children": [] });
        let tree = json!({ "Children": [
            { "Text": "Card", "ImageURL": "images_icon/nvidia.png", "Children": [sensor("GPU Core", "70.0 °C")] },
            { "Text": "Processor", "ImageURL": "images_icon/cpu.png", "Children": [
                sensor("Core #1", "4200 MHz"), sensor("CCD1", "50.5 °C"), sensor("Core (Tctl/Tdie)", "61,3 °C") ] },
            { "Text": "Drive", "ImageURL": "images_icon/hdd.png", "Children": [sensor("Temperature", "44.0 °C")] },
        ] });
        assert_eq!(parse_sensors(&tree), Sensors { cpu_temperature: Some(61.3), drive_temperature: Some(44.0) });
        assert_eq!(parse_sensors(&json!({})), Sensors::default());
    }
}
