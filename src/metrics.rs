use std::fs;
use std::path::PathBuf;
use std::time::Instant;

pub struct ProcessUsage {
    directory: PathBuf,
    previous_cpu: Option<(u64, Instant)>,
    ticks_per_second: f64,
}

impl ProcessUsage {
    pub fn new(pid: u32) -> Self {
        Self {
            directory: PathBuf::from(format!("/proc/{pid}")),
            previous_cpu: None,
            ticks_per_second: unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64,
        }
    }

    pub fn sample(&mut self, now: Instant, cpu: bool, ram: bool) -> (Option<f64>, Option<u64>) {
        let cpu = if cpu {
            self.cpu(now)
        } else {
            self.previous_cpu = None;
            None
        };
        let ram = ram.then(|| self.ram()).flatten();
        (cpu, ram)
    }

    fn cpu(&mut self, now: Instant) -> Option<f64> {
        let current = fs::read_to_string(self.directory.join("stat")).ok()?;
        let ticks = cpu_ticks(&current)?;
        let (previous, sampled) = self.previous_cpu.replace((ticks, now))?;
        let elapsed = now.duration_since(sampled).as_secs_f64();
        if self.ticks_per_second <= 0.0 || elapsed <= 0.0 {
            return None;
        }
        Some(100.0 * ticks.checked_sub(previous)? as f64 / self.ticks_per_second / elapsed)
    }

    fn ram(&self) -> Option<u64> {
        let status = fs::read_to_string(self.directory.join("status")).ok()?;
        status
            .lines()
            .find_map(|line| line.strip_prefix("VmRSS:"))?
            .split_whitespace()
            .next()?
            .parse::<u64>()
            .ok()?
            .checked_mul(1024)
    }
}

fn cpu_ticks(stat: &str) -> Option<u64> {
    let (_, fields) = stat.rsplit_once(") ")?;
    let mut fields = fields.split_whitespace().skip(11);
    let user = fields.next()?.parse::<u64>().ok()?;
    let system = fields.next()?.parse::<u64>().ok()?;
    user.checked_add(system)
}

#[cfg(test)]
mod tests {
    #[test]
    fn cpu_counters_follow_the_process_name_even_if_it_contains_spaces_and_parentheses() {
        let stat = "99 (android (worker)) S 1 2 3 4 5 6 7 8 9 10 123 456 17";
        assert_eq!(super::cpu_ticks(stat), Some(579));
    }
}
