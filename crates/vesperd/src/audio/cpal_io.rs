//! cpal backend: separate default input/output streams (optionally with
//! WebRTC AEC3 between them). `cpal::Stream` is `!Send` on macOS, so one device
//! thread opens and owns both streams until the [`Device`] is dropped.

use std::sync::mpsc as std_mpsc;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use anyhow::{anyhow, Context};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SampleRate, SizedSample, StreamConfig};
use tokio::sync::mpsc;

use super::ring::{self, Capturer, Renderer, Shared};
use super::Aec;

/// Owns the device thread; dropping it stops and releases both streams.
pub struct Device {
    stop: Option<std_mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Device {
    fn drop(&mut self) {
        drop(self.stop.take()); // wakes the device thread
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

type Started = anyhow::Result<Vec<JoinHandle<()>>>;

pub fn start(
    input_rate: u32,
    output_rate: u32,
    mic_tx: mpsc::UnboundedSender<Vec<u8>>,
    spk_rx: mpsc::Receiver<Vec<u8>>,
    shared: Arc<Shared>,
) -> anyhow::Result<(Device, Vec<JoinHandle<()>>)> {
    let (ready_tx, ready_rx) = std_mpsc::channel::<Started>();
    let (stop_tx, stop_rx) = std_mpsc::channel::<()>();
    let thread = thread::Builder::new().name("audio-device".into()).spawn(move || {
        match open(input_rate, output_rate, mic_tx, spk_rx, shared) {
            Ok((streams, workers)) => {
                let _ = ready_tx.send(Ok(workers));
                let _ = stop_rx.recv(); // parked until the Device is dropped
                drop(streams);
            }
            Err(e) => {
                let _ = ready_tx.send(Err(e));
            }
        }
    })?;
    let device = Device { stop: Some(stop_tx), thread: Some(thread) };
    let workers = ready_rx.recv().map_err(|_| anyhow!("audio device thread died during start"))??;
    Ok((device, workers))
}

fn open(
    input_rate: u32,
    output_rate: u32,
    mic_tx: mpsc::UnboundedSender<Vec<u8>>,
    spk_rx: mpsc::Receiver<Vec<u8>>,
    shared: Arc<Shared>,
) -> anyhow::Result<([cpal::Stream; 2], Vec<JoinHandle<()>>)> {
    let host = cpal::default_host();
    let mic = host.default_input_device().context("no default input device")?;
    let spk = host.default_output_device().context("no default output device")?;
    let in_cfg = mic.default_input_config().context("default input config")?;
    // Prefer the pipeline's output rate so no device-side resampling is needed.
    let want = SampleRate(output_rate);
    let out_cfg = match spk.supported_output_configs() {
        Ok(mut it) => it.find(|c| c.min_sample_rate() <= want && want <= c.max_sample_rate()).map(|c| c.with_sample_rate(want)),
        Err(_) => None,
    };
    let out_cfg = match out_cfg {
        Some(c) => c,
        None => spk.default_output_config().context("default output config")?,
    };
    let (in_rate, in_ch, in_fmt) = (in_cfg.sample_rate().0, in_cfg.channels() as usize, in_cfg.sample_format());
    let (out_rate, out_ch, out_fmt) = (out_cfg.sample_rate().0, out_cfg.channels() as usize, out_cfg.sample_format());
    tracing::info!(target: "audio", in_rate, in_ch, ?in_fmt, out_rate, out_ch, ?out_fmt, "🎤🔊 cpal devices opened");

    let aec = echo_canceller(input_rate, out_rate);
    let (renderer, playback) = ring::playback(spk_rx, output_rate, out_rate, shared.clone(), aec.clone())?;
    let (capturer, capture) = ring::capture(mic_tx, in_rate, in_ch, input_rate, shared, aec)?;

    let in_cfg: StreamConfig = in_cfg.into();
    let out_cfg: StreamConfig = out_cfg.into();
    let input = match in_fmt {
        SampleFormat::F32 => input_stream::<f32>(&mic, &in_cfg, capturer)?,
        SampleFormat::I16 => input_stream::<i16>(&mic, &in_cfg, capturer)?,
        SampleFormat::U16 => input_stream::<u16>(&mic, &in_cfg, capturer)?,
        other => anyhow::bail!("unsupported input sample format {other:?}"),
    };
    let output = match out_fmt {
        SampleFormat::F32 => output_stream::<f32>(&spk, &out_cfg, out_ch, renderer)?,
        SampleFormat::I16 => output_stream::<i16>(&spk, &out_cfg, out_ch, renderer)?,
        SampleFormat::U16 => output_stream::<u16>(&spk, &out_cfg, out_ch, renderer)?,
        other => anyhow::bail!("unsupported output sample format {other:?}"),
    };
    input.play().context("starting input stream")?;
    output.play().context("starting output stream")?;
    Ok(([input, output], vec![playback, capture]))
}

#[cfg(feature = "aec-webrtc")]
fn echo_canceller(rate: u32, render_rate: u32) -> Option<Arc<Aec>> {
    match Aec::new(rate, render_rate) {
        Ok(a) => {
            tracing::info!(target: "aec", rate, render_rate, "🔇 WebRTC AEC3 enabled");
            Some(Arc::new(a))
        }
        Err(e) => {
            tracing::warn!(target: "aec", "AEC init failed — running without echo cancellation: {e:#}");
            None
        }
    }
}

#[cfg(not(feature = "aec-webrtc"))]
fn echo_canceller(_: u32, _: u32) -> Option<Arc<Aec>> {
    None
}

fn input_stream<T>(dev: &cpal::Device, cfg: &StreamConfig, mut c: Capturer) -> anyhow::Result<cpal::Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    Ok(dev.build_input_stream(
        cfg,
        move |data: &[T], _| c.push(data, f32::from_sample),
        |e| tracing::error!(target: "audio", "mic stream error: {e}"),
        None,
    )?)
}

fn output_stream<T>(dev: &cpal::Device, cfg: &StreamConfig, channels: usize, mut r: Renderer) -> anyhow::Result<cpal::Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let ch = channels.max(1);
    let mut mono = vec![0.0f32; 4096]; // allocated once, reused by every callback
    Ok(dev.build_output_stream(
        cfg,
        move |out: &mut [T], _| {
            for block in out.chunks_mut(mono.len() * ch) {
                let n = block.len() / ch;
                r.fill(&mut mono[..n]);
                for (frame, &s) in block.chunks_mut(ch).zip(&mono[..n]) {
                    frame.fill(T::from_sample(s));
                }
            }
        },
        |e| tracing::error!(target: "audio", "speaker stream error: {e}"),
        None,
    )?)
}
