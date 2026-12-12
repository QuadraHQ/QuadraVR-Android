use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use ash::vk::{self, Handle as _};

use crate::log;
use crate::window;

const FENCE_TIMEOUT: u64 = 2_000_000_000;
const PREFERRED_HOST_IMAGES: u32 = 3;

pub struct DeviceContext {
    device: ash::Device,
    swapchain_fn: ash::khr::swapchain::Device,
    surface_fn: ash::khr::surface::Instance,
    physical: vk::PhysicalDevice,
    memory: vk::PhysicalDeviceMemoryProperties,
    queue_families: Mutex<HashMap<u64, u32>>,
    last_queue: Mutex<vk::Queue>,
}

static DEVICES: Mutex<Vec<(u64, Arc<DeviceContext>)>> = Mutex::new(Vec::new());

fn device_context(device: vk::Device) -> Option<Arc<DeviceContext>> {
    DEVICES.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(d, _)| *d == device.as_raw()).map(|(_, c)| c.clone())
}

pub fn register_device(get_instance_proc_addr: vk::PFN_vkGetInstanceProcAddr, instance: vk::Instance, physical: vk::PhysicalDevice, device: vk::Device) {
    let static_fn = ash::StaticFn { get_instance_proc_addr };
    let entry = unsafe { ash::Entry::from_static_fn(static_fn.clone()) };
    let instance = unsafe { ash::Instance::load(&static_fn, instance) };
    let loaded = unsafe { ash::Device::load(instance.fp_v1_0(), device) };
    let context = DeviceContext {
        swapchain_fn: ash::khr::swapchain::Device::new(&instance, &loaded),
        surface_fn: ash::khr::surface::Instance::new(&entry, &instance),
        memory: unsafe { instance.get_physical_device_memory_properties(physical) },
        device: loaded,
        physical,
        queue_families: Mutex::new(HashMap::new()),
        last_queue: Mutex::new(vk::Queue::null()),
    };
    DEVICES.lock().unwrap_or_else(|e| e.into_inner()).push((device.as_raw(), Arc::new(context)));
}

struct HostChain {
    swapchain: vk::SwapchainKHR,
    images: Vec<vk::Image>,
    extent: vk::Extent2D,
}

struct ProxyImage {
    image: vk::Image,
    memory: vk::DeviceMemory,
    in_flight: vk::Fence,
    host_acquired: vk::Semaphore,
    copied: vk::Semaphore,
    commands: vk::CommandBuffer,
    overlay: Option<Staging>,
}

struct Staging {
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    mapped: *mut u8,
    size: u64,
}

unsafe impl Send for Staging {}

fn destroy_staging(context: &DeviceContext, staging: &Staging) {
    unsafe {
        context.device.unmap_memory(staging.memory);
        context.device.destroy_buffer(staging.buffer, None);
        context.device.free_memory(staging.memory, None);
    }
}

fn create_staging(context: &DeviceContext, size: u64) -> Result<Staging, vk::Result> {
    let buffer = unsafe {
        context.device.create_buffer(
            &vk::BufferCreateInfo::default().size(size).usage(vk::BufferUsageFlags::TRANSFER_SRC).sharing_mode(vk::SharingMode::EXCLUSIVE),
            None,
        )?
    };
    let requirements = unsafe { context.device.get_buffer_memory_requirements(buffer) };
    let kind = memory_type(context, requirements.memory_type_bits, vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT)
        .ok_or(vk::Result::ERROR_OUT_OF_HOST_MEMORY)?;
    let memory = unsafe {
        context.device.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(requirements.size).memory_type_index(kind), None)?
    };
    unsafe { context.device.bind_buffer_memory(buffer, memory, 0)? };
    let mapped = unsafe { context.device.map_memory(memory, 0, size, vk::MemoryMapFlags::empty())? } as *mut u8;
    Ok(Staging { buffer, memory, mapped, size })
}

fn swaps_red_and_blue(format: vk::Format) -> bool {
    matches!(format, vk::Format::B8G8R8A8_UNORM | vk::Format::B8G8R8A8_SRGB)
}

