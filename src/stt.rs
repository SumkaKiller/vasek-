use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

pub struct SttWorker {
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl SttWorker {
    pub fn start() -> Result<Self, Box<dyn std::error::Error>> {
        println!("[stt: загружаю GigaAM v4...]");
        let mut child = Command::new("python")
            .env("PYTHONUTF8", "1")
            .env("HF_HUB_DISABLE_SYMLINKS_WARNING", "1")
            .env("HF_HUB_OFFLINE", "1")
            .arg("-u")
            .arg("stt_worker.py")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;

        let stdin = child.stdin.take().ok_or("Не удалось открыть stdin stt_worker")?;
        let stdout_raw = child.stdout.take().ok_or("Не удалось открыть stdout stt_worker")?;
        let mut stdout = BufReader::new(stdout_raw);

        let mut ready = String::new();
        stdout.read_line(&mut ready)?;
        if ready.trim() != "READY" {
            return Err(format!("stt_worker не запустился: {}", ready.trim()).into());
        }
        println!("[stt: готов]");

        Ok(Self {
            _child: child,
            stdin,
            stdout,
        })
    }

    pub fn transcribe(&mut self, wav_path: &std::path::Path) -> Result<String, Box<dyn std::error::Error>> {
        writeln!(self.stdin, "{}", wav_path.display())?;
        self.stdin.flush()?;

        let mut line = String::new();
        self.stdout.read_line(&mut line)?;
        let text = line.trim().to_string();
        if let Some(err) = text.strip_prefix("__ERR__:") {
            return Err(format!("Ошибка STT: {}", err).into());
        }
        Ok(text)
    }
}

pub fn record_until_enter() -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or("Микрофон не найден")?;
    let config = device.default_input_config()?;
    let sample_rate = config.sample_rate();
    let channels = config.channels() as usize;

    let samples: Arc<Mutex<Vec<i16>>> = Arc::new(Mutex::new(Vec::new()));
    let samples_clone = Arc::clone(&samples);

    let err_fn = |err| {
        let msg = format!("{}", err);
        if !msg.contains("underrun") {
            eprintln!("[ошибка микрофона: {}]", msg);
        }
    };

    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => device.build_input_stream(
            config.into(),
            move |data: &[f32], _| {
                if let Ok(mut buf) = samples_clone.lock() {
                    for frame in data.chunks(channels) {
                        let mono = frame.iter().copied().sum::<f32>() / channels as f32;
                        let s = (mono.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
                        buf.push(s);
                    }
                }
            },
            err_fn,
            None,
        )?,
        cpal::SampleFormat::I16 => device.build_input_stream(
            config.into(),
            move |data: &[i16], _| {
                if let Ok(mut buf) = samples_clone.lock() {
                    for frame in data.chunks(channels) {
                        let sum: i32 = frame.iter().map(|&s| s as i32).sum();
                        buf.push((sum / channels as i32) as i16);
                    }
                }
            },
            err_fn,
            None,
        )?,
        cpal::SampleFormat::U16 => device.build_input_stream(
            config.into(),
            move |data: &[u16], _| {
                if let Ok(mut buf) = samples_clone.lock() {
                    for frame in data.chunks(channels) {
                        let sum: i32 = frame.iter().map(|&s| (s as i32) - 32768).sum();
                        buf.push((sum / channels as i32) as i16);
                    }
                }
            },
            err_fn,
            None,
        )?,
        other => return Err(format!("Неподдерживаемый формат микрофона: {:?}", other).into()),
    };

    stream.play()?;
    print!("[слушаю... нажми Enter, когда договоришь]");
    std::io::stdout().flush()?;

    let mut dummy = String::new();
    std::io::stdin().read_line(&mut dummy)?;
    drop(stream);

    let pcm = samples.lock().map_err(|_| "Mutex poisoned")?.clone();
    let wav_path = std::env::temp_dir().join(format!("vasek_stt_{}.wav", std::process::id()));
    write_wav(&wav_path, sample_rate, &pcm)?;

    Ok(wav_path)
}

fn write_wav(
    path: &std::path::Path,
    sample_rate: u32,
    samples: &[i16],
) -> Result<(), Box<dyn std::error::Error>> {
    let data_bytes = (samples.len() * 2) as u32;
    let file_size = 36 + data_bytes;
    let byte_rate = sample_rate * 2;

    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&file_size.to_le_bytes());
    buf.extend_from_slice(b"WAVEfmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&byte_rate.to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        buf.extend_from_slice(&s.to_le_bytes());
    }

    std::fs::write(path, buf)?;
    Ok(())
}
