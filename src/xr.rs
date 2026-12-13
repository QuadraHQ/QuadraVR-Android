use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use anyhow::{Context, Result, bail};
use ash::vk::{self, Handle as _};
use openxr as xr;

use crate::log;

mod overlay;

const APPLICATION_NAME: &str = "Quadra VR";
const VIEW_TYPE: xr::ViewConfigurationType = xr::ViewConfigurationType::PRIMARY_STEREO;
const PREFERRED_FORMATS: [vk::Format; 4] = [vk::Format::R8G8B8A8_SRGB, vk::Format::B8G8R8A8_SRGB, vk::Format::R8G8B8A8_UNORM, vk::Format::B8G8R8A8_UNORM];
const COPY_TIMEOUT: u64 = 1_000_000_000;

struct Runtime {
    instance: xr::Instance,
    system: xr::SystemId,
    vulkan_instance: Option<vk::Instance>,
}

struct Headset {
    entry: xr::Entry,
    eye_size: (u32, u32),
    runtime: Mutex<Option<Runtime>>,
}

fn open_runtime(entry: &xr::Entry) -> Result<Runtime> {
    let mut extensions = xr::ExtensionSet::default();
    extensions.khr_vulkan_enable2 = true;
    let application = xr::ApplicationInfo {
        application_name: APPLICATION_NAME,
        application_version: 1,
        engine_name: APPLICATION_NAME,
        engine_version: 1,
        api_version: xr::Version::new(1, 0, 0),
    };
    let instance = entry.create_instance(&application, &extensions, &[], &())?;
    let system = instance.system(xr::FormFactor::HEAD_MOUNTED_DISPLAY)?;
    instance.graphics_requirements::<xr::Vulkan>(system)?;
    Ok(Runtime { instance, system, vulkan_instance: None })
}

static HEADSET: OnceLock<Headset> = OnceLock::new();

#[derive(Clone, Copy, Debug, Default)]
pub struct TrackedPose {
    pub head_position: [f32; 3],
    pub head_orientation: [f32; 4],
    pub eye_offsets: [[f32; 3]; 2],
    pub eye_fov: [[f32; 4]; 2],
    pub controllers: Option<crate::xr_controls::Snapshot>,
    pub floor: Option<crate::xr_controls::HandPose>,
}

static PUBLISHED: Mutex<Option<TrackedPose>> = Mutex::new(None);

