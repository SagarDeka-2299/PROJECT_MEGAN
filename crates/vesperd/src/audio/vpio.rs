//! macOS VoiceProcessingIO backend: one Apple audio unit owns mic + speaker
//! and cancels VESPER's own voice from the mic in the OS (what FaceTime uses),
//! so genuine user barge-in survives and self-interruption can't happen.
//!
//! The unit runs mono Float32 at the pipeline input rate in both directions;
//! the playback feeder resamples the session output to that rate.

use std::sync::Arc;
use std::thread::JoinHandle;

use anyhow::Context as _;
use coreaudio::audio_unit::audio_format::LinearPcmFlags;
use coreaudio::audio_unit::render_callback::{self, data};
use coreaudio::audio_unit::{AudioUnit, Element, IOType, SampleFormat, Scope, StreamFormat};
use coreaudio::sys;
use tokio::sync::mpsc;

use super::ring::{self, Shared};

/// The running unit; dropping it stops the unit and frees its callbacks.
pub struct Device(#[allow(dead_code)] AudioUnit);

pub fn start(
    rate: u32,
    output_rate: u32,
    mic_tx: mpsc::UnboundedSender<Vec<u8>>,
    spk_rx: mpsc::Receiver<Vec<u8>>,
    shared: Arc<Shared>,
) -> anyhow::Result<(Device, Vec<JoinHandle<()>>)> {
    let mut au = AudioUnit::new(IOType::VoiceProcessingIO).context("creating VoiceProcessingIO unit")?;
    // EnableIO and stream formats can only be set on an uninitialized unit.
    au.uninitialize().context("uninitializing VPIO for configuration")?;
    let on: u32 = 1;
    au.set_property(sys::kAudioOutputUnitProperty_EnableIO, Scope::Input, Element::Input, Some(&on))
        .context("enabling VPIO input")?;
    au.set_property(sys::kAudioOutputUnitProperty_EnableIO, Scope::Output, Element::Output, Some(&on))
        .context("enabling VPIO output")?;
    let asbd = StreamFormat {
        sample_rate: rate as f64,
        sample_format: SampleFormat::F32,
        flags: LinearPcmFlags::IS_FLOAT | LinearPcmFlags::IS_PACKED,
        channels: 1,
    }
    .to_asbd();
    au.set_property(sys::kAudioUnitProperty_StreamFormat, Scope::Output, Element::Input, Some(&asbd))
        .context("setting VPIO mic format")?;
    au.set_property(sys::kAudioUnitProperty_StreamFormat, Scope::Input, Element::Output, Some(&asbd))
        .context("setting VPIO speaker format")?;

    let (mut renderer, playback) = ring::playback(spk_rx, output_rate, rate, shared.clone(), None)?;
    let (mut capturer, capture) = ring::capture(mic_tx, rate, 1, rate, shared, None)?;

    // Speaker (also the AEC reference). Real-time safe: ring pop only.
    au.set_render_callback(move |args: render_callback::Args<data::Interleaved<f32>>| {
        renderer.fill(args.data.buffer);
        Ok(())
    })
    .context("setting VPIO render callback")?;
    // Echo-cancelled mic. Real-time safe: ring push only.
    au.set_input_callback(move |args: render_callback::Args<data::Interleaved<f32>>| {
        capturer.push(args.data.buffer, |x| x);
        Ok(())
    })
    .context("setting VPIO input callback")?;

    au.initialize().context("initializing VPIO unit")?;
    au.start().context("starting VPIO unit")?;
    tracing::info!(target: "audio", rate, "🎙️🔊 VoiceProcessingIO duplex (OS echo cancellation) online");
    Ok((Device(au), vec![playback, capture]))
}