fn stage_input_bar(context: &DeviceContext, image: &mut ProxyImage, width: u32, format: vk::Format) -> Option<(vk::Buffer, u32)> {
    let bar = super::input_bar::current(width, swaps_red_and_blue(format))?;
    let size = bar.pixels.len() as u64;
    if image.overlay.as_ref().is_none_or(|s| s.size < size) {
        if let Some(old) = image.overlay.take() {
            destroy_staging(context, &old);
        }
        image.overlay = create_staging(context, size).ok();
    }
    let staging = image.overlay.as_ref()?;
    unsafe { std::ptr::copy_nonoverlapping(bar.pixels.as_ptr(), staging.mapped, bar.pixels.len()) };
    Some((staging.buffer, bar.height))
}

struct Proxy {
    context: Arc<DeviceContext>,
    surface: vk::SurfaceKHR,
    format: vk::Format,
    color_space: vk::ColorSpaceKHR,
    present_mode: vk::PresentModeKHR,
    extent: vk::Extent2D,
    images: Vec<ProxyImage>,
    next_image: usize,
    command_pool: vk::CommandPool,
    host: Option<HostChain>,
    host_needs_rebuild: bool,
    retired: bool,
}

static PROXIES: Mutex<Vec<(u64, Arc<Mutex<Proxy>>)>> = Mutex::new(Vec::new());

fn proxy(handle: vk::SwapchainKHR) -> Option<Arc<Mutex<Proxy>>> {
    PROXIES.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(h, _)| *h == handle.as_raw()).map(|(_, p)| p.clone())
}

fn take_host_chain(surface: vk::SurfaceKHR) -> Option<HostChain> {
    let proxies = PROXIES.lock().unwrap_or_else(|e| e.into_inner());
    proxies.iter().find_map(|(_, proxy)| {
        let mut proxy = proxy.lock().unwrap_or_else(|e| e.into_inner());
        if proxy.surface != surface || proxy.host.is_none() {
            return None;
        }
        proxy.retired = true;
        proxy.host.take()
    })
}

fn next_proxy_handle() -> u64 {
    static NEXT: OnceLock<std::sync::atomic::AtomicU64> = OnceLock::new();
    NEXT.get_or_init(|| std::sync::atomic::AtomicU64::new(0x5157_0000_0000_0001)).fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn memory_type(context: &DeviceContext, bits: u32, wanted: vk::MemoryPropertyFlags) -> Option<u32> {
    (0..context.memory.memory_type_count)
        .find(|&i| bits & (1 << i) != 0 && context.memory.memory_types[i as usize].property_flags.contains(wanted))
}

fn queue_family(context: &DeviceContext, queue: vk::Queue) -> u32 {
    context.queue_families.lock().unwrap_or_else(|e| e.into_inner()).get(&queue.as_raw()).copied().unwrap_or(0)
}

pub fn remember_queue(device: vk::Device, family: u32, queue: vk::Queue) {
    if let Some(context) = device_context(device) {
        context.queue_families.lock().unwrap_or_else(|e| e.into_inner()).insert(queue.as_raw(), family);
        let mut last = context.last_queue.lock().unwrap_or_else(|e| e.into_inner());
        if *last == vk::Queue::null() {
            *last = queue;
        }
    }
}

fn host_extent(context: &DeviceContext, surface: vk::SurfaceKHR) -> Result<(vk::SurfaceCapabilitiesKHR, vk::Extent2D), vk::Result> {
    let mut capabilities = unsafe { context.surface_fn.get_physical_device_surface_capabilities(context.physical, surface)? };
    super::vulkan::concrete_extent(&mut capabilities);
    Ok((capabilities, capabilities.current_extent))
}

fn build_host_chain(proxy: &mut Proxy) -> Result<(), vk::Result> {
    let context = proxy.context.clone();
    let (capabilities, extent) = host_extent(&context, proxy.surface)?;
    if extent.width == 0 || extent.height == 0 {
        return Err(vk::Result::ERROR_OUT_OF_DATE_KHR);
    }
    let max_images = if capabilities.max_image_count == 0 { u32::MAX } else { capabilities.max_image_count };
    let old = proxy.host.as_ref().map_or(vk::SwapchainKHR::null(), |h| h.swapchain);
    let info = vk::SwapchainCreateInfoKHR::default()
        .surface(proxy.surface)
        .min_image_count(PREFERRED_HOST_IMAGES.max(capabilities.min_image_count).min(max_images))
        .image_format(proxy.format)
        .image_color_space(proxy.color_space)
        .image_extent(extent)
        .image_array_layers(1)
        .image_usage(vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::COLOR_ATTACHMENT)
        .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
        .pre_transform(capabilities.current_transform)
        .composite_alpha(vk::CompositeAlphaFlagsKHR::OPAQUE)
        .present_mode(proxy.present_mode)
        .clipped(true)
        .old_swapchain(old);
    let swapchain = unsafe { context.swapchain_fn.create_swapchain(&info, None)? };
    if old != vk::SwapchainKHR::null() {
        let queue = *context.last_queue.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _ = context.device.queue_wait_idle(queue);
            context.swapchain_fn.destroy_swapchain(old, None);
        }
    }
    let images = unsafe { context.swapchain_fn.get_swapchain_images(swapchain)? };
    log!("present: window swapchain {}x{} with {} images", extent.width, extent.height, images.len());
    proxy.host = Some(HostChain { swapchain, images, extent });
    proxy.host_needs_rebuild = false;
    Ok(())
}