pub fn published_pose() -> Option<TrackedPose> {
    *PUBLISHED.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn active() -> bool {
    HEADSET.get().is_some()
}

pub fn recommended_eye_size() -> Option<(u32, u32)> {
    HEADSET.get().map(|h| h.eye_size)
}

pub fn init() -> Result<()> {
    let entry = unsafe { xr::Entry::load(&()) }.context("the OpenXR loader is not installed")?;
    let available = entry.enumerate_extensions()?;
    if !available.khr_vulkan_enable2 {
        bail!("the OpenXR runtime does not support Vulkan (XR_KHR_vulkan_enable2)");
    }
    let runtime = open_runtime(&entry)?;
    let views = runtime.instance.enumerate_view_configuration_views(runtime.system, VIEW_TYPE)?;
    let view = views.first().context("the headset reports no views")?;
    let eye_size = (view.recommended_image_rect_width, view.recommended_image_rect_height);
    let name = runtime.instance.properties().map(|p| p.runtime_name).unwrap_or_default();
    log!("xr: {name} ready, {}x{} per eye", eye_size.0, eye_size.1);
    let _ = HEADSET.set(Headset { entry, eye_size, runtime: Mutex::new(Some(runtime)) });
    Ok(())
}

pub unsafe fn create_vulkan_instance(get_instance_proc_addr: usize, info: *const vk::InstanceCreateInfo<'_>, out: *mut vk::Instance) -> Option<vk::Result> {
    let headset = HEADSET.get()?;
    let mut slot = headset.runtime.lock().unwrap_or_else(|e| e.into_inner());
    if slot.as_ref().is_none_or(|r| r.vulkan_instance.is_some()) {
        end_session();
        drop(slot.take());
        match open_runtime(&headset.entry) {
            Ok(fresh) => *slot = Some(fresh),
            Err(error) => {
                log!("xr: could not reopen the OpenXR runtime ({error:#}); continuing without VR output");
                return None;
            }
        }
    }
    let runtime = slot.as_mut()?;
    let gipa: xr::sys::platform::VkGetInstanceProcAddr = unsafe { std::mem::transmute(get_instance_proc_addr) };
    let mut patched = unsafe { *info };
    let mut app = if patched.p_application_info.is_null() { vk::ApplicationInfo::default() } else { unsafe { *patched.p_application_info } };
    app.api_version = app.api_version.max(vk::API_VERSION_1_1);
    patched.p_application_info = &app;
    match unsafe { runtime.instance.create_vulkan_instance(runtime.system, gipa, (&raw const patched).cast()) } {
        Ok(Ok(instance)) => {
            let instance = vk::Instance::from_raw(instance as u64);
            unsafe { *out = instance };
            runtime.vulkan_instance = Some(instance);
            log!("xr: Roblox's Vulkan instance was created through OpenXR");
            Some(vk::Result::SUCCESS)
        }
        Ok(Err(code)) => Some(vk::Result::from_raw(code)),
        Err(error) => {
            log!("xr: OpenXR could not create the Vulkan instance ({error}); continuing without VR output");
            None
        }
    }
}

struct Swapchain {
    handle: xr::Swapchain<xr::Vulkan>,
    images: Vec<vk::Image>,
}

struct BegunFrame {
    display_time: xr::Time,
    display_period: xr::Duration,
    views: Vec<xr::View>,
    head_pose: xr::Posef,
    should_render: bool,
}

struct Session {
    controls: Option<crate::xr_controls::Controls>,
    vulkan_device: vk::Device,
    session: xr::Session<xr::Vulkan>,
    waiter: xr::FrameWaiter,
    stream: xr::FrameStream<xr::Vulkan>,
    world: xr::Space,
    floor: Option<xr::Space>,
    head: xr::Space,
    device: ash::Device,
    commands: vk::CommandBuffer,
    fence: vk::Fence,
    swapchains: Option<[Swapchain; 2]>,
    overlay: Option<overlay::Overlay>,
    running: bool,
    frame: Option<BegunFrame>,
    events: xr::EventDataBuffer,
}

unsafe impl Send for Session {}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);

pub unsafe fn create_vulkan_device(
    get_instance_proc_addr: usize,
    physical: vk::PhysicalDevice,
    info: *const vk::DeviceCreateInfo<'_>,
    out: *mut vk::Device,
) -> Option<vk::Result> {
    let headset = HEADSET.get()?;
    let slot = headset.runtime.lock().unwrap_or_else(|e| e.into_inner());
    let runtime = slot.as_ref()?;
    let instance = runtime.vulkan_instance?;
    let gipa: xr::sys::platform::VkGetInstanceProcAddr = unsafe { std::mem::transmute(get_instance_proc_addr) };
    let runtime_gpu = unsafe { runtime.instance.vulkan_graphics_device(runtime.system, instance.as_raw() as _) }.ok()?;
    if runtime_gpu as u64 != physical.as_raw() {
        log!("xr: Roblox chose a different GPU than the OpenXR runtime; continuing without VR output");
        return None;
    }
    let created = unsafe { runtime.instance.create_vulkan_device(runtime.system, gipa, physical.as_raw() as _, info.cast()) };
    let device = match created {
        Ok(Ok(device)) => vk::Device::from_raw(device as u64),
        Ok(Err(code)) => return Some(vk::Result::from_raw(code)),
        Err(error) => {
            log!("xr: OpenXR could not create the Vulkan device ({error}); continuing without VR output");
            return None;
        }
    };
    unsafe { *out = device };
    let family = unsafe {
        let info = &*info;
        if info.queue_create_info_count == 0 { 0 } else { (*info.p_queue_create_infos).queue_family_index }
    };
    if let Err(error) = unsafe { start_session(runtime, get_instance_proc_addr, instance, physical, device, family) } {
        log!("xr: could not start the headset session ({error:#})");
    }
    Some(vk::Result::SUCCESS)
}

