use std::collections::HashMap;
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicI32, AtomicPtr, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use sdl3::sys::audio::{
    SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK, SDL_AUDIO_DEVICE_DEFAULT_RECORDING, SDL_AUDIO_F32LE, SDL_AUDIO_S16LE, SDL_AudioSpec, SDL_AudioStream,
    SDL_DestroyAudioStream, SDL_GetAudioStreamAvailable, SDL_GetAudioStreamData, SDL_OpenAudioDeviceStream, SDL_PauseAudioStreamDevice,
    SDL_PutAudioStreamData, SDL_ResumeAudioStreamDevice,
};
use sdl3::sys::init::{SDL_INIT_AUDIO, SDL_InitSubSystem};

use super::register;
use crate::log;

pub const SAMPLE_RATE: i32 = 48_000;
pub const FRAMES_PER_BURST: i32 = SAMPLE_RATE / 100;
const BURSTS_PER_CAPACITY: i32 = 8;
const BURSTS_PER_BUFFER: i32 = 2;
const READ_POLL: Duration = Duration::from_millis(1);

const AAUDIO_OK: i32 = 0;
const AAUDIO_ERROR_DISCONNECTED: i32 = -899;
const AAUDIO_ERROR_ILLEGAL_ARGUMENT: i32 = -898;
const AAUDIO_ERROR_INVALID_STATE: i32 = -895;
const AAUDIO_ERROR_UNAVAILABLE: i32 = -889;
const AAUDIO_ERROR_NULL: i32 = -886;
const AAUDIO_ERROR_TIMEOUT: i32 = -885;
const AAUDIO_ERROR_INVALID_FORMAT: i32 = -883;

const AAUDIO_DIRECTION_OUTPUT: i32 = 0;
const AAUDIO_DIRECTION_INPUT: i32 = 1;

const AAUDIO_FORMAT_UNSPECIFIED: i32 = 0;
const AAUDIO_FORMAT_PCM_I16: i32 = 1;
const AAUDIO_FORMAT_PCM_FLOAT: i32 = 2;

const AAUDIO_STREAM_STATE_OPEN: i32 = 2;
const AAUDIO_STREAM_STATE_STARTED: i32 = 4;
const AAUDIO_STREAM_STATE_PAUSED: i32 = 6;
const AAUDIO_STREAM_STATE_STOPPED: i32 = 10;
const AAUDIO_STREAM_STATE_CLOSED: i32 = 12;

const AAUDIO_CALLBACK_RESULT_CONTINUE: i32 = 0;

pub fn available() -> bool {
    static STARTED: OnceLock<bool> = OnceLock::new();
    *STARTED.get_or_init(|| {
        sdl3::hint::set("SDL_AUDIO_DEVICE_SAMPLE_FRAMES", &FRAMES_PER_BURST.to_string());
        let started = unsafe { SDL_InitSubSystem(SDL_INIT_AUDIO) };
        if !started {
            log!("aaudio: SDL audio did not start: {}", sdl3::get_error());
        }
        started
    })
}

type DataCallback = unsafe extern "C" fn(*mut Stream, *mut c_void, *mut c_void, i32) -> i32;

#[derive(Clone, Copy)]
struct Config {
    direction: i32,
    format: i32,
    sample_rate: i32,
    channel_count: i32,
    capacity: i32,
    data_callback: Option<DataCallback>,
    data_user_data: usize,
}

impl Config {
    fn bytes_per_frame(&self) -> usize {
        let sample = if self.format == AAUDIO_FORMAT_PCM_I16 { 2 } else { 4 };
        sample * self.channel_count as usize
    }

    fn input(&self) -> bool {
        self.direction == AAUDIO_DIRECTION_INPUT
    }
}

pub struct Builder(Config);

pub struct Stream {
    config: Config,
    buffer_size: AtomicI32,
    device: AtomicPtr<SDL_AudioStream>,
    state: Mutex<i32>,
    changed: Condvar,
}