fn create_proxy_images(context: &DeviceContext, info: &vk::SwapchainCreateInfoKHR, pool: vk::CommandPool) -> Result<Vec<ProxyImage>, vk::Result> {
    let count = info.min_image_count.max(2);
    let commands = unsafe {
        context.device.allocate_command_buffers(
            &vk::CommandBufferAllocateInfo::default().command_pool(pool).level(vk::CommandBufferLevel::PRIMARY).command_buffer_count(count),
        )?
    };
    let mut images = Vec::new();
    for commands in commands {
        let image_info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(info.image_format)
            .extent(vk::Extent3D { width: info.image_extent.width, height: info.image_extent.height, depth: 1 })
            .mip_levels(1)
            .array_layers(info.image_array_layers.max(1))
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(info.image_usage | vk::ImageUsageFlags::TRANSFER_SRC)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        let image = unsafe { context.device.create_image(&image_info, None)? };
        let requirements = unsafe { context.device.get_image_memory_requirements(image) };
        let kind = memory_type(context, requirements.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)
            .ok_or(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY)?;
        let memory = unsafe {
            context.device.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(requirements.size).memory_type_index(kind), None)?
        };
        unsafe { context.device.bind_image_memory(image, memory, 0)? };
        images.push(ProxyImage {
            image,
            memory,
            in_flight: unsafe { context.device.create_fence(&vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED), None)? },
            host_acquired: unsafe { context.device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None)? },
            copied: unsafe { context.device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None)? },
            commands,
            overlay: None,
        });
    }
    Ok(images)
}

