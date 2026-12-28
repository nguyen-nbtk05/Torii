//! Pure-Rust RDP RDPSND audio redirection with headless fallback and live mute toggling.

use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use domain::model::AudioStatus;
use ironrdp_rdpsnd::client::{NoopRdpsndBackend, RdpsndClientHandler};
use ironrdp_rdpsnd::pdu::{AudioFormat, AudioFormatFlags, PitchPdu, VolumePdu};
use ironrdp_rdpsnd_native::cpal::RdpsndBackend;
use ironrdp_rdpsnd_native::{Direction, list_devices};

/// Output audio device probe abstraction so unit tests can simulate headless hosts deterministically.
pub trait AudioDeviceProbe: Send + Sync {
    fn has_output_device(&self) -> bool;
}

/// Live OS audio device probe via `cpal`.
#[derive(Debug, Default)]
pub struct SystemAudioProbe;

impl AudioDeviceProbe for SystemAudioProbe {
    fn has_output_device(&self) -> bool {
        !list_devices(Direction::Output).is_empty()
    }
}

/// RDPSND handler wrapping a real backend with lock-free live mute support.
#[derive(Debug)]
struct MutableRdpsndHandler {
    inner: Box<dyn RdpsndClientHandler>,
    muted: Arc<AtomicBool>,
}

impl MutableRdpsndHandler {
    fn new(inner: Box<dyn RdpsndClientHandler>, muted: Arc<AtomicBool>) -> Self {
        Self { inner, muted }
    }
}

impl RdpsndClientHandler for MutableRdpsndHandler {
    fn get_flags(&self) -> AudioFormatFlags {
        self.inner.get_flags()
    }

    fn get_formats(&self) -> &[AudioFormat] {
        self.inner.get_formats()
    }

    fn choose_formats(&self, server_formats: &[AudioFormat]) -> Vec<AudioFormat> {
        self.inner.choose_formats(server_formats)
    }

    fn wave(&mut self, format: &AudioFormat, ts: u32, data: Cow<'_, [u8]>) {
        if self.muted.load(Ordering::Acquire) {
            return;
        }
        self.inner.wave(format, ts, data);
    }

    fn playback_latency(&self) -> Duration {
        self.inner.playback_latency()
    }

    fn set_volume(&mut self, volume: VolumePdu) {
        self.inner.set_volume(volume);
    }

    fn set_pitch(&mut self, pitch: PitchPdu) {
        self.inner.set_pitch(pitch);
    }

    fn close(&mut self) {
        self.inner.close();
    }
}

/// Construct the RDPSND channel handler and initial `AudioStatus`, degrading gracefully on disabled or headless hosts.
pub fn initialize_rdp_audio_with_probe(
    enabled: bool,
    muted: Arc<AtomicBool>,
    probe: &dyn AudioDeviceProbe,
) -> (Box<dyn RdpsndClientHandler>, AudioStatus) {
    if !enabled {
        return (
            Box::new(NoopRdpsndBackend),
            AudioStatus::Unavailable {
                reason: "audio redirection disabled in profile".into(),
            },
        );
    }

    if !probe.has_output_device() {
        return (
            Box::new(NoopRdpsndBackend),
            AudioStatus::Unavailable {
                reason: "no audio output device available on this host".into(),
            },
        );
    }

    let handler = MutableRdpsndHandler::new(Box::new(RdpsndBackend::new()), Arc::clone(&muted));
    let status = if muted.load(Ordering::Acquire) {
        AudioStatus::Muted
    } else {
        AudioStatus::Playing
    };
    (Box::new(handler), status)
}

/// Compute the updated `AudioStatus` when toggling mute live during a session.
pub fn toggled_audio_status(current: &AudioStatus, muted: bool) -> AudioStatus {
    match current {
        AudioStatus::Unavailable { .. } => current.clone(),
        AudioStatus::Playing | AudioStatus::Muted => {
            if muted {
                AudioStatus::Muted
            } else {
                AudioStatus::Playing
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ironrdp_rdpsnd::pdu::WaveFormat;
    use std::sync::atomic::AtomicUsize;

    struct FakeProbe(bool);
    impl AudioDeviceProbe for FakeProbe {
        fn has_output_device(&self) -> bool {
            self.0
        }
    }

    #[derive(Debug)]
    struct CountingRdpsndHandler {
        calls: Arc<AtomicUsize>,
        formats: Vec<AudioFormat>,
    }

    impl RdpsndClientHandler for CountingRdpsndHandler {
        fn get_formats(&self) -> &[AudioFormat] {
            &self.formats
        }

        fn wave(&mut self, _format: &AudioFormat, _ts: u32, _data: Cow<'_, [u8]>) {
            self.calls.fetch_add(1, Ordering::Relaxed);
        }

        fn set_volume(&mut self, _volume: VolumePdu) {}
        fn set_pitch(&mut self, _pitch: PitchPdu) {}
        fn close(&mut self) {}
    }

    #[test]
    fn audio_disabled_and_headless_hosts_degrade_to_unavailable() {
        let muted = Arc::new(AtomicBool::new(false));

        let (_disabled_handler, disabled_status) =
            initialize_rdp_audio_with_probe(false, Arc::clone(&muted), &FakeProbe(true));
        assert!(matches!(disabled_status, AudioStatus::Unavailable { .. }));

        let (_headless_handler, headless_status) =
            initialize_rdp_audio_with_probe(true, Arc::clone(&muted), &FakeProbe(false));
        assert!(matches!(headless_status, AudioStatus::Unavailable { .. }));

        let (_enabled_handler, enabled_status) =
            initialize_rdp_audio_with_probe(true, muted, &FakeProbe(true));
        assert_eq!(enabled_status, AudioStatus::Playing);
        assert_eq!(
            toggled_audio_status(&enabled_status, true),
            AudioStatus::Muted
        );
        assert_eq!(
            toggled_audio_status(&headless_status, true),
            headless_status
        );
    }

    #[test]
    fn mutable_handler_suppresses_wave_playback_when_muted() {
        let calls = Arc::new(AtomicUsize::new(0));
        let muted = Arc::new(AtomicBool::new(false));
        let fmt = AudioFormat {
            format: WaveFormat::PCM,
            n_channels: 2,
            n_samples_per_sec: 44100,
            n_avg_bytes_per_sec: 176_400,
            n_block_align: 4,
            bits_per_sample: 16,
            data: None,
        };
        let mut wrapper = MutableRdpsndHandler::new(
            Box::new(CountingRdpsndHandler {
                calls: Arc::clone(&calls),
                formats: vec![fmt.clone()],
            }),
            Arc::clone(&muted),
        );

        wrapper.wave(&fmt, 1, Cow::Borrowed(&[1, 2, 3, 4]));
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        muted.store(true, Ordering::Release);
        wrapper.wave(&fmt, 2, Cow::Borrowed(&[1, 2, 3, 4]));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }
}