impl Stream {
    fn state(&self) -> MutexGuard<'_, i32> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_state(&self, state: i32) {
        *self.state() = state;
        self.changed.notify_all();
    }

    fn connect(&self) -> Result<*mut SDL_AudioStream, i32> {
        if !available() {
            return Err(AAUDIO_ERROR_UNAVAILABLE);
        }
        let device = self.device.load(Ordering::Acquire);
        if !device.is_null() {
            return Ok(device);
        }
        let config = &self.config;
        let spec = SDL_AudioSpec {
            format: if config.format == AAUDIO_FORMAT_PCM_I16 { SDL_AUDIO_S16LE } else { SDL_AUDIO_F32LE },
            channels: config.channel_count,
            freq: config.sample_rate,
        };
        let id = if config.input() { SDL_AUDIO_DEVICE_DEFAULT_RECORDING } else { SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK };
        let callback = config.data_callback.map(|_| exchange as unsafe extern "C" fn(*mut c_void, *mut SDL_AudioStream, c_int, c_int));
        let device = unsafe { SDL_OpenAudioDeviceStream(id, &spec, callback, self as *const Stream as *mut c_void) };
        if device.is_null() {
            log!("aaudio: SDL could not open an audio device: {}", sdl3::get_error());
            return Err(AAUDIO_ERROR_UNAVAILABLE);
        }
        self.device.store(device, Ordering::Release);
        Ok(device)
    }

    fn disconnect(&self) {
        let device = self.device.swap(std::ptr::null_mut(), Ordering::AcqRel);
        if !device.is_null() {
            unsafe { SDL_DestroyAudioStream(device) };
        }
    }

    fn pull(&self, buffer: &mut [u8]) {
        let config = self.config;
        let Some(callback) = config.data_callback else { return };
        let handle = self as *const Stream as *mut Stream;
        if unsafe { callback(handle, config.data_user_data as *mut c_void, buffer.as_mut_ptr().cast(), FRAMES_PER_BURST) } != AAUDIO_CALLBACK_RESULT_CONTINUE {
            self.set_state(AAUDIO_STREAM_STATE_STOPPED);
        }
    }
}

unsafe extern "C" fn exchange(stream: *mut c_void, device: *mut SDL_AudioStream, additional: c_int, _total: c_int) {
    let Some(stream) = (unsafe { stream.cast::<Stream>().as_ref() }) else { return };
    let burst = FRAMES_PER_BURST * stream.config.bytes_per_frame() as c_int;
    let mut buffer = vec![0u8; burst as usize];
    if stream.config.input() {
        while *stream.state() == AAUDIO_STREAM_STATE_STARTED && unsafe { SDL_GetAudioStreamAvailable(device) } >= burst {
            unsafe { SDL_GetAudioStreamData(device, buffer.as_mut_ptr().cast(), burst) };
            stream.pull(&mut buffer);
        }
        return;
    }
    let mut fed = 0;
    while fed < additional {
        buffer.fill(0);
        if *stream.state() == AAUDIO_STREAM_STATE_STARTED {
            stream.pull(&mut buffer);
        }
        unsafe { SDL_PutAudioStreamData(device, buffer.as_ptr().cast(), burst) };
        fed += burst;
    }
}

unsafe fn stream<'a>(stream: *mut Stream) -> Option<&'a Stream> {
    unsafe { stream.as_ref() }
}

unsafe extern "C" fn create_stream_builder(out: *mut *mut Builder) -> i32 {
    if out.is_null() {
        return AAUDIO_ERROR_NULL;
    }
    let config = Config {
        direction: AAUDIO_DIRECTION_OUTPUT,
        format: AAUDIO_FORMAT_UNSPECIFIED,
        sample_rate: 0,
        channel_count: 0,
        capacity: 0,
        data_callback: None,
        data_user_data: 0,
    };
    unsafe { *out = Box::into_raw(Box::new(Builder(config))) };
    AAUDIO_OK
}

unsafe extern "C" fn builder_delete(builder: *mut Builder) -> i32 {
    if !builder.is_null() {
        drop(unsafe { Box::from_raw(builder) });
    }
    AAUDIO_OK
}

unsafe extern "C" fn set_direction(builder: *mut Builder, direction: i32) {
    unsafe { (*builder).0.direction = direction };
}

unsafe extern "C" fn set_format(builder: *mut Builder, format: i32) {
    unsafe { (*builder).0.format = format };
}

unsafe extern "C" fn set_sample_rate(builder: *mut Builder, rate: i32) {
    unsafe { (*builder).0.sample_rate = rate };
}

