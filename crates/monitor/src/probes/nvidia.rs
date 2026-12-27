//! Isolated `nvidia-smi` GPU probe script run on its own exec channel.

/// Sentinel emitted when `nvidia-smi` is absent on the remote host.
pub const NO_GPU_SENTINEL: &str = "===TORII_NO_GPU===";

/// Build the GPU probe command querying the fixed CSV column set.
pub fn gpu_probe_script() -> String {
    let inner = "if command -v nvidia-smi >/dev/null 2>&1; then \
        nvidia-smi --query-gpu=driver_version,uuid,name,memory.total,memory.used,utilization.gpu,utilization.memory,temperature.gpu,fan.speed \
        --format=csv,noheader,nounits 2>&1; \
        else printf \"%s\\n\" \"===TORII_NO_GPU===\"; fi";
    format!("/usr/bin/env LC_ALL=C LANG=C /bin/sh -c '{inner}'")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_probe_script_shape() {
        let script = gpu_probe_script();
        assert!(script.starts_with("/usr/bin/env LC_ALL=C LANG=C /bin/sh -c '"));
        assert!(script.contains(NO_GPU_SENTINEL));
        assert!(script.contains("command -v nvidia-smi"));
        for column in [
            "driver_version",
            "uuid",
            "name",
            "memory.total",
            "memory.used",
            "utilization.gpu",
            "utilization.memory",
            "temperature.gpu",
            "fan.speed",
        ] {
            assert!(script.contains(column), "missing column {column}");
        }
        assert!(script.contains("csv,noheader,nounits"));
        assert!(!script.contains('\n'));
        assert!(!script.contains('\r'));
        assert!(!script.to_lowercase().contains("sleep"));
    }
}