pub unsafe extern "system" fn create_swapchain(
    device: vk::Device,
    info: *const vk::SwapchainCreateInfoKHR<'_>,
    _allocator: *const vk::AllocationCallbacks,
    out: *mut vk::SwapchainKHR,
) -> vk::Result {
    let Some(context) = device_context(device) else { return vk::Result::ERROR_INITIALIZATION_FAILED };
    let info = unsafe { *info };
    let family = {
        let queue = *context.last_queue.lock().unwrap_or_else(|e| e.into_inner());
        queue_family(&context, queue)
    };
    let pool_info = vk::CommandPoolCreateInfo::default().queue_family_index(family).flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
    let command_pool = match unsafe { context.device.create_command_pool(&pool_info, None) } {
        Ok(pool) => pool,
        Err(error) => return error,
    };
    let images = match create_proxy_images(&context, &info, command_pool) {
        Ok(images) => images,
        Err(error) => return error,
    };
    let mut proxy = Proxy {
        context,
        surface: info.surface,
        format: info.image_format,
        color_space: info.image_color_space,
        present_mode: info.present_mode,
        extent: info.image_extent,
        images,
        next_image: 0,
        command_pool,
        host: take_host_chain(info.surface),
        host_needs_rebuild: true,
        retired: false,
    };
    if let Err(error) = build_host_chain(&mut proxy) {
        log!("present: building the window swapchain failed: {error:?}");
    }
    let handle = next_proxy_handle();
    log!("present: Roblox swapchain {handle:#x} {}x{} with {} images", info.image_extent.width, info.image_extent.height, proxy.images.len());
    PROXIES.lock().unwrap_or_else(|e| e.into_inner()).push((handle, Arc::new(Mutex::new(proxy))));
    unsafe { *out = vk::SwapchainKHR::from_raw(handle) };
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn destroy_swapchain(_device: vk::Device, handle: vk::SwapchainKHR, _allocator: *const vk::AllocationCallbacks) {
    let removed = {
        let mut proxies = PROXIES.lock().unwrap_or_else(|e| e.into_inner());
        let position = proxies.iter().position(|(h, _)| *h == handle.as_raw());
        position.map(|i| proxies.remove(i).1)
    };
    let Some(proxy) = removed else { return };
    let proxy = proxy.lock().unwrap_or_else(|e| e.into_inner());
    let context = &proxy.context;
    unsafe {
        let _ = context.device.device_wait_idle();
        for image in &proxy.images {
            context.device.destroy_fence(image.in_flight, None);
            context.device.destroy_semaphore(image.host_acquired, None);
            context.device.destroy_semaphore(image.copied, None);
            context.device.destroy_image(image.image, None);
            context.device.free_memory(image.memory, None);
            if let Some(staging) = &image.overlay {
                destroy_staging(context, staging);
            }
        }
        context.device.destroy_command_pool(proxy.command_pool, None);
        if let Some(host) = &proxy.host {
            context.swapchain_fn.destroy_swapchain(host.swapchain, None);
        }
    }
}

pub unsafe extern "system" fn get_swapchain_images(_device: vk::Device, handle: vk::SwapchainKHR, count: *mut u32, out: *mut vk::Image) -> vk::Result {
    let Some(proxy) = proxy(handle) else { return vk::Result::ERROR_SURFACE_LOST_KHR };
    let images: Vec<vk::Image> = proxy.lock().unwrap_or_else(|e| e.into_inner()).images.iter().map(|i| i.image).collect();
    super::vulkan::copy_out(&images, count, out)
}

pub unsafe extern "system" fn acquire_next_image(
    _device: vk::Device,
    handle: vk::SwapchainKHR,
    _timeout: u64,
    semaphore: vk::Semaphore,
    fence: vk::Fence,
    index: *mut u32,
) -> vk::Result {
    let Some(proxy) = proxy(handle) else { return vk::Result::ERROR_SURFACE_LOST_KHR };
    let mut proxy = proxy.lock().unwrap_or_else(|e| e.into_inner());
    let chosen = proxy.next_image;
    proxy.next_image = (chosen + 1) % proxy.images.len();
    let context = proxy.context.clone();
    let in_flight = proxy.images[chosen].in_flight;
    unsafe {
        let _ = context.device.wait_for_fences(&[in_flight], true, FENCE_TIMEOUT);
    }
    if semaphore != vk::Semaphore::null() || fence != vk::Fence::null() {
        let queue = *context.last_queue.lock().unwrap_or_else(|e| e.into_inner());
        let signals = [semaphore];
        let submit = if semaphore != vk::Semaphore::null() { vk::SubmitInfo::default().signal_semaphores(&signals) } else { vk::SubmitInfo::default() };
        if let Err(error) = unsafe { context.device.queue_submit(queue, &[submit], fence) } {
            return error;
        }
    }
    unsafe { *index = chosen as u32 };
    vk::Result::SUCCESS
}

pub unsafe extern "system" fn acquire_next_image2(device: vk::Device, info: *const vk::AcquireNextImageInfoKHR<'_>, index: *mut u32) -> vk::Result {
    let info = unsafe { *info };
    unsafe { acquire_next_image(device, info.swapchain, info.timeout, info.semaphore, info.fence, index) }
}

fn color_range() -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange::default().aspect_mask(vk::ImageAspectFlags::COLOR).level_count(1).layer_count(1)
}