unsafe fn start_session(runtime: &Runtime, gipa: usize, instance: vk::Instance, physical: vk::PhysicalDevice, device: vk::Device, family: u32) -> Result<()> {
    let (session, waiter, stream) = unsafe {
        runtime.instance.create_session::<xr::Vulkan>(
            runtime.system,
            &xr::vulkan::SessionCreateInfo {
                instance: instance.as_raw() as _,
                physical_device: physical.as_raw() as _,
                device: device.as_raw() as _,
                queue_family_index: family,
                queue_index: 0,
            },
        )?
    };
    let world = session.create_reference_space(xr::ReferenceSpaceType::LOCAL, xr::Posef::IDENTITY)?;
    let floor = if session.enumerate_reference_spaces()?.contains(&xr::ReferenceSpaceType::STAGE) {
        Some(session.create_reference_space(xr::ReferenceSpaceType::STAGE, xr::Posef::IDENTITY)?)
    } else {
        None
    };
    let controls = match crate::xr_controls::Controls::new(&runtime.instance, &session) {
        Ok(controls) => Some(controls),
        Err(error) => {
            log!("xr: controllers unavailable ({error:#})");
            None
        }
    };
    let head = session.create_reference_space(xr::ReferenceSpaceType::VIEW, xr::Posef::IDENTITY)?;
    let static_fn = ash::StaticFn { get_instance_proc_addr: unsafe { std::mem::transmute::<usize, vk::PFN_vkGetInstanceProcAddr>(gipa) } };
    let loaded_instance = unsafe { ash::Instance::load(&static_fn, instance) };
    let loaded = unsafe { ash::Device::load(loaded_instance.fp_v1_0(), device) };
    let pool = unsafe {
        loaded.create_command_pool(&vk::CommandPoolCreateInfo::default().queue_family_index(family).flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER), None)?
    };
    let commands = unsafe {
        loaded.allocate_command_buffers(&vk::CommandBufferAllocateInfo::default().command_pool(pool).level(vk::CommandBufferLevel::PRIMARY).command_buffer_count(1))?[0]
    };
    let fence = unsafe { loaded.create_fence(&vk::FenceCreateInfo::default(), None)? };
    log!("xr: headset session created ({})", if floor.is_some() { "with a floor" } else { "without a floor" });
    *SESSION.lock().unwrap_or_else(|e| e.into_inner()) = Some(Session {
        controls,
        vulkan_device: device,
        session,
        waiter,
        stream,
        world,
        floor,
        head,
        device: loaded,
        commands,
        fence,
        swapchains: None,
        overlay: runtime.instance.system_properties(runtime.system).ok()
            .filter(|properties| properties.graphics_properties.max_layer_count >= 2)
            .map(|_| overlay::Overlay::new(overlay::GpuSensors::for_vulkan_device(&loaded_instance, physical))),
        running: false,
        frame: None,
        events: xr::EventDataBuffer::new(),
    });
    Ok(())
}

#[derive(Default)]
struct Tracking {
    eye_images: Vec<(vk::Image, vk::Extent3D, vk::Format)>,
    views: HashMap<vk::ImageView, vk::Image>,
    framebuffers: HashMap<vk::Framebuffer, Vec<vk::ImageView>>,
    final_layouts: HashMap<vk::RenderPass, Vec<vk::ImageLayout>>,
    layouts: HashMap<vk::Image, vk::ImageLayout>,
}

static TRACKING: Mutex<Option<Tracking>> = Mutex::new(None);
static RECORDING_EYES: AtomicBool = AtomicBool::new(false);

