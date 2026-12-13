mod gpu;
mod panel;
mod telemetry;

use std::collections::VecDeque;
use std::time::Instant;

use anyhow::{Context, Result};
use ash::vk::{self, Handle as _};
use openxr as xr;

use crate::android::Staging;
use crate::launcher::OverlaySettings;
use panel::{HEIGHT, Panel, WIDTH};
use telemetry::{Metrics, SAMPLE_PERIOD, Sample, Telemetry};

pub(super) use gpu::GpuSensors;
pub(super) use telemetry::FrameInfo;

const BUFFER_BYTES: u64 = WIDTH as u64 * HEIGHT as u64 * 4;
const PIXEL_SIZE: f32 = 0.001;
const DISTANCE: f32 = 1.4;
const FADE_SECONDS: f32 = 0.16;
const OPACITY_STEPS: u8 = 16;

pub struct Overlay {
    settings: OverlaySettings,
    texture: Option<Texture>,
    telemetry: Telemetry,
    sample_time: Option<Instant>,
    history: VecDeque<Sample>,
    metrics: Metrics,
    panel: Option<Panel>,
    glance: Glance,
}

struct Texture {
    chain: super::Swapchain,
    staging: Staging,
    bgra: bool,
    shown: vk::Extent2D,
    shown_opacity: u8,
}

#[derive(Clone, Copy)]
pub struct Upload {
    image: vk::Image,
    buffer: vk::Buffer,
    extent: vk::Extent2D,
    opacity: u8,
}

impl Overlay {
    pub fn new(gpu: Option<GpuSensors>) -> Self {
        Self {
            settings: OverlaySettings::default(),
            texture: None,
            telemetry: Telemetry::new(gpu),
            sample_time: None,
            history: VecDeque::new(),
            metrics: Metrics::default(),
            panel: None,
            glance: Glance::default(),
        }
    }

    pub fn record_frame(&mut self) {
        self.telemetry.record_frame(Instant::now());
    }

    pub fn pause(&mut self) {
        self.glance = Glance::default();
        self.telemetry.pause();
        self.sample_time = None;
        self.panel = None;
    }

    pub fn prepare(
        &mut self,
        session: &xr::Session<xr::Vulkan>,
        device: vk::Device,
        head: xr::Posef,
        info: FrameInfo,
    ) -> Result<Option<Upload>> {
        let now = Instant::now();
        if self
            .sample_time
            .is_none_or(|previous| now.duration_since(previous) >= SAMPLE_PERIOD)
        {
            let elapsed = self.sample_time.replace(now).map(|previous| now.duration_since(previous));
            if let Some(settings) = crate::launcher::overlay_settings() {
                if settings.always_visible() != self.settings.always_visible()
                    || settings.horizontal_offset() != self.settings.horizontal_offset()
                    || settings.look_angle() != self.settings.look_angle()
                {
                    self.glance = Glance::default();
                }
                self.settings = settings;
            }
            self.metrics = self.telemetry.sample(now, elapsed, self.settings, info, &mut self.history);
            self.panel = None;
        }
        if !self.settings.enabled {
            self.glance = Glance::default();
            return Ok(None);
        }

        self.glance.update(head, now, self.settings);
        let opacity = self.glance.opacity_level();
        if opacity == 0 {
            return Ok(None);
        }

        let redraw = self.panel.is_none();
        if redraw {
            self.panel = Panel::render(self.settings, &self.metrics, &self.history, now);
            if self.panel.is_none() {
                return Ok(None);
            }
        }
        if self.texture.is_none() {
            self.texture = Some(Texture::new(session, device)?);
        }
        let texture = self.texture.as_mut().expect("overlay texture was created");
        if !redraw && texture.shown_opacity == opacity {
            return Ok(None);
        }
        let panel = self.panel.as_mut().expect("overlay panel was rendered");
        if redraw && texture.bgra {
            for pixel in panel.pixels.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
        }
        let pixels = &panel.pixels;
        let mut faded;
        let pixels = if opacity == OPACITY_STEPS {
            pixels
        } else {
            faded = pixels.clone();
            for pixel in faded.as_chunks_mut::<4>().0 {
                pixel[3] = (u16::from(pixel[3]) * u16::from(opacity) / u16::from(OPACITY_STEPS)) as u8;
            }
            &faded
        };
        texture.staging.write(pixels);
        let index = texture.chain.handle.acquire_image()?;
        texture.chain.handle.wait_image(xr::Duration::INFINITE)?;
        Ok(Some(Upload {
            image: texture.chain.images[index as usize],
            buffer: texture.staging.buffer,
            extent: panel.extent,
            opacity,
        }))
    }

    pub fn finish_upload(&mut self, upload: Upload, copied: bool) -> Result<()> {
        let texture = self.texture.as_mut().expect("an overlay image was acquired");
        texture.chain.handle.release_image()?;
        if copied {
            if texture.shown.width == 0 {
                crate::log!("xr: performance overlay ready");
            }
            texture.shown = upload.extent;
            texture.shown_opacity = upload.opacity;
        } else {
            texture.shown = vk::Extent2D::default();
            texture.shown_opacity = 0;
        }
        Ok(())
    }

