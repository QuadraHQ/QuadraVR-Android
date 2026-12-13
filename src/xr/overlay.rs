use std::time::{Duration, Instant};

use ab_glyph::{Font, PxScale, ScaleFont};
use anyhow::{Context, Result};
use ash::vk::{self, Handle as _};
use openxr as xr;

use crate::android::Staging;
use crate::launcher::OverlaySettings;
use crate::metrics::ProcessUsage;

const WIDTH: u32 = 512;
const HEIGHT: u32 = 84;
const ROW_BYTES: usize = WIDTH as usize * 4;
const BUFFER_BYTES: usize = ROW_BYTES * HEIGHT as usize;
const LOGO_COLUMN: u32 = 64;
const METRIC_COLUMN: u32 = 136;
const PIXEL_SIZE: f32 = 0.001;
const DISTANCE: f32 = 1.4;
const REFRESH: Duration = Duration::from_millis(500);

pub struct Overlay {
    settings: OverlaySettings,
    texture: Option<Texture>,
    usage: ProcessUsage,
    sample_time: Option<Instant>,
    frames: u32,
}

struct Texture {
    chain: super::Swapchain,
    staging: Staging,
    bgra: bool,
    shown_width: u32,
}

#[derive(Clone, Copy)]
pub struct Upload {
    image: vk::Image,
    buffer: vk::Buffer,
    width: u32,
}

impl Overlay {
    pub fn new() -> Self {
        Self {
            settings: OverlaySettings::default(),
            texture: None,
            usage: ProcessUsage::new(std::process::id()),
            sample_time: None,
            frames: 0,
        }
    }

    pub fn record_frame(&mut self) {
        self.frames += 1;
    }

    pub fn prepare(&mut self, session: &xr::Session<xr::Vulkan>, device: vk::Device) -> Result<Option<Upload>> {
        let now = Instant::now();
        if self.sample_time.is_some_and(|previous| now.duration_since(previous) < REFRESH) {
            return Ok(None);
        }

        let frames = std::mem::take(&mut self.frames);
        let fps = self
            .sample_time
            .replace(now)
            .map(|previous| frames as f64 / now.duration_since(previous).as_secs_f64());
        if let Some(settings) = crate::launcher::overlay_settings() {
            self.settings = settings;
        }
        if !self.settings.enabled {
            return Ok(None);
        }

        let (cpu, ram) = self.usage.sample(now, self.settings.cpu, self.settings.ram);
        let metrics = Metrics { fps, cpu, ram };
        if self.texture.is_none() {
            self.texture = Some(Texture::new(session, device)?);
        }
        let texture = self.texture.as_mut().expect("overlay texture was created");
        let (width, mut pixels) = render(self.settings, metrics);
        if texture.bgra {
            for pixel in pixels.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
        }
        texture.staging.write(&pixels);
        let index = texture.chain.handle.acquire_image()?;
        texture.chain.handle.wait_image(xr::Duration::INFINITE)?;
        Ok(Some(Upload {
            image: texture.chain.images[index as usize],
            buffer: texture.staging.buffer,
            width,
        }))
    }

    pub fn finish_upload(&mut self, upload: Upload, copied: bool) -> Result<()> {
        let texture = self.texture.as_mut().expect("an overlay image was acquired");
        texture.chain.handle.release_image()?;
        if copied {
            if texture.shown_width == 0 {
                crate::log!("xr: performance overlay ready");
            }
            texture.shown_width = upload.width;
        } else {
            texture.shown_width = 0;
        }
        Ok(())
    }