fn tracking<T>(f: impl FnOnce(&mut Tracking) -> T) -> T {
    f(TRACKING.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Tracking::default))
}

pub fn mirror_source(device: vk::Device) -> Option<(vk::Image, vk::Extent2D, vk::ImageLayout)> {
    let session = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    if !session.as_ref().is_some_and(|s| s.running && s.vulkan_device == device) {
        return None;
    }
    tracking(|t| {
        let (image, extent, _) = *t.eye_images.first()?;
        let layout = *t.layouts.get(&image)?;
        Some((image, vk::Extent2D { width: extent.width, height: extent.height }, layout))
    })
}

pub fn begin_eye_creation() {
    tracking(|t| t.eye_images.clear());
    RECORDING_EYES.store(true, Ordering::Release);
}

pub fn end_eye_creation() -> usize {
    RECORDING_EYES.store(false, Ordering::Release);
    tracking(|t| t.eye_images.len())
}

fn original<T>(name: &std::ffi::CStr) -> T {
    let address = crate::android::vulkan::host_symbol(name).unwrap_or_else(|| panic!("the Vulkan loader has no {name:?}"));
    unsafe { std::mem::transmute_copy(&address) }
}

pub unsafe extern "system" fn create_image(device: vk::Device, info: *const vk::ImageCreateInfo<'_>, allocator: *const vk::AllocationCallbacks, out: *mut vk::Image) -> vk::Result {
    static ORIGINAL: OnceLock<vk::PFN_vkCreateImage> = OnceLock::new();
    let create = *ORIGINAL.get_or_init(|| original(c"vkCreateImage"));
    let mut patched = unsafe { *info };
    let eye = RECORDING_EYES.load(Ordering::Acquire)
        && patched.samples == vk::SampleCountFlags::TYPE_1
        && patched.usage.contains(vk::ImageUsageFlags::COLOR_ATTACHMENT);
    if eye {
        patched.usage |= vk::ImageUsageFlags::TRANSFER_SRC;
    }
    let result = unsafe { create(device, &patched, allocator, out) };
    if eye && result == vk::Result::SUCCESS {
        tracking(|t| t.eye_images.push((unsafe { *out }, patched.extent, patched.format)));
    }
    result
}

pub unsafe extern "system" fn create_image_view(device: vk::Device, info: *const vk::ImageViewCreateInfo<'_>, allocator: *const vk::AllocationCallbacks, out: *mut vk::ImageView) -> vk::Result {
    static ORIGINAL: OnceLock<vk::PFN_vkCreateImageView> = OnceLock::new();
    let create = *ORIGINAL.get_or_init(|| original(c"vkCreateImageView"));
    let result = unsafe { create(device, info, allocator, out) };
    if result == vk::Result::SUCCESS {
        let image = unsafe { (*info).image };
        tracking(|t| {
            if t.eye_images.iter().any(|(i, _, _)| *i == image) {
                t.views.insert(unsafe { *out }, image);
            }
        });
    }
    result
}

pub unsafe extern "system" fn create_framebuffer(device: vk::Device, info: *const vk::FramebufferCreateInfo<'_>, allocator: *const vk::AllocationCallbacks, out: *mut vk::Framebuffer) -> vk::Result {
    static ORIGINAL: OnceLock<vk::PFN_vkCreateFramebuffer> = OnceLock::new();
    let create = *ORIGINAL.get_or_init(|| original(c"vkCreateFramebuffer"));
    let result = unsafe { create(device, info, allocator, out) };
    if result != vk::Result::SUCCESS {
        return result;
    }
    let info = unsafe { &*info };
    if info.attachment_count != 0 && !info.p_attachments.is_null() {
        let views = unsafe { std::slice::from_raw_parts(info.p_attachments, info.attachment_count as usize) };
        tracking(|t| {
            if views.iter().any(|v| t.views.contains_key(v)) {
                t.framebuffers.insert(unsafe { *out }, views.to_vec());
            }
        });
    }
    result
}