    pub fn layer<'a>(&'a self, world: &'a xr::Space) -> Option<xr::CompositionLayerQuad<'a, xr::Vulkan>> {
        let texture = self
            .texture
            .as_ref()
            .filter(|texture| self.panel.is_some() && self.glance.opacity_level() > 0 && texture.shown.width > 0)?;
        let pixel_size = PIXEL_SIZE * self.settings.scale();
        let width = texture.shown.width as f32 * pixel_size;
        let height = texture.shown.height as f32 * pixel_size;
        let pose = self.glance.anchor?;
        let rect = xr::Rect2Di {
            offset: xr::Offset2Di { x: 0, y: 0 },
            extent: xr::Extent2Di {
                width: texture.shown.width as i32,
                height: texture.shown.height as i32,
            },
        };
        Some(
            xr::CompositionLayerQuad::new()
                .space(world)
                .eye_visibility(xr::EyeVisibility::BOTH)
                .layer_flags(xr::CompositionLayerFlags::BLEND_TEXTURE_SOURCE_ALPHA | xr::CompositionLayerFlags::UNPREMULTIPLIED_ALPHA)
                .sub_image(xr::SwapchainSubImage::new().swapchain(&texture.chain.handle).image_rect(rect))
                .pose(pose)
                .size(xr::Extent2Df { width, height }),
        )
    }
}

#[derive(Default)]
struct Glance {
    anchor: Option<xr::Posef>,
    opacity: f32,
    updated: Option<Instant>,
}

impl Glance {
    fn update(&mut self, head: xr::Posef, now: Instant, settings: OverlaySettings) {
        let (position, orientation) = super::pose_parts(&head);
        let offset = settings.horizontal_offset();
        if settings.always_visible() {
            let [x, y, z] = super::rotate(orientation, [offset, -0.24, -DISTANCE]);
            self.anchor = Some(xr::Posef {
                orientation: head.orientation,
                position: xr::Vector3f {
                    x: position[0] + x,
                    y: position[1] + y,
                    z: position[2] + z,
                },
            });
            self.opacity = 1.0;
            return;
        }
        let [x, y, z] = super::rotate(orientation, [0.0, 0.0, -1.0]);
        let pitch = (-y).clamp(-1.0, 1.0).asin().to_degrees();
        let look_angle = settings.look_angle();
        let target = ((pitch - (look_angle - 13.0)) / 15.0).clamp(0.0, 1.0);
        let elapsed = self
            .updated
            .replace(now)
            .map_or(0.0, |updated| now.duration_since(updated).as_secs_f32().min(0.05));
        let step = elapsed / FADE_SECONDS;
        self.opacity += (target - self.opacity).clamp(-step, step);

        if target == 0.0 && self.opacity <= 0.0 {
            self.anchor = None;
        } else if self.anchor.is_none() {
            let yaw = (-x).atan2(-z);
            self.anchor = Some(panel_pose(position, yaw, look_angle, offset));
        }
    }

    fn opacity_level(&self) -> u8 {
        (self.opacity * f32::from(OPACITY_STEPS)).round() as u8
    }
}

fn panel_pose(position: [f32; 3], yaw: f32, look_angle: f32, offset: f32) -> xr::Posef {
    let (yaw_sin, yaw_cos) = (yaw / 2.0).sin_cos();
    let pitch = -look_angle.to_radians();
    let (pitch_sin, pitch_cos) = (pitch / 2.0).sin_cos();
    let orientation = xr::Quaternionf {
        x: yaw_cos * pitch_sin,
        y: yaw_sin * pitch_cos,
        z: -yaw_sin * pitch_sin,
        w: yaw_cos * pitch_cos,
    };
    let [x, y, z] = super::rotate([0.0, yaw_sin, 0.0, yaw_cos], [offset, DISTANCE * pitch.tan(), -DISTANCE]);
    xr::Posef {
        orientation,
        position: xr::Vector3f {
            x: position[0] + x,
            y: position[1] + y,
            z: position[2] + z,
        },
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
            staging: Staging::for_device(device, BUFFER_BYTES)?,
            bgra: matches!(format, vk::Format::B8G8R8A8_SRGB | vk::Format::B8G8R8A8_UNORM),
            shown: vk::Extent2D::default(),
            shown_opacity: 0,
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
            .image_subresource(
                vk::ImageSubresourceLayers::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .layer_count(1),
            )
            .image_extent(vk::Extent3D {
                width: self.extent.width,
                height: self.extent.height,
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn panel_fades_in_and_stays_pinned_until_the_glance_ends() {
        let start = Instant::now();
        let mut glance = Glance::default();
        let settings = OverlaySettings::default();
        let mut down = xr::Posef {
            orientation: xr::Quaternionf {
                x: -0.25,
                y: 0.0,
                z: 0.0,
                w: (1.0f32 - 0.25 * 0.25).sqrt(),
            },
            ..xr::Posef::IDENTITY
        };
        let at = |ms| start + Duration::from_millis(ms);
        glance.update(xr::Posef::IDENTITY, at(0), settings);
        assert!(glance.anchor.is_none());
        assert_eq!(glance.opacity_level(), 0);
        glance.update(down, at(40), settings);
        let anchor = glance.anchor.unwrap();
        assert!(anchor.position.y < 0.0 && anchor.position.z < 0.0);
        assert!((1..OPACITY_STEPS).contains(&glance.opacity_level()));
        down.position.x = 0.4;
        for ms in [80, 120, 160] {
            glance.update(down, at(ms), settings);
        }
        assert_eq!(glance.anchor.unwrap(), anchor);
        assert_eq!(glance.opacity_level(), OPACITY_STEPS);
        glance.update(xr::Posef::IDENTITY, at(200), settings);
        assert!((1..OPACITY_STEPS).contains(&glance.opacity_level()));
        for ms in [240, 280, 320] {
            glance.update(xr::Posef::IDENTITY, at(ms), settings);
        }
        assert_eq!(glance.opacity_level(), 0);
        assert!(glance.anchor.is_none());
        glance.update(down, at(360), settings);
        assert_ne!(glance.anchor.unwrap(), anchor);
    }
}