unsafe extern "C" fn set_channel_count(builder: *mut Builder, channels: i32) {
    unsafe { (*builder).0.channel_count = channels };
}

unsafe extern "C" fn set_buffer_capacity(builder: *mut Builder, frames: i32) {
    unsafe { (*builder).0.capacity = frames };
}

unsafe extern "C" fn set_data_callback(builder: *mut Builder, callback: Option<DataCallback>, user_data: *mut c_void) {
    unsafe {
        (*builder).0.data_callback = callback;
        (*builder).0.data_user_data = user_data as usize;
    }
}

unsafe extern "C" fn ignore_error_callback(_builder: *mut Builder, _callback: usize, _user_data: *mut c_void) {}

unsafe extern "C" fn ignore_builder_setting(_builder: *mut Builder, _value: i32) {}

unsafe extern "C" fn open_stream(builder: *mut Builder, out: *mut *mut Stream) -> i32 {
    let (Some(builder), false) = (unsafe { builder.as_ref() }, out.is_null()) else { return AAUDIO_ERROR_NULL };
    let mut config = builder.0;
    if ![AAUDIO_DIRECTION_OUTPUT, AAUDIO_DIRECTION_INPUT].contains(&config.direction) {
        return AAUDIO_ERROR_ILLEGAL_ARGUMENT;
    }
    config.format = match config.format {
        AAUDIO_FORMAT_UNSPECIFIED => AAUDIO_FORMAT_PCM_FLOAT,
        AAUDIO_FORMAT_PCM_I16 | AAUDIO_FORMAT_PCM_FLOAT => config.format,
        _ => return AAUDIO_ERROR_INVALID_FORMAT,
    };
    if config.sample_rate <= 0 {
        config.sample_rate = SAMPLE_RATE;
    }
    if config.channel_count <= 0 {
        config.channel_count = if config.input() { 1 } else { 2 };
    }
    config.capacity = config.capacity.max(FRAMES_PER_BURST * BURSTS_PER_CAPACITY);
    let stream = Stream {
        config,
        buffer_size: AtomicI32::new(FRAMES_PER_BURST * BURSTS_PER_BUFFER),
        device: AtomicPtr::new(std::ptr::null_mut()),
        state: Mutex::new(AAUDIO_STREAM_STATE_OPEN),
        changed: Condvar::new(),
    };
    log!(
        "aaudio: opened an {} stream, {} Hz, {} channels, format {}, callback {}",
        if config.input() { "input" } else { "output" },
        config.sample_rate,
        config.channel_count,
        config.format,
        config.data_callback.is_some()
    );
    unsafe { *out = Box::into_raw(Box::new(stream)) };
    AAUDIO_OK
}

unsafe extern "C" fn request_start(stream: *mut Stream) -> i32 {
    let Some(stream) = (unsafe { self::stream(stream) }) else { return AAUDIO_ERROR_NULL };
    if *stream.state() == AAUDIO_STREAM_STATE_CLOSED {
        return AAUDIO_ERROR_INVALID_STATE;
    }
    let device = match stream.connect() {
        Ok(device) => device,
        Err(error) => return error,
    };
    stream.set_state(AAUDIO_STREAM_STATE_STARTED);
    if !unsafe { SDL_ResumeAudioStreamDevice(device) } {
        log!("aaudio: SDL could not start the audio device: {}", sdl3::get_error());
        stream.set_state(AAUDIO_STREAM_STATE_STOPPED);
        return AAUDIO_ERROR_UNAVAILABLE;
    }
    AAUDIO_OK
}

unsafe extern "C" fn request_pause(stream: *mut Stream) -> i32 {
    let Some(stream) = (unsafe { self::stream(stream) }) else { return AAUDIO_ERROR_NULL };
    if stream.config.input() {
        return AAUDIO_ERROR_INVALID_STATE;
    }
    stream.set_state(AAUDIO_STREAM_STATE_PAUSED);
    let device = stream.device.load(Ordering::Acquire);
    if !device.is_null() {
        unsafe { SDL_PauseAudioStreamDevice(device) };
    }
    AAUDIO_OK
}

