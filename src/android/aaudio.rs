use std::collections::HashMap;
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::thread::ThreadId;
use std::time::Duration;

use sdl3::sys::audio::{
    SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK, SDL_AUDIO_DEVICE_DEFAULT_RECORDING, SDL_AUDIO_F32BE, SDL_AUDIO_F32LE, SDL_AUDIO_S16LE,
    SDL_AUDIO_S32BE, SDL_AUDIO_S32LE, SDL_AudioDeviceID, SDL_AudioFormat, SDL_AudioSpec, SDL_AudioStream, SDL_DestroyAudioStream,
    SDL_GetAudioDeviceFormat, SDL_GetAudioStreamData, SDL_GetAudioStreamDevice, SDL_OpenAudioDeviceStream, SDL_PauseAudioStreamDevice,
    SDL_PutAudioStreamData, SDL_ResumeAudioStreamDevice,
};
use sdl3::sys::init::{SDL_INIT_AUDIO, SDL_InitSubSystem};

use super::register;
use crate::log;

const AAUDIO_OK: i32 = 0;
const AAUDIO_ERROR_INTERNAL: i32 = -896;
const AAUDIO_ERROR_INVALID_STATE: i32 = -895;
const AAUDIO_ERROR_UNIMPLEMENTED: i32 = -890;
const AAUDIO_ERROR_NULL: i32 = -886;
const AAUDIO_ERROR_TIMEOUT: i32 = -885;

const AAUDIO_DIRECTION_OUTPUT: i32 = 0;
const AAUDIO_DIRECTION_INPUT: i32 = 1;

const AAUDIO_FORMAT_PCM_I16: i32 = 1;
const AAUDIO_FORMAT_PCM_FLOAT: i32 = 2;

const AAUDIO_STREAM_STATE_OPEN: i32 = 2;
const AAUDIO_STREAM_STATE_STARTING: i32 = 3;
const AAUDIO_STREAM_STATE_STARTED: i32 = 4;
const AAUDIO_STREAM_STATE_PAUSED: i32 = 6;
const AAUDIO_STREAM_STATE_STOPPED: i32 = 10;
const AAUDIO_STREAM_STATE_CLOSING: i32 = 11;
const AAUDIO_STREAM_STATE_CLOSED: i32 = 12;

const AAUDIO_CALLBACK_RESULT_CONTINUE: i32 = 0;

pub fn available() -> bool {
    static STARTED: OnceLock<bool> = OnceLock::new();
    *STARTED.get_or_init(|| {
        let started = unsafe { SDL_InitSubSystem(SDL_INIT_AUDIO) };
        if !started {
            log!("aaudio: SDL audio did not start: {}", sdl3::get_error());
        }
        started
    })
}

fn closest_valid_format(format: SDL_AudioFormat) -> SDL_AudioFormat {
    match format {
        SDL_AUDIO_S32LE | SDL_AUDIO_S32BE | SDL_AUDIO_F32LE | SDL_AUDIO_F32BE => SDL_AUDIO_F32LE,
        _ => SDL_AUDIO_S16LE,
    }
}

fn device_format(device: SDL_AudioDeviceID) -> Option<(SDL_AudioSpec, i32)> {
    if !available() {
        return None;
    }
    let mut spec = SDL_AudioSpec::default();
    let mut sample_frames = 0;
    if !unsafe { SDL_GetAudioDeviceFormat(device, &mut spec, &mut sample_frames) } {
        log!("aaudio: SDL could not read the audio device format: {}", sdl3::get_error());
        return None;
    }
    spec.format = closest_valid_format(spec.format);
    Some((spec, sample_frames))
}

pub fn playback_format() -> Option<(SDL_AudioSpec, i32)> {
    device_format(SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK)
}

type DataCallback = unsafe extern "C" fn(*mut Stream, *mut c_void, *mut c_void, i32) -> i32;

pub struct Builder {
    direction: i32,
    data_callback: Option<DataCallback>,
    data_user_data: usize,
}

pub struct Stream {
    direction: i32,
    spec: SDL_AudioSpec,
    sample_frames: i32,
    data_callback: Option<DataCallback>,
    data_user_data: usize,
    sdl_stream: AtomicPtr<SDL_AudioStream>,
    state: Mutex<i32>,
    changed: Condvar,
    callback_paused: AtomicBool,
    callback_thread: OnceLock<ThreadId>,
}

impl Stream {
    fn input(&self) -> bool {
        self.direction == AAUDIO_DIRECTION_INPUT
    }

    fn frame_size(&self) -> c_int {
        let sample = if self.spec.format == SDL_AUDIO_S16LE { 2 } else { 4 };
        sample * self.spec.channels
    }

