mod drm;

use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::fs;
use std::path::{Path, PathBuf};

use ash::vk;
use libloading::Library;

use crate::launcher::OverlaySettings;

use super::telemetry::Metrics;
use drm::DrmClients;

pub struct GpuSensors {
    sysfs: Option<Sysfs>,
    nvidia_pci: Option<CString>,
    nvidia: Option<Nvml>,
    drm: DrmClients,
}

struct Sysfs {
    device: PathBuf,
    temperature: Option<PathBuf>,
}

impl GpuSensors {
    pub fn for_vulkan_device(instance: &ash::Instance, physical: vk::PhysicalDevice) -> Option<Self> {
        let extensions = unsafe { instance.enumerate_device_extension_properties(physical) }.ok()?;
        let supports = |name: &CStr| {
            extensions
                .iter()
                .any(|extension| extension.extension_name_as_c_str().ok() == Some(name))
        };
        let vendor = unsafe { instance.get_physical_device_properties(physical) }.vendor_id;
        let mut nodes = Vec::new();
        if supports(ash::ext::physical_device_drm::NAME) {
            let mut drm = vk::PhysicalDeviceDrmPropertiesEXT::default();
            let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut drm);
            unsafe { instance.get_physical_device_properties2(physical, &mut properties) };
            for (available, major, minor) in [
                (drm.has_render, drm.render_major, drm.render_minor),
                (drm.has_primary, drm.primary_major, drm.primary_minor),
            ] {
                if available == vk::TRUE {
                    nodes.push(libc::makedev(major as u32, minor as u32));
                }
            }
        }
        let pci = if supports(ash::ext::pci_bus_info::NAME) {
            let mut pci = vk::PhysicalDevicePCIBusInfoPropertiesEXT::default();
            let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut pci);
            unsafe { instance.get_physical_device_properties2(physical, &mut properties) };
            Some(format!(
                "{:04x}:{:02x}:{:02x}.{:x}",
                pci.pci_domain, pci.pci_bus, pci.pci_device, pci.pci_function
            ))
        } else {
            None
        };
        if nodes.is_empty() && pci.is_none() {
            return None;
        }
        let device = nodes
            .iter()
            .find_map(|&node| fs::canonicalize(format!("/sys/dev/char/{}:{}/device", libc::major(node), libc::minor(node))).ok())
            .or_else(|| fs::canonicalize(Path::new("/sys/bus/pci/devices").join(pci.as_ref()?)).ok());
        let nvidia_pci = if vendor == 0x10de {
            pci.as_deref().and_then(|pci| {
                let (domain, slot) = pci.split_once(':')?;
                CString::new(format!("{domain:0>8}:{slot}")).ok()
            })
        } else {
            None
        };
        Some(Self {
            sysfs: device.map(Sysfs::new),
            nvidia_pci,
            nvidia: None,
            drm: DrmClients::new(nodes, pci),
        })
    }

    pub fn pause(&mut self) {
        self.drm.clear();
    }

    pub fn sample(&mut self, settings: OverlaySettings, metrics: &mut Metrics) {
        if !settings.enabled || !(settings.gpu || settings.vram || settings.gpu_temperature) {
            self.pause();
            return;
        }
        if let Some(pci) = self.nvidia_pci.take() {
            self.nvidia = Nvml::open(&pci);
        }
        if let Some(gpu) = &self.nvidia {
            if settings.gpu {
                metrics.gpu = gpu.load();
            }
            if settings.vram {
                metrics.vram = gpu.memory();
            }
            if settings.gpu_temperature {
                metrics.gpu_temperature = gpu.temperature();
            }
        }
        if let Some(gpu) = &self.sysfs {
            if settings.gpu && metrics.gpu.is_none() {
                metrics.gpu = read_number(&gpu.device.join("gpu_busy_percent"));
            }
            if settings.vram && metrics.vram.is_none() {
                metrics.vram = read_number(&gpu.device.join("mem_info_vram_used"));
            }
            if settings.gpu_temperature && metrics.gpu_temperature.is_none() {
                metrics.gpu_temperature = gpu
                    .temperature
                    .as_deref()
                    .and_then(read_number::<i64>)
                    .map(|value| value as f64 / 1000.0);
            }
        }
        let (load, memory) = self
            .drm
            .sample(settings.gpu && metrics.gpu.is_none(), settings.vram && metrics.vram.is_none());
        if let Some(load) = load {
            metrics.gpu = Some(load);
            metrics.process_gpu = true;
        }
        if let Some(memory) = memory {
            metrics.vram = Some(memory);
            metrics.process_vram = true;
        }
    }
}

impl Sysfs {
    fn new(device: PathBuf) -> Self {
        let temperature = fs::read_dir(device.join("hwmon")).ok().and_then(|sensors| {
            sensors
                .flatten()
                .map(|sensor| sensor.path().join("temp1_input"))
                .find(|path| path.is_file())
        });
        Self { device, temperature }
    }
}

fn read_number<T: std::str::FromStr>(path: &Path) -> Option<T> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

#[repr(C)]
#[derive(Default)]
struct Utilization {
    gpu: c_uint,
    memory: c_uint,
}

#[repr(C)]
#[derive(Default)]
struct Memory {
    total: u64,
    free: u64,
    used: u64,
}

type Device = *mut c_void;

struct Nvml {
    _library: Library,
    device: Device,
    shutdown: unsafe extern "C" fn() -> c_int,
    utilization: unsafe extern "C" fn(Device, *mut Utilization) -> c_int,
    memory: unsafe extern "C" fn(Device, *mut Memory) -> c_int,
    temperature: unsafe extern "C" fn(Device, c_uint, *mut c_uint) -> c_int,
}

impl Nvml {
    fn open(pci: &CStr) -> Option<Self> {
        let library = unsafe { Library::new("libnvidia-ml.so.1") }.ok()?;
        unsafe {
            let init = *library.get::<unsafe extern "C" fn() -> c_int>(b"nvmlInit_v2").ok()?;
            let find = *library
                .get::<unsafe extern "C" fn(*const c_char, *mut Device) -> c_int>(b"nvmlDeviceGetHandleByPciBusId_v2")
                .ok()?;
            let shutdown = *library.get(b"nvmlShutdown").ok()?;
            let utilization = *library.get(b"nvmlDeviceGetUtilizationRates").ok()?;
            let memory = *library.get(b"nvmlDeviceGetMemoryInfo").ok()?;
            let temperature = *library.get(b"nvmlDeviceGetTemperature").ok()?;
            if init() != 0 {
                return None;
            }
            let mut nvml = Self {
                _library: library,
                device: std::ptr::null_mut(),
                shutdown,
                utilization,
                memory,
                temperature,
            };
            (find(pci.as_ptr(), &mut nvml.device) == 0).then_some(nvml)
        }
    }

    fn load(&self) -> Option<u64> {
        let mut value = Utilization::default();
        (unsafe { (self.utilization)(self.device, &mut value) } == 0).then_some(u64::from(value.gpu))
    }

    fn memory(&self) -> Option<u64> {
        let mut value = Memory::default();
        (unsafe { (self.memory)(self.device, &mut value) } == 0).then_some(value.used)
    }

    fn temperature(&self) -> Option<f64> {
        let mut value = 0;
        let gpu_sensor = 0;
        (unsafe { (self.temperature)(self.device, gpu_sensor, &mut value) } == 0).then_some(f64::from(value))
    }
}

impl Drop for Nvml {
    fn drop(&mut self) {
        unsafe { (self.shutdown)() };
    }
}
