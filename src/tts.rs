use std::io::{BufRead, BufReader, Cursor, Write};
use std::num::NonZero;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::json;

/// Короткий мягкий сигнал «я слушаю» (для активации по слову «Васёк»).
pub fn play_beep() {
    let sample_rate = 24000usize;
    let part_len = sample_rate * 65 / 1000; // 65 мс на тон
    let mut samples = Vec::with_capacity(part_len * 2);

    for (idx, freq) in [(0usize, 520.0f32), (1usize, 780.0f32)] {
        let _ = idx;
        for i in 0..part_len {
            let t = i as f32 / sample_rate as f32;
            let env = (i as f32 / 120.0).min(1.0) * ((part_len - i) as f32 / 180.0).min(1.0);
            let s = (std::f32::consts::TAU * freq * t).sin() * 0.22 * env;
            samples.push(s);
        }
    }

    if let Ok(mut sink_handle) = rodio::DeviceSinkBuilder::open_default_sink() {
        sink_handle.log_on_drop(false);
        let player = rodio::Player::connect_new(&sink_handle.mixer());
        let source = rodio::buffer::SamplesBuffer::new(
            NonZero::new(1).unwrap(),
            NonZero::new(sample_rate as u32).unwrap(),
            samples,
        );
        player.append(source);
        player.sleep_until_end();
    }
}

/// Звонок для сработавшего таймера или будильника (4 коротких двойных сигнала).
pub fn play_alarm() {
    let sample_rate = 24000usize;
    let beep_len = sample_rate * 140 / 1000;
    let gap_len = sample_rate * 90 / 1000;
    let pause_len = sample_rate * 350 / 1000;
    let mut samples = Vec::new();

    for _ in 0..4 {
        for freq in [880.0f32, 1174.66f32] {
            for i in 0..beep_len {
                let t = i as f32 / sample_rate as f32;
                let env = (i as f32 / 150.0).min(1.0) * ((beep_len - i) as f32 / 200.0).min(1.0);
                let s = (std::f32::consts::TAU * freq * t).sin() * 0.45 * env;
                samples.push(s);
            }
            samples.extend(std::iter::repeat(0.0f32).take(gap_len));
        }
        samples.extend(std::iter::repeat(0.0f32).take(pause_len));
    }

    if let Ok(mut sink_handle) = rodio::DeviceSinkBuilder::open_default_sink() {
        sink_handle.log_on_drop(false);
        let player = rodio::Player::connect_new(&sink_handle.mixer());
        let source = rodio::buffer::SamplesBuffer::new(
            NonZero::new(1).unwrap(),
            NonZero::new(sample_rate as u32).unwrap(),
            samples,
        );
        player.append(source);
        player.sleep_until_end();
    }
}

pub struct TtsWorker {
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

fn clean_text(text: &str) -> String {
    text.replace('*', "")
        .replace('#', "")
        .replace('`', "")
        .replace('\n', " ")
        .trim()
        .to_string()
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

impl TtsWorker {
    pub fn start() -> Result<Self, Box<dyn std::error::Error>> {
        println!("[tts: загружаю локальный Piper (ru_RU-dmitri-medium)...]");
        let mut child = Command::new(python_bin())
            .env("PYTHONUTF8", "1")
            .arg("-u")
            .arg("tts_worker.py")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;

        let stdin = child.stdin.take().ok_or("Не удалось открыть stdin tts_worker")?;
        let stdout_raw = child.stdout.take().ok_or("Не удалось открыть stdout tts_worker")?;
        let mut stdout = BufReader::new(stdout_raw);

        let mut ready = String::new();
        stdout.read_line(&mut ready)?;
        if ready.trim() != "READY" {
            return Err(format!("tts_worker не запустился: {}", ready.trim()).into());
        }
        println!("[tts: готов]");

        Ok(Self {
            _child: child,
            stdin,
            stdout,
        })
    }

    pub async fn speak(
        &mut self,
        text: &str,
        started_at: std::time::Instant,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let cleaned = clean_text(text);
        if cleaned.is_empty() {
            return Ok(());
        }

        let wav_path = std::env::temp_dir().join(format!("vasek_tts_{}.wav", std::process::id()));
        let req = json!({
            "text": cleaned,
            "out": wav_path.to_string_lossy(),
        });

        writeln!(self.stdin, "{}", req)?;
        self.stdin.flush()?;

        let mut resp = String::new();
        self.stdout.read_line(&mut resp)?;
        let resp = resp.trim();
        if let Some(err) = resp.strip_prefix("__ERR__:") {
            return Err(format!("Piper TTS ошибка: {}", err).into());
        }
        if resp != "OK" {
            return Err(format!("Неожиданный ответ tts_worker: {}", resp).into());
        }

        let bytes = tokio::fs::read(&wav_path).await?;
        let _ = tokio::fs::remove_file(&wav_path).await;
        if bytes.is_empty() {
            return Err("Piper TTS вернул пустой файл".into());
        }

        tokio::task::spawn_blocking(move || -> Result<(), String> {
            let mut sink_handle = rodio::DeviceSinkBuilder::open_default_sink()
                .map_err(|e| format!("Не удалось открыть аудиовыход: {}", e))?;
            sink_handle.log_on_drop(false);
            let player = rodio::Player::connect_new(&sink_handle.mixer());
            let cursor = Cursor::new(bytes);
            let source = rodio::Decoder::try_from(cursor)
                .map_err(|e| format!("Ошибка декодирования WAV: {}", e))?;
            player.append(source);
            println!(
                "[таймер: до старта озвучки {:.2}с]",
                started_at.elapsed().as_secs_f64()
            );
            player.sleep_until_end();
            Ok(())
        })
        .await??;

        Ok(())
    }
}
