use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::{Mutex, OnceLock};

use ash::vk;

use crate::log;
use crate::window::{self, SurfaceKind};

type GetInstanceProcAddr = unsafe extern "system" fn(vk::Instance, *const c_char) -> vk::PFN_vkVoidFunction;

const ANDROID_SURFACE: &CStr = c"VK_KHR_android_surface";
const ANDROID_SURFACE_SPEC_VERSION: u32 = 6;
const SURFACE: &CStr = c"VK_KHR_surface";

struct Host {
    library: usize,
    get_instance_proc_addr: GetInstanceProcAddr,
}

fn host() -> Option<&'static Host> {
    static HOST: OnceLock<Option<Host>> = OnceLock::new();
    HOST.get_or_init(|| {
        let library = unsafe { libc::dlopen(c"libvulkan.so.1".as_ptr(), libc::RTLD_NOW) };
        if library.is_null() {
            log!("vulkan: the host has no libvulkan.so.1");
            return None;
        }
        let gipa = unsafe { libc::dlsym(library, c"vkGetInstanceProcAddr".as_ptr()) };
        (!gipa.is_null()).then(|| Host { library: library as usize, get_instance_proc_addr: unsafe { std::mem::transmute(gipa) } })
    })
    .as_ref()
}

static LAST_INSTANCE: Mutex<vk::Instance> = Mutex::new(vk::Instance::null());

unsafe fn host_function<T>(instance: vk::Instance, name: &CStr) -> Option<T> {
    let function = unsafe { (host()?.get_instance_proc_addr)(instance, name.as_ptr()) }?;
    Some(unsafe { std::mem::transmute_copy(&function) })
}

fn platform_extension() -> Option<&'static CStr> {
    Some(match window::surface()?.kind {
        SurfaceKind::Wayland { .. } => c"VK_KHR_wayland_surface",
        SurfaceKind::Xlib { .. } => c"VK_KHR_xlib_surface",
        SurfaceKind::Xcb { .. } => c"VK_KHR_xcb_surface",
    })
}

fn extension_name(properties: &vk::ExtensionProperties) -> &CStr {
    unsafe { CStr::from_ptr(properties.extension_name.as_ptr()) }
}

unsafe fn host_instance_extensions() -> Vec<vk::ExtensionProperties> {
    let Some(enumerate) = (unsafe { host_function::<vk::PFN_vkEnumerateInstanceExtensionProperties>(vk::Instance::null(), c"vkEnumerateInstanceExtensionProperties") }) else {
        return Vec::new();
    };
    let mut count = 0u32;
    let _ = unsafe { enumerate(std::ptr::null(), &mut count, std::ptr::null_mut()) };
    let mut list = vec![vk::ExtensionProperties::default(); count as usize];
    let _ = unsafe { enumerate(std::ptr::null(), &mut count, list.as_mut_ptr()) };
    list.truncate(count as usize);
    list
}

unsafe fn host_device_extensions(physical: vk::PhysicalDevice) -> Vec<vk::ExtensionProperties> {
    let instance = *LAST_INSTANCE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(enumerate) = (unsafe { host_function::<vk::PFN_vkEnumerateDeviceExtensionProperties>(instance, c"vkEnumerateDeviceExtensionProperties") }) else {
        return Vec::new();
    };
    let mut count = 0u32;
    let _ = unsafe { enumerate(physical, std::ptr::null(), &mut count, std::ptr::null_mut()) };
    let mut list = vec![vk::ExtensionProperties::default(); count as usize];
    let _ = unsafe { enumerate(physical, std::ptr::null(), &mut count, list.as_mut_ptr()) };
    list.truncate(count as usize);
    list
}

pub(super) fn copy_out<T: Copy>(items: &[T], count: *mut u32, out: *mut T) -> vk::Result {
    unsafe {
        if out.is_null() {
            *count = items.len() as u32;
            return vk::Result::SUCCESS;
        }
        let copied = (*count as usize).min(items.len());
        std::ptr::copy_nonoverlapping(items.as_ptr(), out, copied);
        *count = copied as u32;
        if copied < items.len() { vk::Result::INCOMPLETE } else { vk::Result::SUCCESS }
    }
}