    fn state(&self) -> MutexGuard<'_, i32> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_state(&self, state: i32) {
        *self.state() = state;
        self.changed.notify_all();
    }

    fn sdl_stream(&self) -> *mut SDL_AudioStream {
        self.sdl_stream.load(Ordering::Acquire)
    }

    fn release(&self) {
        let sdl_stream = self.sdl_stream.swap(std::ptr::null_mut(), Ordering::AcqRel);
        if !sdl_stream.is_null() {
            unsafe { SDL_DestroyAudioStream(sdl_stream) };
        }
    }

    fn on_callback_thread(&self) -> bool {
        self.callback_thread.get() == Some(&std::thread::current().id())
    }
}

unsafe extern "C" fn audio_callback(user_data: *mut c_void, sdl_stream: *mut SDL_AudioStream, additional: c_int, _total: c_int) {
    let Some(stream) = (unsafe { user_data.cast::<Stream>().as_ref() }) else { return };
    stream.callback_thread.get_or_init(|| std::thread::current().id());
    let Some(callback) = stream.data_callback else { return };
    if additional <= 0 || stream.callback_paused.load(Ordering::Acquire) {
        return;
    }
    let mut samples = vec![0u8; additional as usize];
    if stream.input() {
        unsafe { SDL_GetAudioStreamData(sdl_stream, samples.as_mut_ptr().cast(), additional) };
    }
    let handle = user_data.cast::<Stream>();
    let result = unsafe { callback(handle, stream.data_user_data as *mut c_void, samples.as_mut_ptr().cast(), additional / stream.frame_size()) };
    if !stream.input() {
        unsafe { SDL_PutAudioStreamData(sdl_stream, samples.as_ptr().cast(), additional) };
    }
    if result != AAUDIO_CALLBACK_RESULT_CONTINUE {
        stream.callback_paused.store(true, Ordering::Release);
    }
}

unsafe fn stream<'a>(stream: *mut Stream) -> Option<&'a Stream> {
    unsafe { stream.as_ref() }
}

unsafe extern "C" fn create_stream_builder(out: *mut *mut Builder) -> i32 {
    if out.is_null() {
        return AAUDIO_ERROR_NULL;
    }
    let builder = Builder { direction: AAUDIO_DIRECTION_OUTPUT, data_callback: None, data_user_data: 0 };
    unsafe { *out = Box::into_raw(Box::new(builder)) };
    AAUDIO_OK
}

unsafe extern "C" fn builder_delete(builder: *mut Builder) -> i32 {
    if builder.is_null() {
        return AAUDIO_ERROR_NULL;
    }
    drop(unsafe { Box::from_raw(builder) });
    AAUDIO_OK
}

unsafe extern "C" fn set_direction(builder: *mut Builder, direction: i32) {
    if let Some(builder) = unsafe { builder.as_mut() } {
        builder.direction = direction;
    }
}

unsafe extern "C" fn set_data_callback(builder: *mut Builder, callback: Option<DataCallback>, user_data: *mut c_void) {
    if let Some(builder) = unsafe { builder.as_mut() } {
        builder.data_callback = callback;
        builder.data_user_data = user_data as usize;
    }
}

unsafe extern "C" fn ignore_error_callback(_builder: *mut Builder, _callback: usize, _user_data: *mut c_void) {}

unsafe extern "C" fn ignore_builder_setting(_builder: *mut Builder, _value: i32) {}

unsafe extern "C" fn open_stream(builder: *mut Builder, out: *mut *mut Stream) -> i32 {
    let (Some(builder), false) = (unsafe { builder.as_ref() }, out.is_null()) else { return AAUDIO_ERROR_NULL };
    let device = if builder.direction == AAUDIO_DIRECTION_INPUT { SDL_AUDIO_DEVICE_DEFAULT_RECORDING } else { SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK };
    let Some((spec, sample_frames)) = device_format(device) else { return AAUDIO_ERROR_INTERNAL };
    let handle = Box::into_raw(Box::new(Stream {
        direction: builder.direction,
        spec,
        sample_frames,
        data_callback: builder.data_callback,
        data_user_data: builder.data_user_data,
        sdl_stream: AtomicPtr::new(std::ptr::null_mut()),
        state: Mutex::new(AAUDIO_STREAM_STATE_OPEN),
        changed: Condvar::new(),
        callback_paused: AtomicBool::new(true),
        callback_thread: OnceLock::new(),
    }));
    let sdl_stream = unsafe { SDL_OpenAudioDeviceStream(device, &spec, Some(audio_callback), handle.cast()) };
    if sdl_stream.is_null() {
        log!("aaudio: SDL_OpenAudioDeviceStream failed: {}", sdl3::get_error());
        drop(unsafe { Box::from_raw(handle) });
        return AAUDIO_ERROR_INTERNAL;
    }
    unsafe { (*handle).sdl_stream.store(sdl_stream, Ordering::Release) };
    let Some((_, opened_frames)) = device_format(unsafe { SDL_GetAudioStreamDevice(sdl_stream) }) else {
        unsafe { close(handle) };
        return AAUDIO_ERROR_INTERNAL;
    };
    unsafe { (*handle).sample_frames = opened_frames };
    log!(
        "aaudio: opened an {} stream, {} Hz, {} channels, {} frames per burst",
        if builder.direction == AAUDIO_DIRECTION_INPUT { "input" } else { "output" },
        spec.freq,
        spec.channels,
        opened_frames
    );
    unsafe { *out = handle };
    AAUDIO_OK
}

