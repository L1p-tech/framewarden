//! Live power draw and temperature of the AMD graphics card from amdgpu's hwmon.

use std::fs;
use std::path::{Path, PathBuf};

pub struct Gpu {
    device: PathBuf,
    hwmon: PathBuf,
}

pub struct Reading {
    pub watts: f64,
    pub celsius: f64,
    /// How busy the card was in percent, when the driver reports it.
    pub busy: Option<f64>,
}

impl Gpu {
    /// Picks the amdgpu card with the most VRAM, which skips the Ryzen iGPU.
    pub fn detect() -> Option<Gpu> {
        fs::read_dir("/sys/class/drm")
            .ok()?
            .flatten()
            .filter_map(|e| {
                let dev = e.path().join("device");
                let vram = read_num(&dev.join("mem_info_vram_total"))?;
                let hwmon = fs::read_dir(dev.join("hwmon"))
                    .ok()?
                    .flatten()
                    .map(|h| h.path())
                    .find(|h| fs::read_to_string(h.join("name")).is_ok_and(|n| n.trim() == "amdgpu"))?;
                Some((vram, dev, hwmon))
            })
            .max_by_key(|(vram, _, _)| *vram)
            .map(|(_, device, hwmon)| Gpu { device, hwmon })
    }

    /// Board power (microwatts) and edge temperature (millidegrees).
    pub fn read(&self) -> Option<Reading> {
        let micro_watts = read_num(&self.hwmon.join("power1_average")).or_else(|| read_num(&self.hwmon.join("power1_input")))?;
        let milli_celsius = read_num(&self.hwmon.join("temp1_input"))?;
        Some(Reading {
            watts: micro_watts as f64 / 1e6,
            celsius: milli_celsius as f64 / 1000.0,
            busy: read_num(&self.device.join("gpu_busy_percent")).map(|b| b as f64),
        })
    }
}

fn read_num(path: &Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}