unsafe extern "system" fn enumerate_instance_extension_properties(layer: *const c_char, count: *mut u32, out: *mut vk::ExtensionProperties) -> vk::Result {
    if !layer.is_null() {
        return copy_out::<vk::ExtensionProperties>(&[], count, out);
    }
    let mut list = unsafe { host_instance_extensions() };
    let mut android = vk::ExtensionProperties { spec_version: ANDROID_SURFACE_SPEC_VERSION, ..Default::default() };
    for (dst, src) in android.extension_name.iter_mut().zip(ANDROID_SURFACE.to_bytes_with_nul()) {
        *dst = *src as c_char;
    }
    list.push(android);
    copy_out(&list, count, out)
}

fn filtered_names(requested: &[&CStr], supported: &[vk::ExtensionProperties], replace_android: bool, kind: &str) -> Vec<CString> {
    let mut names: Vec<CString> = Vec::new();
    let mut add = |name: &CStr| {
        if !names.iter().any(|n| n.as_c_str() == name) {
            names.push(name.to_owned());
        }
    };
    for &name in requested {
        if replace_android && name == ANDROID_SURFACE {
            add(SURFACE);
            if let Some(platform) = platform_extension() {
                add(platform);
            }
        } else if supported.iter().any(|p| extension_name(p) == name) {
            add(name);
        } else {
            log!("vulkan: dropping {kind} extension {} that the host lacks", name.to_string_lossy());
        }
    }
    names
}

unsafe fn requested_names<'a>(pointers: *const *const c_char, count: u32) -> Vec<&'a CStr> {
    if pointers.is_null() {
        return Vec::new();
    }
    unsafe { std::slice::from_raw_parts(pointers, count as usize) }.iter().map(|&p| unsafe { CStr::from_ptr(p) }).collect()
}

unsafe extern "system" fn create_instance(info: *const vk::InstanceCreateInfo, allocator: *const vk::AllocationCallbacks, out: *mut vk::Instance) -> vk::Result {
    let Some(create) = (unsafe { host_function::<vk::PFN_vkCreateInstance>(vk::Instance::null(), c"vkCreateInstance") }) else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };
    let mut info = unsafe { *info };
    let requested = unsafe { requested_names(info.pp_enabled_extension_names, info.enabled_extension_count) };
    let names = filtered_names(&requested, &unsafe { host_instance_extensions() }, true, "instance");
    let pointers: Vec<*const c_char> = names.iter().map(|n| n.as_ptr()).collect();
    info.pp_enabled_extension_names = pointers.as_ptr();
    info.enabled_extension_count = pointers.len() as u32;
    log!("vulkan: creating an instance with {}", names.iter().map(|n| n.to_string_lossy()).collect::<Vec<_>>().join(" "));
    let result = unsafe { create(&info, allocator, out) };
    if result == vk::Result::SUCCESS {
        *LAST_INSTANCE.lock().unwrap_or_else(|e| e.into_inner()) = unsafe { *out };
    } else {
        log!("vulkan: vkCreateInstance failed with {result:?}");
    }
    result
}

unsafe extern "system" fn create_device(
    physical: vk::PhysicalDevice,
    info: *const vk::DeviceCreateInfo,
    allocator: *const vk::AllocationCallbacks,
    out: *mut vk::Device,
) -> vk::Result {
    let instance = *LAST_INSTANCE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(create) = (unsafe { host_function::<vk::PFN_vkCreateDevice>(instance, c"vkCreateDevice") }) else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };
    let mut info = unsafe { *info };
    let requested = unsafe { requested_names(info.pp_enabled_extension_names, info.enabled_extension_count) };
    let names = filtered_names(&requested, &unsafe { host_device_extensions(physical) }, false, "device");
    let pointers: Vec<*const c_char> = names.iter().map(|n| n.as_ptr()).collect();
    info.pp_enabled_extension_names = pointers.as_ptr();
    info.enabled_extension_count = pointers.len() as u32;
    let result = unsafe { create(physical, &info, allocator, out) };
    if result == vk::Result::SUCCESS
        && let Some(host) = host()
    {
        super::present::register_device(host.get_instance_proc_addr, instance, physical, unsafe { *out });
    }
    log!(
        "vulkan: vkCreateDevice with {} returned {result:?}",
        names.iter().map(|n| n.to_string_lossy()).collect::<Vec<_>>().join(" ")
    );
    result
}