pub unsafe extern "system" fn create_render_pass(device: vk::Device, info: *const vk::RenderPassCreateInfo<'_>, allocator: *const vk::AllocationCallbacks, out: *mut vk::RenderPass) -> vk::Result {
    static ORIGINAL: OnceLock<vk::PFN_vkCreateRenderPass> = OnceLock::new();
    let create = *ORIGINAL.get_or_init(|| original(c"vkCreateRenderPass"));
    let result = unsafe { create(device, info, allocator, out) };
    if result == vk::Result::SUCCESS {
        let info = unsafe { &*info };
        let layouts: Vec<vk::ImageLayout> = if info.attachment_count == 0 || info.p_attachments.is_null() {
            Vec::new()
        } else {
            unsafe { std::slice::from_raw_parts(info.p_attachments, info.attachment_count as usize) }.iter().map(|a| a.final_layout).collect()
        };
        tracking(|t| {
            t.final_layouts.insert(unsafe { *out }, layouts);
        });
    }
    result
}

pub unsafe extern "system" fn cmd_begin_render_pass(command: vk::CommandBuffer, info: *const vk::RenderPassBeginInfo<'_>, contents: vk::SubpassContents) {
    static ORIGINAL: OnceLock<vk::PFN_vkCmdBeginRenderPass> = OnceLock::new();
    let begin = *ORIGINAL.get_or_init(|| original(c"vkCmdBeginRenderPass"));
    let begin_info = unsafe { &*info };
    tracking(|t| {
        let Some(attachments) = t.framebuffers.get(&begin_info.framebuffer) else { return };
        let Some(layouts) = t.final_layouts.get(&begin_info.render_pass) else { return };
        for (view, &layout) in attachments.iter().zip(layouts) {
            if layout != vk::ImageLayout::UNDEFINED && let Some(&image) = t.views.get(view) {
                t.layouts.insert(image, layout);
            }
        }
    });
    unsafe { begin(command, info, contents) };
}

fn pose_parts(pose: &xr::Posef) -> ([f32; 3], [f32; 4]) {
    ([pose.position.x, pose.position.y, pose.position.z], [pose.orientation.x, pose.orientation.y, pose.orientation.z, pose.orientation.w])
}

fn rotate(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let [x, y, z, w] = q;
    let t = [2.0 * (y * v[2] - z * v[1]), 2.0 * (z * v[0] - x * v[2]), 2.0 * (x * v[1] - y * v[0])];
    [v[0] + w * t[0] + (y * t[2] - z * t[1]), v[1] + w * t[1] + (z * t[0] - x * t[2]), v[2] + w * t[2] + (x * t[1] - y * t[0])]
}

impl Session {
    fn poll_events(&mut self, instance: &xr::Instance) {
        while let Ok(Some(event)) = instance.poll_event(&mut self.events) {
            if let xr::Event::SessionStateChanged(change) = event {
                log!("xr: session {:?}", change.state());
                match change.state() {
                    xr::SessionState::READY => {
                        if self.session.begin(VIEW_TYPE).is_ok() {
                            self.running = true;
                        }
                    }
                    xr::SessionState::STOPPING => {
                        let _ = self.session.end();
                        self.running = false;
                        self.frame = None;
                        if let Some(overlay) = self.overlay.as_mut() {
                            overlay.pause();
                        }
                    }
                    xr::SessionState::EXITING | xr::SessionState::LOSS_PENDING => {
                        self.running = false;
                        self.frame = None;
                    }
                    _ => {}
                }
            }
        }
    }

