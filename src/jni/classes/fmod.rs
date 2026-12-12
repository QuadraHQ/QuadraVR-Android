use super::{Call, Registry};
use crate::android::aaudio;
use crate::jni::heap::Value;

const FALLBACK_SAMPLE_RATE: i32 = 48_000;
const FALLBACK_BLOCK_SIZE: i32 = 1024;

fn yes(_call: &Call) -> Value {
    Value::Boolean(true)
}

fn output_sample_rate(_call: &Call) -> Value {
    Value::Int(aaudio::playback_format().map_or(FALLBACK_SAMPLE_RATE, |(spec, _)| spec.freq))
}

fn output_block_size(_call: &Call) -> Value {
    Value::Int(aaudio::playback_format().map_or(FALLBACK_BLOCK_SIZE, |(_, frames)| frames))
}

pub fn register(registry: &mut Registry) {
    registry.insert("org/fmod/FMOD.checkInit", yes);
    registry.insert("org/fmod/FMOD.supportsAAudio", yes);
    registry.insert("org/fmod/FMOD.supportsLowLatency", yes);
    registry.insert("org/fmod/FMOD.getOutputSampleRate", output_sample_rate);
    registry.insert("org/fmod/FMOD.getOutputBlockSize", output_block_size);
}
