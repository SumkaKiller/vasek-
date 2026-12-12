use std::io::{BufRead, BufReader, Cursor, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::json;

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

impl TtsWorker {
    pub fn start() -> Result<Self, Box<dyn std::error::Error>> {
        println!("[tts: загружаю локальный Piper (ru_RU-dmitri-medium)...]");
        let mut child = Command::new("python")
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