    fn ensure_swapchains(&mut self, eye_size: (u32, u32), eye_format: vk::Format) -> Result<()> {
        if self.swapchains.is_some() {
            return Ok(());
        }
        let supported: Vec<vk::Format> = self.session.enumerate_swapchain_formats()?.into_iter().map(|f| vk::Format::from_raw(f as i32)).collect();
        let format = std::iter::once(eye_format)
            .chain(PREFERRED_FORMATS)
            .find(|f| supported.contains(f))
            .or_else(|| supported.first().copied())
            .context("the headset offers no swapchain formats")?;
        let make = |session: &xr::Session<xr::Vulkan>| -> Result<Swapchain> {
            let handle = session.create_swapchain(&xr::SwapchainCreateInfo {
                create_flags: xr::SwapchainCreateFlags::EMPTY,
                usage_flags: xr::SwapchainUsageFlags::COLOR_ATTACHMENT | xr::SwapchainUsageFlags::TRANSFER_DST,
                format: format.as_raw() as u32,
                sample_count: 1,
                width: eye_size.0,
                height: eye_size.1,
                face_count: 1,
                array_size: 1,
                mip_count: 1,
            })?;
            let images = handle.enumerate_images()?.into_iter().map(vk::Image::from_raw).collect();
            Ok(Swapchain { handle, images })
        };
        self.swapchains = Some([make(&self.session)?, make(&self.session)?]);
        log!("xr: headset swapchains {}x{} format {}", eye_size.0, eye_size.1, format.as_raw());
        Ok(())
    }

