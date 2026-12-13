use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::time::Instant;

pub(super) struct DrmClients {
    nodes: Vec<u64>,
    pci: Option<String>,
    previous: HashMap<u64, HashMap<String, Engine>>,
    sampled_at: Option<Instant>,
}

#[derive(Default)]
struct Engine {
    busy_ns: Option<u64>,
    busy_cycles: Option<u64>,
    total_cycles: Option<u64>,
    capacity: Option<u64>,
}

impl Engine {
    fn utilization(&mut self, previous: &Self, elapsed_ns: f64) -> Option<f64> {
        let capacity = self.capacity.unwrap_or(1).max(1) as f64;
        if let Some((busy, total)) =
            counter_delta(&mut self.busy_cycles, previous.busy_cycles).zip(counter_delta(&mut self.total_cycles, previous.total_cycles))
            && total > 0
        {
            return Some(busy as f64 / total as f64 / capacity);
        }
        counter_delta(&mut self.busy_ns, previous.busy_ns)
            .filter(|_| elapsed_ns > 0.0)
            .map(|busy| busy as f64 / elapsed_ns / capacity)
    }
}

fn counter_delta(current: &mut Option<u64>, previous: Option<u64>) -> Option<u64> {
    let previous = previous?;
    let value = current.as_mut()?;
    let delta = value.saturating_sub(previous);
    *value = (*value).max(previous);
    Some(delta)
}

struct Client<'a> {
    id: u64,
    pci: Option<&'a str>,
    engines: HashMap<String, Engine>,
    local_memory: Option<u64>,
}

impl<'a> Client<'a> {
    fn parse(text: &'a str, load: bool, memory: bool) -> Option<Self> {
        let mut id = None;
        let mut pci = None;
        let mut engines: HashMap<String, Engine> = HashMap::new();
        let mut local_memory = None::<u64>;
        for (name, value) in text.lines().filter_map(|line| line.split_once(':')) {
            let mut values = value.split_whitespace();
            let Some(number) = values.next() else { continue };
            if name == "drm-pdev" {
                pci = Some(number);
                continue;
            }
            let Ok(number) = number.parse::<u64>() else { continue };
            match name {
                "drm-client-id" => id = Some(number),
                _ if memory && name.strip_prefix("drm-resident-").is_some_and(is_local_memory) => {
                    let factor = match values.next() {
                        None => 1,
                        Some("KiB") => 1024,
                        Some("MiB") => 1024 * 1024,
                        _ => continue,
                    };
                    local_memory = Some(local_memory.unwrap_or_default().saturating_add(number.saturating_mul(factor)));
                }
                _ if load => {
                    if let Some(engine) = name.strip_prefix("drm-engine-capacity-") {
                        engines.entry(engine.into()).or_default().capacity = Some(number);
                    } else if let Some(engine) = name.strip_prefix("drm-engine-")
                        && values.next() == Some("ns")
                    {
                        engines.entry(engine.into()).or_default().busy_ns = Some(number);
                    } else if let Some(engine) = name.strip_prefix("drm-cycles-") {
                        engines.entry(engine.into()).or_default().busy_cycles = Some(number);
                    } else if let Some(engine) = name.strip_prefix("drm-total-cycles-") {
                        engines.entry(engine.into()).or_default().total_cycles = Some(number);
                    }
                }
                _ => {}
            }
        }
        Some(Self {
            id: id?,
            pci,
            engines,
            local_memory,
        })
    }
}

fn is_local_memory(region: &str) -> bool {
    ["vram", "local"].into_iter().any(|prefix| {
        region
            .strip_prefix(prefix)
            .is_some_and(|suffix| suffix.bytes().all(|byte| byte.is_ascii_digit()))
    })
}

impl DrmClients {
    pub(super) fn new(nodes: Vec<u64>, pci: Option<String>) -> Self {
        Self {
            nodes,
            pci,
            previous: HashMap::new(),
            sampled_at: None,
        }
    }

    pub(super) fn clear(&mut self) {
        self.previous.clear();
        self.sampled_at = None;
    }