unsafe extern "C" fn request_stop(stream: *mut Stream) -> i32 {
    let Some(stream) = (unsafe { self::stream(stream) }) else { return AAUDIO_ERROR_NULL };
    stream.set_state(AAUDIO_STREAM_STATE_STOPPED);
    stream.disconnect();
    AAUDIO_OK
}

unsafe extern "C" fn close(handle: *mut Stream) -> i32 {
    let Some(stream) = (unsafe { self::stream(handle) }) else { return AAUDIO_ERROR_NULL };
    stream.set_state(AAUDIO_STREAM_STATE_CLOSED);
    stream.disconnect();
    drop(unsafe { Box::from_raw(handle) });
    AAUDIO_OK
}

unsafe extern "C" fn get_state(stream: *mut Stream) -> i32 {
    unsafe { self::stream(stream) }.map_or(AAUDIO_ERROR_NULL, |s| *s.state())
}

unsafe extern "C" fn wait_for_state_change(stream: *mut Stream, input: i32, next: *mut i32, timeout_nanos: i64) -> i32 {
    let Some(stream) = (unsafe { self::stream(stream) }) else { return AAUDIO_ERROR_NULL };
    let timeout = Duration::from_nanos(timeout_nanos.max(0) as u64);
    let (state, waited) = stream.changed.wait_timeout_while(stream.state(), timeout, |state| *state == input).unwrap_or_else(|e| e.into_inner());
    if let Some(next) = unsafe { next.as_mut() } {
        *next = *state;
    }
    if waited.timed_out() && *state == input { AAUDIO_ERROR_TIMEOUT } else { AAUDIO_OK }
}

unsafe extern "C" fn read(stream: *mut Stream, buffer: *mut c_void, frames: i32, timeout_nanos: i64) -> i32 {
    let Some(stream) = (unsafe { self::stream(stream) }) else { return AAUDIO_ERROR_NULL };
    if !stream.config.input() || stream.config.data_callback.is_some() || frames < 0 {
        return AAUDIO_ERROR_ILLEGAL_ARGUMENT;
    }
    let device = stream.device.load(Ordering::Acquire);
    if *stream.state() != AAUDIO_STREAM_STATE_STARTED || device.is_null() {
        return AAUDIO_ERROR_INVALID_STATE;
    }
    let frame = stream.config.bytes_per_frame() as c_int;
    let wanted = frames * frame;
    let deadline = Instant::now() + Duration::from_nanos(timeout_nanos.max(0) as u64);
    while unsafe { SDL_GetAudioStreamAvailable(device) } < wanted && Instant::now() < deadline {
        std::thread::sleep(READ_POLL);
    }
    match unsafe { SDL_GetAudioStreamData(device, buffer, wanted) } {
        bytes if bytes < 0 => AAUDIO_ERROR_DISCONNECTED,
        bytes => bytes / frame,
    }
}

unsafe extern "C" fn set_buffer_size(stream: *mut Stream, frames: i32) -> i32 {
    let Some(stream) = (unsafe { self::stream(stream) }) else { return AAUDIO_ERROR_NULL };
    let frames = frames.clamp(FRAMES_PER_BURST, stream.config.capacity);
    stream.buffer_size.store(frames, Ordering::Relaxed);
    frames
}

unsafe extern "C" fn get_buffer_size(stream: *mut Stream) -> i32 {
    unsafe { self::stream(stream) }.map_or(AAUDIO_ERROR_NULL, |s| s.buffer_size.load(Ordering::Relaxed))
}

unsafe extern "C" fn get_buffer_capacity(stream: *mut Stream) -> i32 {
    unsafe { self::stream(stream) }.map_or(AAUDIO_ERROR_NULL, |s| s.config.capacity)
}

unsafe extern "C" fn get_channel_count(stream: *mut Stream) -> i32 {
    unsafe { self::stream(stream) }.map_or(AAUDIO_ERROR_NULL, |s| s.config.channel_count)
}

unsafe extern "C" fn get_format(stream: *mut Stream) -> i32 {
    unsafe { self::stream(stream) }.map_or(AAUDIO_ERROR_NULL, |s| s.config.format)
}

unsafe extern "C" fn get_sample_rate(stream: *mut Stream) -> i32 {
    unsafe { self::stream(stream) }.map_or(AAUDIO_ERROR_NULL, |s| s.config.sample_rate)
}

