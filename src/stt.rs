use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

const WAKE_WORDS: &[&str] = &["васек", "васян", "вася", "василий", "васюк", "васька"];

pub struct SttWorker {
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

fn python_bin() -> String {
    if let Ok(p) = std::env::var("VASEK_PYTHON") {
        if !p.trim().is_empty() {
            return p;
        }
    }
    if cfg!(windows) {
        "python".to_string()
    } else {
        "python3".to_string()
    }
}

impl SttWorker {
    pub fn start() -> Result<Self, Box<dyn std::error::Error>> {
        println!("[stt: загружаю GigaAM v4...]");
        let mut child = Command::new(python_bin())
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

    pub fn transcribe(
        &mut self,
        wav_path: &std::path::Path,
    ) -> Result<String, Box<dyn std::error::Error>> {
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

fn chunk_rms(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples
        .iter()
        .map(|&s| {
            let v = s as f64 / 32768.0;
            v * v
        })
        .sum();
    (sum_sq / samples.len() as f64).sqrt() as f32
}

/// Записывает речь с микрофона и автоматически останавливается по тишине (VAD).
/// `max_wait_secs == 0.0` означает ждать начала речи бесконечно (для режима /wake).
pub fn record_until_silence(
    max_wait_secs: f32,
    silence_secs: f32,
    prompt_msg: Option<&str>,
) -> Result<Option<std::path::PathBuf>, Box<dyn std::error::Error>> {
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or("Микрофон не найден")?;
    let config = device.default_input_config()?;
    let sample_rate = config.sample_rate();
    let channels = config.channels() as usize;

    let incoming: Arc<Mutex<Vec<i16>>> = Arc::new(Mutex::new(Vec::new()));
    let incoming_clone = Arc::clone(&incoming);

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
                if let Ok(mut buf) = incoming_clone.lock() {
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
                if let Ok(mut buf) = incoming_clone.lock() {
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
                if let Ok(mut buf) = incoming_clone.lock() {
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

    // Быстрая калибровка фонового шума комнаты (~250 мс)
    std::thread::sleep(Duration::from_millis(250));
    let calib_samples = {
        let mut buf = incoming.lock().map_err(|_| "Mutex poisoned")?;
        std::mem::take(&mut *buf)
    };
    let noise_rms = chunk_rms(&calib_samples);
    let speech_threshold = (noise_rms * 2.8).clamp(0.014, 0.10);
    let keep_threshold = speech_threshold * 0.65;

    if let Some(msg) = prompt_msg {
        println!("{}", msg);
    }

    let pre_roll_cap = (sample_rate as usize * 4) / 10; // 0.4 сек до начала речи
    let mut pre_roll: VecDeque<i16> = VecDeque::with_capacity(pre_roll_cap + 2048);
    let mut recorded: Vec<i16> = Vec::new();

    let wait_started = Instant::now();
    let mut speaking = false;
    let mut speech_started = Instant::now();
    let mut last_voice = Instant::now();

    loop {
        std::thread::sleep(Duration::from_millis(50));
        let chunk = {
            let mut buf = incoming.lock().map_err(|_| "Mutex poisoned")?;
            std::mem::take(&mut *buf)
        };
        if chunk.is_empty() {
            continue;
        }

        let rms = chunk_rms(&chunk);

        if !speaking {
            for &s in &chunk {
                pre_roll.push_back(s);
            }
            while pre_roll.len() > pre_roll_cap {
                pre_roll.pop_front();
            }

            if rms >= speech_threshold {
                speaking = true;
                speech_started = Instant::now();
                last_voice = Instant::now();
                recorded.extend(pre_roll.drain(..));
            } else if max_wait_secs > 0.0 && wait_started.elapsed().as_secs_f32() >= max_wait_secs {
                drop(stream);
                return Ok(None);
            }
        } else {
            recorded.extend_from_slice(&chunk);
            if rms >= keep_threshold {
                last_voice = Instant::now();
            }
            if last_voice.elapsed().as_secs_f32() >= silence_secs
                || speech_started.elapsed().as_secs_f32() >= 20.0
            {
                break;
            }
        }
    }

    drop(stream);

    if recorded.len() < (sample_rate as usize) / 4 {
        return Ok(None);
    }

    let wav_path = std::env::temp_dir().join(format!("vasek_stt_{}.wav", std::process::id()));
    write_wav(&wav_path, sample_rate, &recorded)?;
    Ok(Some(wav_path))
}

/// Проверяет, есть ли в распознанной фразе обращение «Васёк / Васян / Вася».
/// Возвращает:
/// - `None` — если имени нет;
/// - `Some("")` — если позвали просто по имени без вопроса;
/// - `Some(текст)` — если сразу сказали фразу целиком.
pub fn extract_wake_command(text: &str) -> Option<String> {
    let lower = text.to_lowercase().replace('ё', "е");
    let mut found_wake = false;
    let mut after_words: Vec<&str> = Vec::new();

    for raw_word in lower.split_whitespace() {
        let clean: String = raw_word.chars().filter(|c| c.is_alphabetic()).collect();
        if !found_wake {
            if WAKE_WORDS.iter().any(|&w| clean == w) {
                found_wake = true;
            }
        } else {
            after_words.push(raw_word);
        }
    }

    if !found_wake {
        return None;
    }

    let remainder: String = after_words
        .join(" ")
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_string();

    if remainder.chars().count() < 2 {
        Some(String::new())
    } else {
        Some(text.trim().to_string())
    }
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