    pub(super) fn sample(&mut self, load: bool, memory: bool) -> (Option<u64>, Option<u64>) {
        if !load && !memory {
            self.clear();
            return (None, None);
        }
        let Ok(fds) = fs::read_dir("/proc/self/fd") else {
            self.clear();
            return (None, None);
        };
        let mut clients = HashMap::new();
        for fd in fds.flatten() {
            let Ok(device) = fs::metadata(fd.path()) else { continue };
            if !device.file_type().is_char_device() || libc::major(device.rdev()) != 226 {
                continue;
            }
            let matches_node = self.nodes.contains(&device.rdev());
            if !matches_node && self.pci.is_none() {
                continue;
            }
            let Ok(text) = fs::read_to_string(std::path::Path::new("/proc/self/fdinfo").join(fd.file_name())) else {
                continue;
            };
            if let Some(client) = Client::parse(&text, load, memory)
                && (matches_node
                    || client
                        .pci
                        .zip(self.pci.as_deref())
                        .is_some_and(|(actual, target)| actual.eq_ignore_ascii_case(target)))
            {
                clients.entry(client.id).or_insert((client.engines, client.local_memory));
            }
        }
        self.update(clients, Instant::now())
    }

    fn update(&mut self, clients: HashMap<u64, (HashMap<String, Engine>, Option<u64>)>, now: Instant) -> (Option<u64>, Option<u64>) {
        let elapsed = self
            .sampled_at
            .replace(now)
            .map_or(0.0, |previous| now.duration_since(previous).as_secs_f64() * 1e9);
        let mut totals: HashMap<String, f64> = HashMap::new();
        let mut local_memory = None::<u64>;
        let mut current = HashMap::new();
        for (id, (mut engines, memory)) in clients {
            if let Some(memory) = memory {
                local_memory = Some(local_memory.unwrap_or_default().saturating_add(memory));
            }
            if let Some(previous) = self.previous.get(&id) {
                for (name, engine) in &mut engines {
                    if let Some(fraction) = previous.get(name).and_then(|old| engine.utilization(old, elapsed)) {
                        *totals.entry(name.clone()).or_default() += fraction;
                    }
                }
            }
            current.insert(id, engines);
        }
        self.previous = current;
        let load = totals
            .into_values()
            .reduce(f64::max)
            .map(|fraction| (fraction.clamp(0.0, 1.0) * 100.0).round() as u64);
        (load, local_memory)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn intel_formats_report_busiest_engine_and_local_memory_only() {
        let start = Instant::now();
        let mut drm = DrmClients::new(Vec::new(), None);
        for (step, expected) in [(0, None), (1, Some(40)), (2, Some(60))] {
            let iris = format!(
                "drm-client-id: 7\ndrm-engine-render: {} ns\ndrm-engine-video: {} ns\ndrm-engine-capacity-video: 2\ndrm-resident-system0: 30 MiB\ndrm-resident-local0: 32 MiB",
                400_000_000 * step,
                600_000_000 * step
            );
            let arc = format!(
                "drm-client-id: 8\ndrm-cycles-ccs: {}\ndrm-total-cycles-ccs: {}\ndrm-engine-capacity-ccs: 4\ndrm-resident-vram0: 512 KiB\ndrm-total-vram0: 8 MiB",
                [0, 1200, 3600][step as usize],
                1000 * step
            );
            let clients = [&iris, &arc]
                .into_iter()
                .map(|text| {
                    let client = Client::parse(text, true, true).unwrap();
                    (client.id, (client.engines, client.local_memory))
                })
                .collect();
            assert_eq!(
                drm.update(clients, start + Duration::from_secs(step)),
                (expected, Some(32 * 1024 * 1024 + 512 * 1024))
            );
        }
        let integrated = Client::parse("drm-client-id: 1\ndrm-resident-system: 256 MiB", true, true).unwrap();
        assert_eq!(integrated.local_memory, None);
    }

    #[test]
    fn a_regressing_counter_does_not_double_count_when_it_catches_up() {
        let mut current = Some(90);
        assert_eq!(counter_delta(&mut current, Some(100)), Some(0));
        assert_eq!(current, Some(100));
        let mut next = Some(105);
        assert_eq!(counter_delta(&mut next, current), Some(5));
    }
}
