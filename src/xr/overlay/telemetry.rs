use std::collections::VecDeque;
use std::time::{Duration, Instant};

use openxr as xr;

use crate::launcher::OverlaySettings;
use crate::metrics::ProcessUsage;

use super::gpu::GpuSensors;

pub const SAMPLE_PERIOD: Duration = Duration::from_millis(500);
const MAX_HISTORY: Duration = Duration::from_secs(60);
const SLOW_FRAME_WINDOW: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
pub struct FrameInfo {
    pub display_period: xr::Duration,
    pub eye_size: (u32, u32),
}

#[derive(Default)]
pub struct Metrics {
    pub fps: Option<f64>,
    pub frame_time: Option<f64>,
    pub slow_frame: Option<f64>,
    pub cpu: Option<f64>,
    pub ram: Option<u64>,
    pub gpu: Option<u64>,
    pub process_gpu: bool,
    pub vram: Option<u64>,
    pub process_vram: bool,
    pub gpu_temperature: Option<f64>,
    pub refresh_rate: Option<f64>,
    pub eye_size: Option<(u32, u32)>,
}

#[derive(Clone, Copy)]
pub struct Sample {
    pub at: Instant,
    pub fps: f64,
    pub frame_time: f64,
}

pub struct Telemetry {
    usage: ProcessUsage,
    gpu: Option<GpuSensors>,
    last_frame: Option<Instant>,
    timings: VecDeque<(Instant, Duration)>,
    frame_count: u32,
    interval_total: Duration,
}

impl Telemetry {
    pub fn new(gpu: Option<GpuSensors>) -> Self {
        Self {
            usage: ProcessUsage::new(std::process::id()),
            gpu,
            last_frame: None,
            timings: VecDeque::new(),
            frame_count: 0,
            interval_total: Duration::ZERO,
        }
    }

    pub fn record_frame(&mut self, now: Instant) {
        if let Some(previous) = self.last_frame.replace(now) {
            let interval = now.duration_since(previous);
            self.frame_count += 1;
            self.interval_total += interval;
            self.timings.push_back((now, interval));
        }
    }

    pub fn pause(&mut self) {
        self.last_frame = None;
        self.timings.clear();
        self.frame_count = 0;
        self.interval_total = Duration::ZERO;
        if let Some(gpu) = &mut self.gpu {
            gpu.pause();
        }
    }

    pub fn sample(
        &mut self,
        now: Instant,
        elapsed: Option<Duration>,
        settings: OverlaySettings,
        info: FrameInfo,
        history: &mut VecDeque<Sample>,
    ) -> Metrics {
        let frame_count = std::mem::take(&mut self.frame_count);
        let interval_total = std::mem::take(&mut self.interval_total);
        while self
            .timings
            .front()
            .is_some_and(|(at, _)| now.duration_since(*at) > SLOW_FRAME_WINDOW)
        {
            self.timings.pop_front();
        }
        while history.front().is_some_and(|sample| now.duration_since(sample.at) > MAX_HISTORY) {
            history.pop_front();
        }
        let fps = elapsed
            .filter(|elapsed| !elapsed.is_zero() && frame_count > 0)
            .map(|elapsed| frame_count as f64 / elapsed.as_secs_f64());
        let frame_time = interval_total
            .checked_div(frame_count)
            .map(|average| average.as_secs_f64() * 1000.0);
        if let Some((fps, frame_time)) = fps.zip(frame_time) {
            history.push_back(Sample { at: now, fps, frame_time });
        }

        let (cpu, ram) = self
            .usage
            .sample(now, settings.enabled && settings.cpu, settings.enabled && settings.ram);
        let mut metrics = Metrics {
            fps,
            frame_time,
            cpu,
            ram,
            refresh_rate: (info.display_period.as_nanos() > 0).then(|| 1e9 / info.display_period.as_nanos() as f64),
            eye_size: Some(info.eye_size),
            ..Metrics::default()
        };
        if settings.enabled && settings.slow_frame && !self.timings.is_empty() {
            metrics.slow_frame = p99(self.timings.iter().map(|(_, interval)| *interval));
        }
        if let Some(gpu) = &mut self.gpu {
            gpu.sample(settings, &mut metrics);
        }
        metrics
    }
}

fn p99(intervals: impl Iterator<Item = Duration>) -> Option<f64> {
    let mut intervals: Vec<_> = intervals.collect();
    let index = (intervals.len() * 99).div_ceil(100).checked_sub(1)?;
    let (_, value, _) = intervals.select_nth_unstable(index);
    Some(value.as_secs_f64() * 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn p99_uses_frame_intervals_and_ignores_the_single_worst_outlier_in_a_hundred() {
        let intervals = (1..=100).rev().map(Duration::from_millis);
        assert!((p99(intervals).unwrap() - 99.0).abs() < 0.001);
        assert_eq!(p99(std::iter::empty()), None);
    }
}
