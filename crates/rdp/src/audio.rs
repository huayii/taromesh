//! Microphone capture for the `_rdp` audio channel.

use anyhow::{Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use tokio::sync::mpsc;

pub struct AudioCapture {
    pub sample_rate: u32,
    pub channels: u16,
    pub packets: mpsc::Receiver<Vec<i16>>,
    // Keeping the stream alive keeps the device callback running.
    _stream: cpal::Stream,
}

impl AudioCapture {
    pub fn start(device_name: &str) -> Result<Self> {
        let host = cpal::default_host();
        let device = if device_name.trim().is_empty() {
            host.default_input_device()
                .context("没有可用的音频输入设备")?
        } else {
            let wanted = device_name.trim().to_ascii_lowercase();
            host.input_devices()
                .context("枚举音频输入设备失败")?
                .find(|device| {
                    device
                        .description()
                        .map(|description| {
                            description.name().to_ascii_lowercase().contains(&wanted)
                        })
                        .unwrap_or(false)
                })
                .with_context(|| format!("找不到音频输入设备: {device_name}"))?
        };
        let supported = device
            .default_input_config()
            .context("读取音频输入默认配置失败")?;
        let sample_rate = supported.sample_rate();
        let channels = supported.channels();
        let target_samples = ((sample_rate as usize / 50) * channels as usize).max(1);
        let (tx, packets) = mpsc::channel::<Vec<i16>>(8);

        let stream = match supported.sample_format() {
            cpal::SampleFormat::F32 => {
                let config = supported.config();
                let mut buffer = Vec::with_capacity(target_samples * 2);
                let tx = tx.clone();
                device
                    .build_input_stream(
                        config,
                        move |data: &[f32], _| {
                            for sample in data {
                                buffer.push((sample.clamp(-1.0, 1.0) * 32767.0) as i16);
                            }
                            while buffer.len() >= target_samples {
                                let frame: Vec<i16> = buffer.drain(..target_samples).collect();
                                let _ = tx.try_send(frame);
                            }
                        },
                        |error| tracing::warn!(%error, "音频输入流错误"),
                        None,
                    )
                    .context("创建 F32 音频输入流失败")?
            }
            cpal::SampleFormat::I16 => {
                let config = supported.config();
                let mut buffer = Vec::with_capacity(target_samples * 2);
                let tx = tx.clone();
                device
                    .build_input_stream(
                        config,
                        move |data: &[i16], _| {
                            buffer.extend_from_slice(data);
                            while buffer.len() >= target_samples {
                                let frame: Vec<i16> = buffer.drain(..target_samples).collect();
                                let _ = tx.try_send(frame);
                            }
                        },
                        |error| tracing::warn!(%error, "音频输入流错误"),
                        None,
                    )
                    .context("创建 I16 音频输入流失败")?
            }
            cpal::SampleFormat::U16 => {
                let config = supported.config();
                let mut buffer = Vec::with_capacity(target_samples * 2);
                let tx = tx.clone();
                device
                    .build_input_stream(
                        config,
                        move |data: &[u16], _| {
                            for sample in data {
                                buffer.push((i32::from(*sample) - 32768) as i16);
                            }
                            while buffer.len() >= target_samples {
                                let frame: Vec<i16> = buffer.drain(..target_samples).collect();
                                let _ = tx.try_send(frame);
                            }
                        },
                        |error| tracing::warn!(%error, "音频输入流错误"),
                        None,
                    )
                    .context("创建 U16 音频输入流失败")?
            }
            cpal::SampleFormat::I32 => {
                let config = supported.config();
                let mut buffer = Vec::with_capacity(target_samples * 2);
                let tx = tx.clone();
                device
                    .build_input_stream(
                        config,
                        move |data: &[i32], _| {
                            for sample in data {
                                buffer.push((sample >> 16) as i16);
                            }
                            while buffer.len() >= target_samples {
                                let frame: Vec<i16> = buffer.drain(..target_samples).collect();
                                let _ = tx.try_send(frame);
                            }
                        },
                        |error| tracing::warn!(%error, "音频输入流错误"),
                        None,
                    )
                    .context("创建 I32 音频输入流失败")?
            }
            cpal::SampleFormat::F64 => {
                let config = supported.config();
                let mut buffer = Vec::with_capacity(target_samples * 2);
                let tx = tx.clone();
                device
                    .build_input_stream(
                        config,
                        move |data: &[f64], _| {
                            for sample in data {
                                buffer.push((sample.clamp(-1.0, 1.0) * 32767.0) as i16);
                            }
                            while buffer.len() >= target_samples {
                                let frame: Vec<i16> = buffer.drain(..target_samples).collect();
                                let _ = tx.try_send(frame);
                            }
                        },
                        |error| tracing::warn!(%error, "音频输入流错误"),
                        None,
                    )
                    .context("创建 F64 音频输入流失败")?
            }
            format => anyhow::bail!("不支持音频采样格式: {format:?}"),
        };
        stream.play().context("启动音频输入流失败")?;
        let device_name = device
            .description()
            .map(|description| description.name().to_owned())
            .unwrap_or_default();
        tracing::info!(device = %device_name, sample_rate, channels, "远程桌面音频采集已启动");
        Ok(Self {
            sample_rate,
            channels,
            packets,
            _stream: stream,
        })
    }
}