unsafe extern "system" fn create_android_surface(
    instance: vk::Instance,
    _info: *const vk::AndroidSurfaceCreateInfoKHR<'_>,
    allocator: *const vk::AllocationCallbacks,
    out: *mut vk::SurfaceKHR,
) -> vk::Result {
    let Some(surface) = window::surface() else { return vk::Result::ERROR_SURFACE_LOST_KHR };
    let result = unsafe {
        match surface.kind {
            SurfaceKind::Wayland { display, surface } => {
                let Some(create) = host_function::<vk::PFN_vkCreateWaylandSurfaceKHR>(instance, c"vkCreateWaylandSurfaceKHR") else {
                    return vk::Result::ERROR_EXTENSION_NOT_PRESENT;
                };
                let info = vk::WaylandSurfaceCreateInfoKHR::default().display(display as *mut c_void).surface(surface as *mut c_void);
                create(instance, &info, allocator, out)
            }
            SurfaceKind::Xlib { display, window } => {
                let Some(create) = host_function::<vk::PFN_vkCreateXlibSurfaceKHR>(instance, c"vkCreateXlibSurfaceKHR") else {
                    return vk::Result::ERROR_EXTENSION_NOT_PRESENT;
                };
                let info = vk::XlibSurfaceCreateInfoKHR::default().dpy(display as *mut _).window(window as _);
                create(instance, &info, allocator, out)
            }
            SurfaceKind::Xcb { connection, window } => {
                let Some(create) = host_function::<vk::PFN_vkCreateXcbSurfaceKHR>(instance, c"vkCreateXcbSurfaceKHR") else {
                    return vk::Result::ERROR_EXTENSION_NOT_PRESENT;
                };
                let info = vk::XcbSurfaceCreateInfoKHR::default().connection(connection as *mut _).window(window);
                create(instance, &info, allocator, out)
            }
        }
    };
    log!("vulkan: Android surface mapped onto {:?}: {result:?}", surface.kind);
    result
}

const UNDEFINED_EXTENT: u32 = u32::MAX;

pub(super) fn concrete_extent(capabilities: &mut vk::SurfaceCapabilitiesKHR) {
    if capabilities.current_extent.width != UNDEFINED_EXTENT {
        return;
    }
    let (width, height) = window::surface().map_or((1280, 720), |s| s.size());
    capabilities.current_extent = vk::Extent2D {
        width: width.clamp(capabilities.min_image_extent.width, capabilities.max_image_extent.width.max(1)),
        height: height.clamp(capabilities.min_image_extent.height, capabilities.max_image_extent.height.max(1)),
    };
}

unsafe extern "system" fn get_surface_capabilities(
    physical: vk::PhysicalDevice,
    surface: vk::SurfaceKHR,
    out: *mut vk::SurfaceCapabilitiesKHR,
) -> vk::Result {
    let instance = *LAST_INSTANCE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(query) = (unsafe { host_function::<vk::PFN_vkGetPhysicalDeviceSurfaceCapabilitiesKHR>(instance, c"vkGetPhysicalDeviceSurfaceCapabilitiesKHR") }) else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };
    let result = unsafe { query(physical, surface, out) };
    if result == vk::Result::SUCCESS {
        concrete_extent(unsafe { &mut *out });
    }
    result
}

unsafe extern "system" fn get_surface_capabilities2(
    physical: vk::PhysicalDevice,
    info: *const vk::PhysicalDeviceSurfaceInfo2KHR<'_>,
    out: *mut vk::SurfaceCapabilities2KHR<'_>,
) -> vk::Result {
    let instance = *LAST_INSTANCE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(query) = (unsafe { host_function::<vk::PFN_vkGetPhysicalDeviceSurfaceCapabilities2KHR>(instance, c"vkGetPhysicalDeviceSurfaceCapabilities2KHR") }) else {
        return vk::Result::ERROR_EXTENSION_NOT_PRESENT;
    };
    let result = unsafe { query(physical, info, out) };
    if result == vk::Result::SUCCESS {
        concrete_extent(unsafe { &mut (*out).surface_capabilities });
    }
    result
}

unsafe extern "system" fn get_device_queue(device: vk::Device, family: u32, index: u32, out: *mut vk::Queue) {
    let instance = *LAST_INSTANCE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(get) = (unsafe { host_function::<vk::PFN_vkGetDeviceQueue>(instance, c"vkGetDeviceQueue") }) else { return };
    unsafe { get(device, family, index, out) };
    super::present::remember_queue(device, family, unsafe { *out });
}