fn barrier(image: vk::Image, from: vk::ImageLayout, to: vk::ImageLayout, src: vk::AccessFlags, dst: vk::AccessFlags) -> vk::ImageMemoryBarrier<'static> {
    vk::ImageMemoryBarrier::default()
        .image(image)
        .old_layout(from)
        .new_layout(to)
        .src_access_mask(src)
        .dst_access_mask(dst)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .subresource_range(color_range())
}

fn record_copy(
    context: &DeviceContext,
    commands: vk::CommandBuffer,
    source: vk::Image,
    source_extent: vk::Extent2D,
    target: vk::Image,
    target_extent: vk::Extent2D,
    overlay: Option<(vk::Buffer, u32)>,
) -> Result<(), vk::Result> {
    let device = &context.device;
    unsafe {
        device.reset_command_buffer(commands, vk::CommandBufferResetFlags::empty())?;
        device.begin_command_buffer(commands, &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT))?;
        device.cmd_pipeline_barrier(
            commands,
            vk::PipelineStageFlags::ALL_COMMANDS,
            vk::PipelineStageFlags::TRANSFER,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[
                barrier(source, vk::ImageLayout::PRESENT_SRC_KHR, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, vk::AccessFlags::MEMORY_WRITE, vk::AccessFlags::TRANSFER_READ),
                barrier(target, vk::ImageLayout::UNDEFINED, vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::AccessFlags::empty(), vk::AccessFlags::TRANSFER_WRITE),
            ],
        );
        let layers = vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).layer_count(1);
        let corner = |e: vk::Extent2D| vk::Offset3D { x: e.width as i32, y: e.height as i32, z: 1 };
        let region = vk::ImageBlit::default()
            .src_subresource(layers)
            .src_offsets([vk::Offset3D::default(), corner(source_extent)])
            .dst_subresource(layers)
            .dst_offsets([vk::Offset3D::default(), corner(target_extent)]);
        device.cmd_blit_image(
            commands,
            source,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            target,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            &[region],
            vk::Filter::LINEAR,
        );
        if let Some((buffer, height)) = overlay.filter(|(_, h)| *h <= target_extent.height) {
            let copy = vk::BufferImageCopy::default()
                .image_subresource(layers)
                .image_offset(vk::Offset3D { x: 0, y: (target_extent.height - height) as i32, z: 0 })
                .image_extent(vk::Extent3D { width: target_extent.width, height, depth: 1 });
            device.cmd_copy_buffer_to_image(commands, buffer, target, vk::ImageLayout::TRANSFER_DST_OPTIMAL, &[copy]);
        }
        device.cmd_pipeline_barrier(
            commands,
            vk::PipelineStageFlags::TRANSFER,
            vk::PipelineStageFlags::BOTTOM_OF_PIPE,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[
                barrier(source, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, vk::ImageLayout::PRESENT_SRC_KHR, vk::AccessFlags::TRANSFER_READ, vk::AccessFlags::empty()),
                barrier(target, vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::ImageLayout::PRESENT_SRC_KHR, vk::AccessFlags::TRANSFER_WRITE, vk::AccessFlags::empty()),
            ],
        );
        device.end_command_buffer(commands)?;
    }
    Ok(())
}

fn host_chain_is_stale(proxy: &Proxy) -> bool {
    let Some(host) = &proxy.host else { return true };
    let window_size = window::surface().map(|s| s.size());
    proxy.host_needs_rebuild || window_size.is_some_and(|(w, h)| (w, h) != (host.extent.width, host.extent.height))
}

fn acquire_host_image(proxy: &mut Proxy, semaphore: vk::Semaphore) -> Result<u32, vk::Result> {
    if proxy.retired {
        return Err(vk::Result::ERROR_OUT_OF_DATE_KHR);
    }
    for _ in 0..2 {
        if host_chain_is_stale(proxy) {
            build_host_chain(proxy)?;
        }
        let host = proxy.host.as_ref().ok_or(vk::Result::ERROR_OUT_OF_DATE_KHR)?;
        match unsafe { proxy.context.swapchain_fn.acquire_next_image(host.swapchain, u64::MAX, semaphore, vk::Fence::null()) } {
            Ok((index, suboptimal)) => {
                proxy.host_needs_rebuild |= suboptimal;
                return Ok(index);
            }
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => proxy.host_needs_rebuild = true,
            Err(error) => return Err(error),
        }
    }
    Err(vk::Result::ERROR_OUT_OF_DATE_KHR)
}