unsafe extern "C" fn get_frames_per_burst(stream: *mut Stream) -> i32 {
    unsafe { self::stream(stream) }.map_or(0, |s| s.sample_frames)
}

unsafe extern "C" fn get_buffer_capacity(stream: *mut Stream) -> i32 {
    unsafe { self::stream(stream) }.map_or(0, |s| s.sample_frames)
}

unsafe extern "C" fn get_buffer_size(stream: *mut Stream) -> i32 {
    unsafe { self::stream(stream) }.map_or(0, |s| s.sample_frames)
}

unsafe extern "C" fn set_buffer_size(stream: *mut Stream, _frames: i32) -> i32 {
    if stream.is_null() { AAUDIO_ERROR_NULL } else { AAUDIO_OK }
}

unsafe extern "C" fn get_format(stream: *mut Stream) -> i32 {
    unsafe { self::stream(stream) }.map_or(AAUDIO_ERROR_NULL, |s| if s.spec.format == SDL_AUDIO_S16LE { AAUDIO_FORMAT_PCM_I16 } else { AAUDIO_FORMAT_PCM_FLOAT })
}

unsafe extern "C" fn get_sample_rate(stream: *mut Stream) -> i32 {
    unsafe { self::stream(stream) }.map_or(0, |s| s.spec.freq)
}

unsafe extern "C" fn get_state(stream: *mut Stream) -> i32 {
    unsafe { self::stream(stream) }.map_or(AAUDIO_ERROR_NULL, |s| *s.state())
}

unsafe extern "C" fn get_channel_count(stream: *mut Stream) -> i32 {
    unsafe { self::stream(stream) }.map_or(AAUDIO_ERROR_NULL, |s| s.spec.channels)
}

unsafe extern "C" fn get_xrun_count(_stream: *mut Stream) -> i32 {
    0
}

unsafe extern "C" fn request_start(stream: *mut Stream) -> i32 {
    let Some(stream) = (unsafe { self::stream(stream) }) else { return AAUDIO_ERROR_NULL };
    let previous = std::mem::replace(&mut *stream.state(), AAUDIO_STREAM_STATE_STARTING);
    if !unsafe { SDL_ResumeAudioStreamDevice(stream.sdl_stream()) } {
        log!("aaudio: failed to start the audio stream: {}", sdl3::get_error());
        stream.set_state(previous);
        return AAUDIO_ERROR_INTERNAL;
    }
    stream.callback_paused.store(false, Ordering::Release);
    stream.set_state(AAUDIO_STREAM_STATE_STARTED);
    AAUDIO_OK
}

unsafe extern "C" fn request_pause(stream: *mut Stream) -> i32 {
    let Some(stream) = (unsafe { self::stream(stream) }) else { return AAUDIO_ERROR_NULL };
    if stream.input() {
        return AAUDIO_ERROR_UNIMPLEMENTED;
    }
    unsafe { SDL_PauseAudioStreamDevice(stream.sdl_stream()) };
    stream.set_state(AAUDIO_STREAM_STATE_PAUSED);
    AAUDIO_OK
}

unsafe extern "C" fn request_stop(stream: *mut Stream) -> i32 {
    let Some(stream) = (unsafe { self::stream(stream) }) else { return AAUDIO_ERROR_NULL };
    unsafe { SDL_PauseAudioStreamDevice(stream.sdl_stream()) };
    stream.set_state(AAUDIO_STREAM_STATE_STOPPED);
    AAUDIO_OK
}

unsafe extern "C" fn release(stream: *mut Stream) -> i32 {
    let Some(stream) = (unsafe { self::stream(stream) }) else { return AAUDIO_ERROR_NULL };
    stream.release();
    AAUDIO_OK
}