unsafe extern "system" fn get_device_queue2(device: vk::Device, info: *const vk::DeviceQueueInfo2<'_>, out: *mut vk::Queue) {
    let instance = *LAST_INSTANCE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(get) = (unsafe { host_function::<vk::PFN_vkGetDeviceQueue2>(instance, c"vkGetDeviceQueue2") }) else { return };
    unsafe { get(device, info, out) };
    super::present::remember_queue(device, unsafe { (*info).queue_family_index }, unsafe { *out });
}

unsafe extern "system" fn get_device_proc_addr(device: vk::Device, name: *const c_char) -> vk::PFN_vkVoidFunction {
    let instance = *LAST_INSTANCE.lock().unwrap_or_else(|e| e.into_inner());
    let host_lookup = unsafe { host_function::<vk::PFN_vkGetDeviceProcAddr>(instance, c"vkGetDeviceProcAddr") }?;
    let found = unsafe { host_lookup(device, name) }?;
    wrap_device_function(name, found)
}

fn device_override(name: &CStr) -> Option<usize> {
    use super::present;
    Some(match name.to_bytes() {
        b"vkCreateSwapchainKHR" => present::create_swapchain as *const () as usize,
        b"vkDestroySwapchainKHR" => present::destroy_swapchain as *const () as usize,
        b"vkGetSwapchainImagesKHR" => present::get_swapchain_images as *const () as usize,
        b"vkAcquireNextImageKHR" => present::acquire_next_image as *const () as usize,
        b"vkAcquireNextImage2KHR" => present::acquire_next_image2 as *const () as usize,
        b"vkQueuePresentKHR" => present::queue_present as *const () as usize,
        b"vkGetDeviceQueue" => get_device_queue as *const () as usize,
        b"vkGetDeviceQueue2" => get_device_queue2 as *const () as usize,
        _ => return None,
    })
}

fn wrap_device_function(name: *const c_char, found: unsafe extern "system" fn()) -> vk::PFN_vkVoidFunction {
    let wrapped: usize = match device_override(unsafe { CStr::from_ptr(name) }) {
        Some(address) => address,
        None => return Some(found),
    };
    let _ = found;
    unsafe { std::mem::transmute::<usize, vk::PFN_vkVoidFunction>(wrapped) }
}

fn override_for(name: &CStr) -> Option<usize> {
    Some(match name.to_bytes() {
        b"vkGetInstanceProcAddr" => get_instance_proc_addr as *const () as usize,
        b"vkGetDeviceProcAddr" => get_device_proc_addr as *const () as usize,
        b"vkEnumerateInstanceExtensionProperties" => enumerate_instance_extension_properties as *const () as usize,
        b"vkCreateInstance" => create_instance as *const () as usize,
        b"vkCreateDevice" => create_device as *const () as usize,
        b"vkCreateAndroidSurfaceKHR" => create_android_surface as *const () as usize,
        b"vkGetPhysicalDeviceSurfaceCapabilitiesKHR" => get_surface_capabilities as *const () as usize,
        b"vkGetPhysicalDeviceSurfaceCapabilities2KHR" => get_surface_capabilities2 as *const () as usize,
        _ => return None,
    })
}

unsafe extern "system" fn get_instance_proc_addr(instance: vk::Instance, name: *const c_char) -> vk::PFN_vkVoidFunction {
    let name = unsafe { CStr::from_ptr(name) };
    if let Some(address) = override_for(name) {
        return unsafe { std::mem::transmute::<usize, vk::PFN_vkVoidFunction>(address) };
    }
    let host = host()?;
    let found = unsafe { (host.get_instance_proc_addr)(instance, name.as_ptr()) }?;
    wrap_device_function(name.as_ptr(), found)
}

pub fn lookup(name: &str) -> Option<usize> {
    let name = CString::new(name).ok()?;
    if let Some(address) = override_for(&name) {
        return Some(address);
    }
    let address = unsafe { libc::dlsym(host()?.library as *mut c_void, name.as_ptr()) } as usize;
    (address != 0).then_some(address)
}

pub fn available() -> bool {
    host().is_some()
}