fn present_one(proxy: &mut Proxy, queue: vk::Queue, index: usize, waits: &[vk::Semaphore]) -> vk::Result {
    let context = proxy.context.clone();
    *context.last_queue.lock().unwrap_or_else(|e| e.into_inner()) = queue;
    let (image, host_acquired, copied, in_flight, commands) = {
        let i = &proxy.images[index];
        (i.image, i.host_acquired, i.copied, i.in_flight, i.commands)
    };
    let host_index = match acquire_host_image(proxy, host_acquired) {
        Ok(i) => i,
        Err(error) => {
            log!("present: could not acquire a window image: {error:?}");
            let stages = vec![vk::PipelineStageFlags::ALL_COMMANDS; waits.len()];
            let drain = vk::SubmitInfo::default().wait_semaphores(waits).wait_dst_stage_mask(&stages);
            unsafe {
                let _ = context.device.reset_fences(&[in_flight]);
                let _ = context.device.queue_submit(queue, &[drain], in_flight);
            }
            return vk::Result::SUCCESS;
        }
    };
    let (host_swapchain, host_image, host_extent) = {
        let host = proxy.host.as_ref().expect("acquire_host_image built the host swapchain");
        (host.swapchain, host.images[host_index as usize], host.extent)
    };
    let format = proxy.format;
    let overlay = stage_input_bar(&context, &mut proxy.images[index], host_extent.width, format);
    if let Err(error) = record_copy(&context, commands, image, proxy.extent, host_image, host_extent, overlay) {
        return error;
    }
    let mut wait_semaphores = waits.to_vec();
    wait_semaphores.push(host_acquired);
    let mut stages = vec![vk::PipelineStageFlags::ALL_COMMANDS; waits.len()];
    stages.push(vk::PipelineStageFlags::TRANSFER);
    let command_buffers = [commands];
    let signals = [copied];
    let submit = vk::SubmitInfo::default()
        .wait_semaphores(&wait_semaphores)
        .wait_dst_stage_mask(&stages)
        .command_buffers(&command_buffers)
        .signal_semaphores(&signals);
    unsafe {
        let _ = context.device.reset_fences(&[in_flight]);
        if let Err(error) = context.device.queue_submit(queue, &[submit], in_flight) {
            return error;
        }
    }
    let swapchains = [host_swapchain];
    let indices = [host_index];
    let present = vk::PresentInfoKHR::default().wait_semaphores(&signals).swapchains(&swapchains).image_indices(&indices);
    match unsafe { context.swapchain_fn.queue_present(queue, &present) } {
        Ok(suboptimal) => proxy.host_needs_rebuild |= suboptimal,
        Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => proxy.host_needs_rebuild = true,
        Err(error) => return error,
    }
    vk::Result::SUCCESS
}

static PRESENTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub unsafe extern "system" fn queue_present(queue: vk::Queue, info: *const vk::PresentInfoKHR<'_>) -> vk::Result {
    let info = unsafe { &*info };
    let waits = if info.p_wait_semaphores.is_null() {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(info.p_wait_semaphores, info.wait_semaphore_count as usize) }
    };
    let swapchains = unsafe { std::slice::from_raw_parts(info.p_swapchains, info.swapchain_count as usize) };
    let indices = unsafe { std::slice::from_raw_parts(info.p_image_indices, info.swapchain_count as usize) };
    let mut overall = vk::Result::SUCCESS;
    for (i, (&handle, &index)) in swapchains.iter().zip(indices).enumerate() {
        let Some(proxy) = proxy(handle) else { continue };
        let mut proxy = proxy.lock().unwrap_or_else(|e| e.into_inner());
        let result = present_one(&mut proxy, queue, index as usize, if i == 0 { waits } else { &[] });
        if !info.p_results.is_null() {
            unsafe { *info.p_results.add(i) = result };
        }
        if result != vk::Result::SUCCESS {
            overall = result;
        }
    }
    let count = PRESENTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    if count.is_power_of_two() {
        log!("present: frame {count} ({overall:?})");
    }
    overall
}