    pub fn layer<'a>(&'a self, head: &'a xr::Space, views: &[xr::View]) -> Option<xr::CompositionLayerQuad<'a, xr::Vulkan>> {
        let texture = self
            .texture
            .as_ref()
            .filter(|texture| self.settings.enabled && texture.shown_width > 0)?;
        let width = texture.shown_width as f32 * PIXEL_SIZE;
        let height = HEIGHT as f32 * PIXEL_SIZE;
        let left = views.iter().map(|view| view.fov.angle_left.tan()).fold(f32::NEG_INFINITY, f32::max);
        let top = views.iter().map(|view| view.fov.angle_up.tan()).fold(f32::INFINITY, f32::min);
        let pose = xr::Posef {
            orientation: xr::Quaternionf::IDENTITY,
            position: xr::Vector3f {
                x: left * DISTANCE + 0.14 + width / 2.0,
                y: top * DISTANCE - 0.12 - height / 2.0,
                z: -DISTANCE,
            },
        };
        let rect = xr::Rect2Di {
            offset: xr::Offset2Di { x: 0, y: 0 },
            extent: xr::Extent2Di {
                width: texture.shown_width as i32,
                height: HEIGHT as i32,
            },
        };
        Some(
            xr::CompositionLayerQuad::new()
                .space(head)
                .eye_visibility(xr::EyeVisibility::BOTH)
                .layer_flags(xr::CompositionLayerFlags::BLEND_TEXTURE_SOURCE_ALPHA | xr::CompositionLayerFlags::UNPREMULTIPLIED_ALPHA)
                .sub_image(xr::SwapchainSubImage::new().swapchain(&texture.chain.handle).image_rect(rect))
                .pose(pose)
                .size(xr::Extent2Df { width, height }),
        )
    }
}

impl Texture {
    fn new(session: &xr::Session<xr::Vulkan>, device: vk::Device) -> Result<Self> {
        let formats = session.enumerate_swapchain_formats()?;
        let format = super::PREFERRED_FORMATS
            .into_iter()
            .find(|format| formats.contains(&(format.as_raw() as u32)))
            .context("the headset offers no rgba overlay swapchain format")?;
        let handle = session.create_swapchain(&xr::SwapchainCreateInfo {
            create_flags: xr::SwapchainCreateFlags::EMPTY,
            usage_flags: xr::SwapchainUsageFlags::COLOR_ATTACHMENT
                | xr::SwapchainUsageFlags::TRANSFER_DST
                | xr::SwapchainUsageFlags::SAMPLED,
            format: format.as_raw() as u32,
            sample_count: 1,
            width: WIDTH,
            height: HEIGHT,
            face_count: 1,
            array_size: 1,
            mip_count: 1,
        })?;
        let images = handle.enumerate_images()?.into_iter().map(vk::Image::from_raw).collect();
        Ok(Self {
            chain: super::Swapchain { handle, images },
            staging: Staging::for_device(device, BUFFER_BYTES as u64)?,
            bgra: matches!(format, vk::Format::B8G8R8A8_SRGB | vk::Format::B8G8R8A8_UNORM),
            shown_width: 0,
        })
    }
}

impl Upload {
    pub fn record(self, device: &ash::Device, command: vk::CommandBuffer) {
        let range = vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .level_count(1)
            .layer_count(1);
        let barrier = vk::ImageMemoryBarrier::default()
            .image(self.image)
            .subresource_range(range)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED);
        let before = barrier
            .old_layout(vk::ImageLayout::UNDEFINED)
            .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
            .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE);
        let after = barrier
            .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
            .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .dst_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_READ);
        let copy = vk::BufferImageCopy::default()
            .buffer_row_length(WIDTH)
            .image_subresource(
                vk::ImageSubresourceLayers::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .layer_count(1),
            )
            .image_extent(vk::Extent3D {
                width: self.width,
                height: HEIGHT,
                depth: 1,
            });
        unsafe {
            device.cmd_pipeline_barrier(
                command,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[before],
            );
            device.cmd_copy_buffer_to_image(command, self.buffer, self.image, vk::ImageLayout::TRANSFER_DST_OPTIMAL, &[copy]);
            device.cmd_pipeline_barrier(
                command,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[after],
            );
        }
    }
}

struct Metrics {
    fps: Option<f64>,
    cpu: Option<f64>,
    ram: Option<u64>,
}

