use std::collections::VecDeque;
use std::time::Instant;

use ab_glyph::{Font, PxScale, ScaleFont};
use ash::vk;

use crate::launcher::OverlaySettings;

use super::telemetry::{Metrics, SAMPLE_PERIOD, Sample};

pub const WIDTH: u32 = 640;
pub const HEIGHT: u32 = 448;
const BASE_HEIGHT: u32 = 84;
const GRAPH_HEIGHT: u32 = 96;
const LOGO_COLUMN: u32 = 64;
const METRIC_COLUMN: u32 = 140;
const COLUMNS: u32 = 4;
const LABEL: [u8; 4] = [187, 169, 210, 255];
const VALUE: [u8; 4] = [248, 243, 255, 255];
const GRID: [u8; 4] = [100, 82, 124, 190];
const TRACE: [u8; 4] = [213, 153, 255, 255];

pub struct Panel {
    pub extent: vk::Extent2D,
    pub pixels: Vec<u8>,
}

impl Panel {
    pub fn render(settings: OverlaySettings, metrics: &Metrics, history: &VecDeque<Sample>, now: Instant) -> Option<Self> {
        let mut fields = Vec::new();
        if settings.fps {
            fields.push(("fps", display(metrics.fps, |value| format!("{value:.0}"))));
        }
        if settings.frame_time {
            fields.push(("frame time", display(metrics.frame_time, milliseconds)));
        }
        if settings.slow_frame {
            fields.push(("p99 frame time", display(metrics.slow_frame, milliseconds)));
        }
        if settings.cpu {
            fields.push(("process cpu", display(metrics.cpu, |value| format!("{value:.0}%"))));
        }
        if settings.ram {
            fields.push(("process ram", display(metrics.ram, mebibytes)));
        }
        if settings.gpu {
            let label = if metrics.process_gpu { "process gpu" } else { "gpu load" };
            fields.push((label, display(metrics.gpu, |value| format!("{value}%"))));
        }
        if settings.vram {
            let label = if metrics.process_vram { "process vram" } else { "gpu vram" };
            fields.push((label, display(metrics.vram, mebibytes)));
        }
        if settings.gpu_temperature {
            fields.push(("gpu temp", display(metrics.gpu_temperature, |value| format!("{value:.0} °c"))));
        }
        if settings.refresh_rate {
            fields.push(("headset refresh", display(metrics.refresh_rate, |value| format!("{value:.0} hz"))));
        }
        if settings.eye_resolution {
            fields.push(("per eye", display(metrics.eye_size, |(width, height)| format!("{width}×{height}"))));
        }
        let count = fields.len() as u32;
        let graphs = u32::from(settings.fps_graph) + u32::from(settings.frame_graph);
        if count == 0 && graphs == 0 && !settings.logo {
            return None;
        }
        let left = if settings.logo { LOGO_COLUMN } else { 0 };
        let metric_height = if settings.logo {
            count.div_ceil(COLUMNS).max(1) * BASE_HEIGHT
        } else {
            count.div_ceil(COLUMNS) * BASE_HEIGHT
        };
        let width = (left + METRIC_COLUMN * count.min(COLUMNS)).max(if graphs > 0 { 300 } else { left });
        let height = metric_height + graphs * GRAPH_HEIGHT;
        let alpha = if settings.transparent { 182 } else { 255 };
        let mut panel = Self {
            extent: vk::Extent2D { width, height },
            pixels: vec![0; (width * height * 4) as usize],
        };
        for y in 0..height {
            for x in 0..width {
                let dx = 13 - x.min(width - 1 - x).min(13);
                let dy = 13 - y.min(height - 1 - y).min(13);
                if dx * dx + dy * dy <= 13 * 13 {
                    panel.pixel(x, y, [22, 18, 33, alpha]);
                }
            }
        }
        if settings.logo {
            for (y, row) in crate::splash::logo(0.0, 44, 44, true).into_iter().enumerate() {
                for (x, (_, color)) in row.into_iter().enumerate() {
                    if let Some([r, g, b]) = color {
                        panel.pixel(x as u32 + 12, y as u32 + 20, [r, g, b, 255]);
                    }
                }
            }
        }
        for (index, (label, value)) in fields.into_iter().enumerate() {
            let index = index as u32;
            let x = left + index % COLUMNS * METRIC_COLUMN + 12;
            let y = index / COLUMNS * BASE_HEIGHT;
            panel.text(label, 18.0, x, y + 30, LABEL);
            panel.text(&value, 28.0, x, y + 64, VALUE);
        }
        let mut top = metric_height;
        for (enabled, label, unit, read) in [
            (
                settings.fps_graph,
                "fps",
                "fps",
                (|sample: &Sample| sample.fps) as fn(&Sample) -> f64,
            ),
            (settings.frame_graph, "frame time", "ms", |sample: &Sample| sample.frame_time),
        ] {
            if enabled {
                let seconds = settings.history_seconds();
                let samples: Vec<_> = history
                    .iter()
                    .filter_map(|sample| {
                        let age = now.duration_since(sample.at);
                        (age.as_secs_f64() <= seconds as f64).then(|| (age, read(sample)))
                    })
                    .collect();
                panel.graph(top, &format!("{label} · {seconds}s"), unit, seconds, &samples);
                top += GRAPH_HEIGHT;
            }
        }
        Some(panel)
    }