    fn copy_eyes(&self, queue: vk::Queue, eyes: &[(vk::Image, vk::Extent3D, vk::ImageLayout); 2], targets: [vk::Image; 2], size: (u32, u32), upload: Option<overlay::Upload>) -> Result<()> {
        let device = &self.device;
        let range = vk::ImageSubresourceRange::default().aspect_mask(vk::ImageAspectFlags::COLOR).level_count(1).layer_count(1);
        let barrier = |image, from, to, src, dst| {
            vk::ImageMemoryBarrier::default()
                .image(image)
                .old_layout(from)
                .new_layout(to)
                .src_access_mask(src)
                .dst_access_mask(dst)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .subresource_range(range)
        };
        unsafe {
            device.reset_command_buffer(self.commands, vk::CommandBufferResetFlags::empty())?;
            device.begin_command_buffer(self.commands, &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT))?;
            let mut before = [vk::ImageMemoryBarrier::default(); 4];
            let mut after = [vk::ImageMemoryBarrier::default(); 4];
            for (eye, (&(image, _, layout), target)) in eyes.iter().zip(targets).enumerate() {
                before[eye * 2] = barrier(image, layout, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, vk::AccessFlags::MEMORY_WRITE, vk::AccessFlags::TRANSFER_READ);
                before[eye * 2 + 1] = barrier(target, vk::ImageLayout::UNDEFINED, vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::AccessFlags::empty(), vk::AccessFlags::TRANSFER_WRITE);
                after[eye * 2] = barrier(image, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, layout, vk::AccessFlags::TRANSFER_READ, vk::AccessFlags::MEMORY_READ);
                after[eye * 2 + 1] = barrier(target, vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL, vk::AccessFlags::TRANSFER_WRITE, vk::AccessFlags::COLOR_ATTACHMENT_READ);
            }
            device.cmd_pipeline_barrier(self.commands, vk::PipelineStageFlags::ALL_COMMANDS, vk::PipelineStageFlags::TRANSFER, vk::DependencyFlags::empty(), &[], &[], &before);
            let layers = vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).layer_count(1);
            for (eye, (image, extent, _)) in eyes.iter().enumerate() {
                let region = vk::ImageBlit::default()
                    .src_subresource(layers)
                    .src_offsets([vk::Offset3D::default(), vk::Offset3D { x: extent.width as i32, y: extent.height as i32, z: 1 }])
                    .dst_subresource(layers)
                    .dst_offsets([vk::Offset3D::default(), vk::Offset3D { x: size.0 as i32, y: size.1 as i32, z: 1 }]);
                device.cmd_blit_image(self.commands, *image, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, targets[eye], vk::ImageLayout::TRANSFER_DST_OPTIMAL, &[region], vk::Filter::LINEAR);
            }
            device.cmd_pipeline_barrier(self.commands, vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::ALL_COMMANDS, vk::DependencyFlags::empty(), &[], &[], &after);
            if let Some(upload) = upload {
                upload.record(device, self.commands);
            }
            device.end_command_buffer(self.commands)?;
            let buffers = [self.commands];
            device.queue_submit(queue, &[vk::SubmitInfo::default().command_buffers(&buffers)], self.fence)?;
            if let Err(error) = device.wait_for_fences(&[self.fence], true, COPY_TIMEOUT) {
                let _ = device.queue_wait_idle(queue);
                let _ = device.reset_fences(&[self.fence]);
                return Err(error.into());
            }
            device.reset_fences(&[self.fence])?;
        }
        Ok(())
    }

    fn end_frame(&mut self, queue: vk::Queue, eye_size: (u32, u32)) -> Result<()> {
        let Some(frame) = self.frame.take() else { return Ok(()) };
        let eye_pair = tracking(|t| {
            let &[(left, left_extent, format), (right, right_extent, _), ..] = t.eye_images.as_slice() else { return None };
            let left_layout = *t.layouts.get(&left)?;
            let right_layout = *t.layouts.get(&right)?;
            Some(([(left, left_extent, left_layout), (right, right_extent, right_layout)], format))
        });
        let Some((eyes, eye_format)) = eye_pair.filter(|_| frame.should_render && frame.views.len() >= 2) else {
            if let Some(overlay) = self.overlay.as_mut() {
                overlay.pause();
            }
            self.stream.end(frame.display_time, xr::EnvironmentBlendMode::OPAQUE, &[])?;
            return Ok(());
        };
        self.ensure_swapchains(eye_size, eye_format)?;
        let swapchains = self.swapchains.as_mut().expect("swapchains were just created");
        let mut targets = [vk::Image::null(); 2];
        for (target, swapchain) in targets.iter_mut().zip(swapchains) {
            let index = swapchain.handle.acquire_image()?;
            swapchain.handle.wait_image(xr::Duration::INFINITE)?;
            *target = swapchain.images[index as usize];
        }
        let upload = match self.overlay.as_mut().map(|overlay| overlay.prepare(&self.session, self.vulkan_device, frame.head_pose, overlay::FrameInfo {
            display_period: frame.display_period,
            eye_size,
        })) {
            Some(Ok(upload)) => upload,
            Some(Err(error)) => {
                log!("xr: performance overlay disabled ({error:#})");
                self.overlay = None;
                None
            }
            None => None,
        };
        let copied = self.copy_eyes(queue, &eyes, targets, eye_size, upload);
        if let (Some(overlay), Some(upload)) = (self.overlay.as_mut(), upload)
            && let Err(error) = overlay.finish_upload(upload, copied.is_ok())
        {
            log!("xr: performance overlay disabled ({error:#})");
            self.overlay = None;
        }
        let swapchains = self.swapchains.as_mut().expect("swapchains exist");
        for swapchain in swapchains.iter_mut() {
            swapchain.handle.release_image()?;
        }
        copied?;
        let rect = xr::Rect2Di { offset: xr::Offset2Di { x: 0, y: 0 }, extent: xr::Extent2Di { width: eye_size.0 as i32, height: eye_size.1 as i32 } };
        let projection_views: [_; 2] = std::array::from_fn(|eye| {
            xr::CompositionLayerProjectionView::new()
                .pose(frame.views[eye].pose)
                .fov(frame.views[eye].fov)
                .sub_image(xr::SwapchainSubImage::new().swapchain(&swapchains[eye].handle).image_rect(rect).image_array_index(0))
        });
        let layer = xr::CompositionLayerProjection::new().space(&self.world).views(&projection_views);
        let overlay_layer = self.overlay.as_ref().and_then(|overlay| overlay.layer(&self.world));
        if let Some(overlay_layer) = overlay_layer {
            self.stream.end(frame.display_time, xr::EnvironmentBlendMode::OPAQUE, &[&layer, &overlay_layer])?;
        } else {
            self.stream.end(frame.display_time, xr::EnvironmentBlendMode::OPAQUE, &[&layer])?;
        }
        if let Some(overlay) = self.overlay.as_mut() {
            overlay.record_frame();
        }
        Ok(())
    }

    fn begin_frame(&mut self) -> Result<()> {
        let state = self.waiter.wait()?;
        self.stream.begin()?;
        let (_, views) = self.session.locate_views(VIEW_TYPE, state.predicted_display_time, &self.world)?;
        let head = self.head.locate(&self.world, state.predicted_display_time)?;
        let tracked = head.location_flags.contains(xr::SpaceLocationFlags::ORIENTATION_VALID | xr::SpaceLocationFlags::POSITION_VALID);
        if tracked && views.len() >= 2 {
            let (head_position, head_orientation) = pose_parts(&head.pose);
            let [x, y, z, w] = head_orientation;
            let controllers = self.controls.as_mut().map(|c| c.sample(&self.session, &self.world, state.predicted_display_time));
            let floor = self.floor.as_ref().and_then(|stage| stage.locate(&self.world, state.predicted_display_time).ok()).filter(|l| {
                l.location_flags.contains(xr::SpaceLocationFlags::POSITION_VALID | xr::SpaceLocationFlags::ORIENTATION_VALID)
            });
            let floor = floor.map(|l| {
                let (position, orientation) = pose_parts(&l.pose);
                crate::xr_controls::HandPose { position, orientation }
            });
            let mut pose = TrackedPose { head_position, head_orientation, controllers, floor, ..TrackedPose::default() };
            for eye in 0..2 {
                let (eye_position, _) = pose_parts(&views[eye].pose);
                let relative = [eye_position[0] - head_position[0], eye_position[1] - head_position[1], eye_position[2] - head_position[2]];
                pose.eye_offsets[eye] = rotate([-x, -y, -z, w], relative);
                let fov = views[eye].fov;
                pose.eye_fov[eye] = [fov.angle_left, fov.angle_right, fov.angle_up, fov.angle_down];
            }
            *PUBLISHED.lock().unwrap_or_else(|e| e.into_inner()) = Some(pose);
        } else if let Some(pose) = PUBLISHED.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            // Tracking was lost (system menu, headset off): release held inputs so none stay latched.
            pose.controllers = None;
        }
        self.frame = Some(BegunFrame {
            display_time: state.predicted_display_time,
            display_period: state.predicted_display_period,
            views,
            head_pose: head.pose,
            should_render: state.should_render && tracked,
        });
        Ok(())
    }
}

