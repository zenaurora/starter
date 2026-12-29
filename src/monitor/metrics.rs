use super::hardware::{self, Battery, Gpu};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};
use sysinfo::{Networks, System};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rate {
    pub read: u64,
    pub write: u64,
}

impl Rate {
    fn per_second(self, elapsed: Duration) -> Self {
        let seconds = elapsed.as_secs_f64().max(0.001);
        Self {
            read: (self.read as f64 / seconds).round() as u64,
            write: (self.write as f64 / seconds).round() as u64,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Metrics {
    pub gpu: Option<Gpu>,
    pub battery: Option<Battery>,
    pub thermal: &'static str,
    pub low_power: bool,
    pub pressure: Option<&'static str>,
    pub swap: u64,
    pub compressed: Option<u64>,
    pub wired: Option<u64>,
    pub cpu_cores: Vec<f32>,
    pub uptime: Option<u64>,
    pub network: Option<Rate>,
    pub disk_io: Option<Rate>,
    pub process_count: usize,
}

pub(super) struct Counters {
    last: Instant,
    networks: Option<Networks>,
    disks: BTreeMap<u64, (u64, u64)>,
}

impl Counters {
    pub(super) fn new() -> Self {
        Self {
            networks: Networks::new_with_refreshed_list().ok(),
            disks: hardware::disks().collect(),
            last: Instant::now(),
        }
    }

    pub(super) fn read(&mut self, system: &System) -> Metrics {
        let elapsed = self.last.elapsed();
        self.last = Instant::now();
        let network = self.networks.as_mut().and_then(|networks| {
            networks.refresh(true);
            // Physical Wi-Fi/Ethernet/USB interfaces. Exclude loopback,
            // tunnels and bridges to avoid counting VPN traffic twice.
            networks
                .iter()
                .filter(|(name, _)| name.as_encoded_bytes().starts_with(b"en"))
                .map(|(_, data)| Rate {
                    read: data.received(),
                    write: data.transmitted(),
                })
                .reduce(|a, b| Rate {
                    read: a.read.saturating_add(b.read),
                    write: a.write.saturating_add(b.write),
                })
                .map(|bytes| bytes.per_second(elapsed))
        });
        let next = hardware::disks().collect();
        let disk_io = disk_rate(&self.disks, &next, elapsed);
        self.disks = next;
        let (thermal, low_power) = hardware::power();
        let pages = hardware::memory_pages();
        Metrics {
            gpu: hardware::gpu(),
            battery: hardware::battery(),
            thermal,
            low_power,
            pressure: hardware::memory_pressure(),
            swap: system.used_swap(),
            compressed: pages.map(|p| p.0),
            wired: pages.map(|p| p.1),
            cpu_cores: system
                .cpus()
                .iter()
                .map(|c| c.usage().clamp(0., 100.))
                .collect(),
            uptime: System::uptime().ok(),
            network,
            disk_io,
            process_count: system.processes().len(),
        }
    }
}

fn disk_rate(
    previous: &BTreeMap<u64, (u64, u64)>,
    current: &BTreeMap<u64, (u64, u64)>,
    elapsed: Duration,
) -> Option<Rate> {
    let mut delta = None;
    for (id, &(read, write)) in current {
        if let Some(&(old_read, old_write)) = previous.get(id) {
            let total = delta.get_or_insert(Rate::default());
            total.read = total.read.saturating_add(read.saturating_sub(old_read));
            total.write = total.write.saturating_add(write.saturating_sub(old_write));
        }
    }
    delta.map(|bytes| bytes.per_second(elapsed))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rates_ignore_new_and_reset_devices_and_use_elapsed_time() {
        let before = BTreeMap::from([(1, (40, 250)), (2, (90, 4))]);
        let after = BTreeMap::from([(1, (70, 2)), (2, (100, 104)), (3, (1000000, 500))]);
        assert_eq!(
            disk_rate(&before, &after, Duration::from_secs(2)),
            Some(Rate {
                read: 20,
                write: 50
            })
        );
        assert_eq!(
            disk_rate(&BTreeMap::new(), &after, Duration::from_secs(1)),
            None
        );
    }
}