    fn graph(&mut self, top: u32, name: &str, unit: &str, seconds: u64, samples: &[(std::time::Duration, f64)]) {
        let scale_step = if unit == "fps" { 30.0 } else { 10.0 };
        let peak = samples.iter().map(|(_, value)| *value).fold(scale_step, f64::max);
        let upper = (peak / scale_step).ceil() * scale_step;
        let x0 = 13;
        let x1 = self.extent.width - 14;
        let y0 = top + 32;
        let y1 = top + GRAPH_HEIGHT - 14;
        self.text(name, 16.0, x0, top + 21, LABEL);
        self.text(&format!("0–{upper:.0} {unit}"), 16.0, x1 - 88, top + 21, LABEL);
        for y in [y0, (y0 + y1) / 2, y1] {
            self.line((x0, y), (x1, y), GRID);
        }

        let mut previous = None;
        for &(age, value) in samples.iter() {
            let x = x1 - ((x1 - x0) as f64 * age.as_secs_f64() / seconds as f64).round() as u32;
            let y = y1 - ((y1 - y0) as f64 * (value / upper).clamp(0.0, 1.0)).round() as u32;
            if let Some((older, point)) = previous
                && older - age <= SAMPLE_PERIOD * 2
            {
                self.line(point, (x, y), TRACE);
                self.line((point.0, point.1 + 1), (x, y + 1), TRACE);
            }
            self.pixel(x, y, TRACE);
            previous = Some((age, (x, y)));
        }
    }

    fn pixel(&mut self, x: u32, y: u32, color: [u8; 4]) {
        let at = ((y * self.extent.width + x) * 4) as usize;
        self.pixels[at..at + 4].copy_from_slice(&color);
    }

    fn line(&mut self, (x0, y0): (u32, u32), (x1, y1): (u32, u32), color: [u8; 4]) {
        let steps = x0.abs_diff(x1).max(y0.abs_diff(y1)).max(1);
        for step in 0..=steps {
            let x = (x0 * (steps - step) + x1 * step + steps / 2) / steps;
            let y = (y0 * (steps - step) + y1 * step + steps / 2) / steps;
            self.pixel(x, y, color);
        }
    }

    fn text(&mut self, text: &str, size: f32, left: u32, baseline: u32, color: [u8; 4]) {
        let Some(font) = crate::ui_font::font() else { return };
        let scale = PxScale::from(size);
        let scaled = font.as_scaled(scale);
        let mut pen = left as f32;
        for ch in text.chars() {
            let glyph = scaled.glyph_id(ch);
            let outline = font.outline_glyph(glyph.with_scale_and_position(scale, ab_glyph::point(pen, baseline as f32)));
            pen += scaled.h_advance(glyph);
            let Some(outline) = outline else { continue };
            let bounds = outline.px_bounds();
            outline.draw(|x, y, coverage| {
                let x = bounds.min.x as i32 + x as i32;
                let y = bounds.min.y as i32 + y as i32;
                if x < 0 || x >= self.extent.width as i32 || y < 0 || y >= self.extent.height as i32 {
                    return;
                }
                let at = ((y as u32 * self.extent.width + x as u32) * 4) as usize;
                for (channel, target) in self.pixels[at..at + 4].iter_mut().zip(color) {
                    *channel = (*channel as f32 + (target as f32 - *channel as f32) * coverage).round() as u8;
                }
            });
        }
    }
}

fn display<T>(value: Option<T>, format: impl FnOnce(T) -> String) -> String {
    value.map_or_else(|| "—".into(), format)
}

fn milliseconds(value: f64) -> String {
    format!("{value:.1} ms")
}

fn mebibytes(value: u64) -> String {
    format!("{} mib", value / (1024 * 1024))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_metrics_and_graphs_fit_and_history_gaps_do_not_get_connected() {
        let mut settings = OverlaySettings::default();
        settings.fps_graph = true;
        settings.frame_graph = true;
        settings.frame_time = true;
        settings.slow_frame = true;
        settings.gpu = true;
        settings.vram = true;
        settings.gpu_temperature = true;
        settings.refresh_rate = true;
        settings.eye_resolution = true;
        let now = Instant::now();
        let sample = |millis| Sample {
            at: now - std::time::Duration::from_millis(millis),
            fps: 60.0,
            frame_time: 1000.0 / 60.0,
        };
        let render = |millis| Panel::render(settings, &Metrics::default(), &VecDeque::from([sample(millis), sample(0)]), now).unwrap();
        let gap = render(1500);
        assert!(gap.extent.width <= WIDTH && gap.extent.height <= HEIGHT);
        assert_eq!(gap.pixels[3], 0);
        assert_eq!(gap.pixels.as_chunks::<4>().0.iter().filter(|&&color| color == TRACE).count(), 4);
        let continuous = render(500);
        assert!(continuous.pixels.as_chunks::<4>().0.iter().filter(|&&color| color == TRACE).count() > 4);
    }

    #[test]
    fn panel_can_show_just_a_graph_or_be_empty() {
        let mut settings = OverlaySettings::default();
        settings.cpu = false;
        settings.ram = false;
        settings.fps = false;
        settings.logo = false;
        let render = |settings| Panel::render(settings, &Metrics::default(), &VecDeque::new(), Instant::now());
        assert!(render(settings).is_none());
        settings.fps_graph = true;
        settings.transparent = false;
        let panel = render(settings).unwrap();
        assert_eq!(panel.extent.height, GRAPH_HEIGHT);
        assert_eq!(panel.pixels[3], 0);
        assert_eq!(panel.pixels[20 * panel.extent.width as usize * 4 + 30 * 4 + 3], 255);
    }
}