unsafe extern "C" fn close(handle: *mut Stream) -> i32 {
    let Some(stream) = (unsafe { self::stream(handle) }) else { return AAUDIO_ERROR_NULL };
    if stream.on_callback_thread() {
        return AAUDIO_ERROR_INVALID_STATE;
    }
    stream.set_state(AAUDIO_STREAM_STATE_CLOSING);
    stream.release();
    stream.set_state(AAUDIO_STREAM_STATE_CLOSED);
    drop(unsafe { Box::from_raw(handle) });
    AAUDIO_OK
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

unsafe extern "C" fn read(stream: *mut Stream, buffer: *mut c_void, frames: i32, _timeout_nanos: i64) -> i32 {
    let Some(stream) = (unsafe { self::stream(stream) }) else { return AAUDIO_ERROR_NULL };
    match unsafe { SDL_GetAudioStreamData(stream.sdl_stream(), buffer, frames * stream.frame_size()) } {
        -1 => AAUDIO_ERROR_INTERNAL,
        bytes => bytes / stream.frame_size(),
    }
}

pub fn register(table: &mut HashMap<&'static str, usize>) {
    register!(table,
        "AAudio_createStreamBuilder" => create_stream_builder,
        "AAudioStreamBuilder_openStream" => open_stream,
        "AAudioStreamBuilder_setBufferCapacityInFrames" => ignore_builder_setting,
        "AAudioStreamBuilder_setDirection" => set_direction,
        "AAudioStreamBuilder_setPerformanceMode" => ignore_builder_setting,
        "AAudioStreamBuilder_setDataCallback" => set_data_callback,
        "AAudioStreamBuilder_setErrorCallback" => ignore_error_callback,
        "AAudioStreamBuilder_delete" => builder_delete,
        "AAudioStreamBuilder_setFormat" => ignore_builder_setting,
        "AAudioStreamBuilder_setUsage" => ignore_builder_setting,
        "AAudioStreamBuilder_setInputPreset" => ignore_builder_setting,
        "AAudioStream_getFramesPerBurst" => get_frames_per_burst,
        "AAudioStream_getBufferCapacityInFrames" => get_buffer_capacity,
        "AAudioStream_getBufferSizeInFrames" => get_buffer_size,
        "AAudioStream_setBufferSizeInFrames" => set_buffer_size,
        "AAudioStream_getFormat" => get_format,
        "AAudioStream_getSampleRate" => get_sample_rate,
        "AAudioStream_getState" => get_state,
        "AAudioStream_getChannelCount" => get_channel_count,
        "AAudioStream_getXRunCount" => get_xrun_count,
        "AAudioStream_requestStart" => request_start,
        "AAudioStream_requestPause" => request_pause,
        "AAudioStream_requestStop" => request_stop,
        "AAudioStream_release" => release,
        "AAudioStream_close" => close,
        "AAudioStream_waitForStateChange" => wait_for_state_change,
        "AAudioStream_read" => read,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::AtomicUsize;

    use sdl3::sys::audio::SDL_AUDIO_S16BE;

    static FRAMES: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn count(_stream: *mut Stream, _user: *mut c_void, _data: *mut c_void, frames: i32) -> i32 {
        FRAMES.fetch_add(frames as usize, Ordering::Relaxed);
        AAUDIO_CALLBACK_RESULT_CONTINUE
    }

    #[test]
    fn closest_valid_format_keeps_float_precision_and_falls_back_to_s16() {
        assert_eq!(closest_valid_format(SDL_AUDIO_S32BE), SDL_AUDIO_F32LE);
        assert_eq!(closest_valid_format(SDL_AUDIO_F32BE), SDL_AUDIO_F32LE);
        assert_eq!(closest_valid_format(SDL_AUDIO_S16BE), SDL_AUDIO_S16LE);
        assert_eq!(closest_valid_format(SDL_AudioFormat::U8), SDL_AUDIO_S16LE);
    }

    #[test]
    fn output_stream_pulls_frames_from_the_data_callback() {
        assert!(crate::bionic::resolve("AAudioStream_requestStart").is_some());
        let Some((device, _)) = playback_format() else { return };
        unsafe {
            let mut builder = std::ptr::null_mut();
            assert_eq!(create_stream_builder(&mut builder), AAUDIO_OK);
            set_data_callback(builder, Some(count), std::ptr::null_mut());
            let mut stream = std::ptr::null_mut();
            assert_eq!(open_stream(builder, &mut stream), AAUDIO_OK);
            builder_delete(builder);
            assert_eq!((get_sample_rate(stream), get_channel_count(stream)), (device.freq, device.channels));
            assert_eq!(request_start(stream), AAUDIO_OK);
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(request_stop(stream), AAUDIO_OK);
            let mut next = 0;
            assert_eq!(wait_for_state_change(stream, AAUDIO_STREAM_STATE_STARTED, &mut next, 1_000_000), AAUDIO_OK);
            assert_eq!(next, AAUDIO_STREAM_STATE_STOPPED);
            assert_eq!(close(stream), AAUDIO_OK);
        }
        let pulled = FRAMES.load(Ordering::Relaxed);
        let rate = device.freq as usize;
        assert!((rate / 5..rate).contains(&pulled), "{pulled} frames pulled in 300 ms");
    }
}