unsafe extern "C" fn get_frames_per_burst(_stream: *mut Stream) -> i32 {
    FRAMES_PER_BURST
}

unsafe extern "C" fn get_xrun_count(_stream: *mut Stream) -> i32 {
    0
}

pub fn register(table: &mut HashMap<&'static str, usize>) {
    register!(table,
        "AAudio_createStreamBuilder" => create_stream_builder,
        "AAudioStreamBuilder_delete" => builder_delete,
        "AAudioStreamBuilder_openStream" => open_stream,
        "AAudioStreamBuilder_setDirection" => set_direction,
        "AAudioStreamBuilder_setFormat" => set_format,
        "AAudioStreamBuilder_setSampleRate" => set_sample_rate,
        "AAudioStreamBuilder_setChannelCount" => set_channel_count,
        "AAudioStreamBuilder_setBufferCapacityInFrames" => set_buffer_capacity,
        "AAudioStreamBuilder_setDataCallback" => set_data_callback,
        "AAudioStreamBuilder_setErrorCallback" => ignore_error_callback,
        "AAudioStreamBuilder_setPerformanceMode" => ignore_builder_setting,
        "AAudioStreamBuilder_setUsage" => ignore_builder_setting,
        "AAudioStreamBuilder_setInputPreset" => ignore_builder_setting,
        "AAudioStreamBuilder_setSharingMode" => ignore_builder_setting,
        "AAudioStream_close" => close,
        "AAudioStream_requestStart" => request_start,
        "AAudioStream_requestPause" => request_pause,
        "AAudioStream_requestStop" => request_stop,
        "AAudioStream_getState" => get_state,
        "AAudioStream_waitForStateChange" => wait_for_state_change,
        "AAudioStream_read" => read,
        "AAudioStream_setBufferSizeInFrames" => set_buffer_size,
        "AAudioStream_getBufferSizeInFrames" => get_buffer_size,
        "AAudioStream_getBufferCapacityInFrames" => get_buffer_capacity,
        "AAudioStream_getChannelCount" => get_channel_count,
        "AAudioStream_getFormat" => get_format,
        "AAudioStream_getSampleRate" => get_sample_rate,
        "AAudioStream_getFramesPerBurst" => get_frames_per_burst,
        "AAudioStream_getXRunCount" => get_xrun_count,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::AtomicUsize;

    static FRAMES: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn silence(_stream: *mut Stream, _user: *mut c_void, data: *mut c_void, frames: i32) -> i32 {
        unsafe { std::ptr::write_bytes(data.cast::<f32>(), 0, frames as usize * 2) };
        FRAMES.fetch_add(frames as usize, Ordering::Relaxed);
        AAUDIO_CALLBACK_RESULT_CONTINUE
    }

    #[test]
    fn output_stream_pulls_frames_from_the_data_callback() {
        assert!(crate::bionic::resolve("AAudioStream_requestStart").is_some());
        if !available() {
            return;
        }
        unsafe {
            let mut builder = std::ptr::null_mut();
            assert_eq!(create_stream_builder(&mut builder), AAUDIO_OK);
            set_format(builder, AAUDIO_FORMAT_PCM_FLOAT);
            set_data_callback(builder, Some(silence), std::ptr::null_mut());
            let mut stream = std::ptr::null_mut();
            assert_eq!(open_stream(builder, &mut stream), AAUDIO_OK);
            builder_delete(builder);
            assert_eq!((get_sample_rate(stream), get_channel_count(stream)), (SAMPLE_RATE, 2));
            assert_eq!(request_start(stream), AAUDIO_OK);
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(request_stop(stream), AAUDIO_OK);
            let mut next = 0;
            assert_eq!(wait_for_state_change(stream, AAUDIO_STREAM_STATE_STARTED, &mut next, 1_000_000), AAUDIO_OK);
            assert_eq!(next, AAUDIO_STREAM_STATE_STOPPED);
            assert_eq!(close(stream), AAUDIO_OK);
        }
        let pulled = FRAMES.load(Ordering::Relaxed);
        assert!((SAMPLE_RATE as usize / 5..SAMPLE_RATE as usize).contains(&pulled), "{pulled} frames pulled in 300 ms");
    }
}