fn render(settings: OverlaySettings, metrics: Metrics) -> (u32, Vec<u8>) {
    let number = |value: Option<f64>| value.map_or_else(|| "—".into(), |value| format!("{value:.0}"));
    let fields = [
        (settings.fps, "fps", number(metrics.fps)),
        (
            settings.cpu,
            "cpu",
            metrics.cpu.map_or_else(|| "—".into(), |cpu| format!("{cpu:.0}%")),
        ),
        (
            settings.ram,
            "ram",
            metrics.ram.map_or_else(|| "—".into(), |ram| format!("{} mib", ram / 1024 / 1024)),
        ),
    ];
    let width = LOGO_COLUMN + METRIC_COLUMN * fields.iter().filter(|field| field.0).count() as u32;
    let alpha = if settings.transparent { 182 } else { 255 };
    let mut pixels = vec![0; BUFFER_BYTES];
    for y in 0..HEIGHT {
        for x in 0..width {
            let dx = 13 - x.min(width - 1 - x).min(13);
            let dy = 13 - y.min(HEIGHT - 1 - y).min(13);
            if dx * dx + dy * dy <= 13 * 13 {
                let at = y as usize * ROW_BYTES + x as usize * 4;
                pixels[at..at + 4].copy_from_slice(&[22, 18, 33, alpha]);
            }
        }
    }

    for (y, row) in crate::splash::logo(0.0, 44, 44, true).into_iter().enumerate() {
        for (x, (_, color)) in row.into_iter().enumerate() {
            if let Some([r, g, b]) = color {
                let at = (y + 20) * ROW_BYTES + (x + 12) * 4;
                pixels[at..at + 4].copy_from_slice(&[r, g, b, 255]);
            }
        }
    }

    let Some(font) = crate::ui_font::font() else {
        return (width, pixels);
    };
    let fields = fields.into_iter().filter(|field| field.0);
    for (column, (_, label, value)) in fields.enumerate() {
        let left = (LOGO_COLUMN + METRIC_COLUMN * column as u32 + 6) as f32;
        for (text, size, baseline, color) in [(label, 20.0, 30.0, [187, 169, 210]), (value.as_str(), 32.0, 64.0, [248, 243, 255])] {
            let scale = PxScale::from(size);
            let scaled = font.as_scaled(scale);
            let mut pen = left;
            for ch in text.chars() {
                let glyph = scaled.glyph_id(ch);
                let outline = font.outline_glyph(glyph.with_scale_and_position(scale, ab_glyph::point(pen, baseline)));
                pen += scaled.h_advance(glyph);
                let Some(outline) = outline else { continue };
                let bounds = outline.px_bounds();
                outline.draw(|x, y, coverage| {
                    let x = bounds.min.x as i32 + x as i32;
                    let y = bounds.min.y as i32 + y as i32;
                    if x < 0 || x >= width as i32 || y < 0 || y >= HEIGHT as i32 {
                        return;
                    }
                    let at = y as usize * ROW_BYTES + x as usize * 4;
                    for (channel, target) in pixels[at..at + 4].iter_mut().zip([color[0], color[1], color[2], 255]) {
                        *channel = (*channel as f32 + (target as f32 - *channel as f32) * coverage).round() as u8;
                    }
                });
            }
        }
    }
    (width, pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_metrics_size_the_panel_and_keep_its_corners_transparent() {
        let metrics = Metrics {
            fps: Some(90.0),
            cpu: Some(120.0),
            ram: Some(512 * 1024 * 1024),
        };
        let settings = OverlaySettings {
            fps: false,
            cpu: true,
            ram: false,
            ..OverlaySettings::default()
        };
        let (width, pixels) = render(settings, metrics);
        assert_eq!(width, LOGO_COLUMN + METRIC_COLUMN);
        assert_eq!(pixels[3], 0);
        assert_eq!(pixels[20 * ROW_BYTES + 100 * 4 + 3], 182);
        assert_eq!(pixels[20 * ROW_BYTES + width as usize * 4 + 3], 0);
        let (_, opaque) = render(
            OverlaySettings {
                transparent: false,
                ..settings
            },
            Metrics {
                fps: None,
                cpu: None,
                ram: None,
            },
        );
        assert_eq!(opaque[20 * ROW_BYTES + 100 * 4 + 3], 255);
    }
}