fn end_session() {
    let Some(mut session) = SESSION.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
    unsafe {
        let _ = session.device.device_wait_idle();
        session.device.destroy_fence(session.fence, None);
    }
    session.frame = None;
    session.swapchains = None;
    if session.running {
        let _ = session.session.request_exit();
    }
    drop(session);
    *PUBLISHED.lock().unwrap_or_else(|e| e.into_inner()) = None;
    tracking(|t| *t = Tracking::default());
    log!("xr: headset session closed");
}

pub fn device_destroyed(device: vk::Device) {
    let ours = SESSION.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|s| s.vulkan_device == device);
    if ours {
        end_session();
    }
}

pub fn on_present(device: vk::Device, queue: vk::Queue) {
    let Some(headset) = HEADSET.get() else { return };
    let Some(instance) = headset.runtime.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|r| r.instance.clone()) else { return };
    let mut guard = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    let Some(session) = guard.as_mut() else { return };
    if session.vulkan_device != device {
        return;
    }
    session.poll_events(&instance);
    if !session.running {
        return;
    }
    if let Err(error) = session.end_frame(queue, headset.eye_size) {
        log!("xr: ending the headset frame failed ({error:#})");
    }
    if let Err(error) = session.begin_frame() {
        log!("xr: starting the headset frame failed ({error:#})");
    }
}
