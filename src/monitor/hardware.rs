//! Read selected properties only. Driver keys vary across machines and OS
//! versions, so an absent or unexpected value remains unavailable.
use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_foundation::{NSProcessInfo, NSProcessInfoThermalState as Thermal};
use objc2_io_kit::{
    IOIteratorNext, IOObjectRelease, IORegistryEntryCreateCFProperty, IOServiceGetMatchingServices,
    IOServiceMatching,
};
use std::{ffi::CStr, sync::LazyLock};

#[derive(Clone, Debug, Default)]
pub struct Gpu {
    pub model: Option<String>,
    pub cores: Option<u64>,
    pub utilization: Option<u64>,
    pub renderer: Option<u64>,
    pub tiler: Option<u64>,
    pub shared_memory: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct Battery {
    pub percent: u64,
    pub state: &'static str,
    pub cycles: Option<u64>,
}

struct Object(u32);
impl Drop for Object {
    fn drop(&mut self) {
        IOObjectRelease(self.0);
    }
}

impl Object {
    fn property(&self, name: &'static str) -> Option<CFRetained<CFType>> {
        let key = CFString::from_static_str(name);
        // SAFETY: the registry handle and key live through this call. The
        // Create result owns one reference, managed by CFRetained.
        unsafe { IORegistryEntryCreateCFProperty(self.0, Some(&key), None, 0) }
    }

    fn number(&self, name: &'static str) -> Option<u64> {
        number(&*self.property(name)?)
    }

    fn flag(&self, name: &'static str) -> Option<bool> {
        Some(self.property(name)?.downcast_ref::<CFBoolean>()?.as_bool())
    }
}

fn services(class: &'static CStr) -> impl Iterator<Item = Object> {
    let mut port = 0;
    // SAFETY: class is NUL terminated. The matching API consumes the
    // dictionary and writes the iterator to the supplied port.
    let iterator = unsafe {
        IOServiceMatching(class.as_ptr()).and_then(|dict| {
            let status = IOServiceGetMatchingServices(0, Some(CFRetained::from(&dict)), &mut port);
            (status == libc::KERN_SUCCESS && port != 0).then(|| Object(port))
        })
    };
    std::iter::from_fn(move || {
        let service = IOIteratorNext(iterator.as_ref()?.0);
        (service != 0).then(|| Object(service))
    })
}

fn number(value: &CFType) -> Option<u64> {
    value.downcast_ref::<CFNumber>()?.as_i64()?.try_into().ok()
}

fn stat(stats: &CFDictionary, key: &'static str) -> Option<u64> {
    // SAFETY: IORegistry property-list dictionaries use string keys and
    // CF property-list values. Check the actual number type before conversion.
    let stats = unsafe { stats.cast_unchecked::<CFString, CFType>() };
    number(&*stats.get(&CFString::from_static_str(key))?)
}

pub(super) fn gpu() -> Option<Gpu> {
    services(c"IOAccelerator")
        .filter_map(|service| {
            let stats = service
                .property("PerformanceStatistics")?
                .downcast::<CFDictionary>()
                .ok()?;
            let percentage = |key| stat(&stats, key).filter(|v| *v <= 100);
            Some(Gpu {
                model: service
                    .property("model")
                    .and_then(|v| v.downcast::<CFString>().ok())
                    .map(|s| s.to_string()),
                cores: service.number("gpu-core-count"),
                utilization: percentage("Device Utilization %")
                    .or_else(|| stat(&stats, "GPU Core Utilization").filter(|v| *v <= 100)),
                renderer: percentage("Renderer Utilization %"),
                tiler: percentage("Tiler Utilization %"),
                shared_memory: stat(&stats, "In use system memory"),
            })
        })
        .max_by_key(|gpu| gpu.utilization)
}

// Keep a separate baseline per driver. Hot-plugging a disk must not turn its
// cumulative counters into a burst of traffic in the first sample.
pub(super) fn disks() -> impl Iterator<Item = (u64, (u64, u64))> {
    services(c"IOBlockStorageDriver").filter_map(|service| {
        let stats = service
            .property("Statistics")?
            .downcast::<CFDictionary>()
            .ok()?;
        let mut id = 0;
        // SAFETY: id is writable and service holds a live registry entry.
        if unsafe { objc2_io_kit::IORegistryEntryGetRegistryEntryID(service.0, &mut id) } != 0 {
            return None;
        }
        Some((
            id,
            (
                stat(&stats, "Bytes (Read)")?,
                stat(&stats, "Bytes (Write)")?,
            ),
        ))
    })
}

pub(super) fn battery() -> Option<Battery> {
    let battery = services(c"AppleSmartBattery").next()?;
    let current = battery.number("CurrentCapacity")?;
    let max = battery.number("MaxCapacity")?;
    if max == 0 || current > max {
        return None;
    }
    Some(Battery {
        percent: (current as f64 * 100. / max as f64).round() as u64,
        state: match (
            battery.flag("ExternalConnected"),
            battery.flag("IsCharging"),
            battery.flag("FullyCharged"),
        ) {
            (_, Some(true), _) => "充电中",
            (Some(true), _, Some(true)) => "已充满",
            (Some(true), _, _) => "外接电源",
            (Some(false), _, _) => "电池供电",
            _ => "电池",
        },
        cycles: battery.number("CycleCount"),
    })
}

pub(super) fn memory_pressure() -> Option<&'static str> {
    let mut level = 0i32;
    let mut size = size_of_val(&level);
    // SAFETY: read a single integer into the supplied buffer, with no new value.
    let status = unsafe {
        libc::sysctlbyname(
            c"kern.memorystatus_vm_pressure_level".as_ptr(),
            (&raw mut level).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if status != 0 || size != size_of_val(&level) {
        return None;
    }
    match level {
        1 => Some("正常"),
        2 => Some("偏高"),
        4 => Some("紧张"),
        _ => None,
    }
}

pub(super) fn memory_pages() -> Option<(u64, u64)> {
    // Keep one process-lifetime host send right, not a new right per sample.
    static HOST: LazyLock<libc::mach_port_t> =
        LazyLock::new(|| unsafe { mach2::mach_init::mach_host_self() });
    let mut count = libc::HOST_VM_INFO64_COUNT;
    // SAFETY: vm_statistics64 is an integer record. Zero all fields for
    // kernels that return an earlier (shorter) version of the structure.
    let mut vm: libc::vm_statistics64 = unsafe { std::mem::zeroed() };
    let result = unsafe {
        libc::host_statistics64(
            *HOST,
            libc::HOST_VM_INFO64,
            (&raw mut vm).cast(),
            &mut count,
        )
    };
    if result != libc::KERN_SUCCESS {
        return None;
    }
    let page = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok()?;
    Some((
        vm.compressor_page_count as u64 * page,
        vm.wire_count as u64 * page,
    ))
}

pub(super) fn power() -> (&'static str, bool) {
    let process = NSProcessInfo::processInfo();
    let thermal = match process.thermalState() {
        Thermal::Nominal => "正常",
        Thermal::Fair => "温热",
        Thermal::Serious => "偏高",
        Thermal::Critical => "过热",
        _ => "未知",
    };
    (thermal, process.isLowPowerModeEnabled())
}
