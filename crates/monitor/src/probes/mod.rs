//! Single-line POSIX shell monitor scripts (LC_ALL=C) and isolated NVIDIA GPU probes.

pub mod nvidia;
pub mod posix;

pub use nvidia::{NO_GPU_SENTINEL, gpu_probe_script};
pub use posix::core_probe_script;
