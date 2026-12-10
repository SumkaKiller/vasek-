use std::io::Cursor;
use std::num::NonZero;

use serde_json::{Value, json};

const GEMINI_TTS_MODELS: &[&str] = &[
    "gemini-3.8-flash-lite-tts",
    "gemini-3.8-flash-tts",
];

fn clean_text(text: &str) -> String {
    text.replace('*', "")
        .replace('#', "")
        .replace('`', "")
        .trim()
        .to_string()
}

fn load_gemini_key() -> Result<String, Box<dyn std::error::Error>> {
    let raw = std::fs::read_to_string("src/gemini_key.txt")
        .map_err(|_| "Нет файла src/gemini_key.txt — вставь туда API-ключ Google AI Studio")?;
    let key = raw.trim().to_string();
    if key.is_empty() {
        return Err("Файл src/gemini_key.txt пустой".into());
    }
    Ok(key)
}

fn decode_base64(input: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;

    for b in input.bytes() {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\n' | b'\r' | b' ' => continue,
            _ => continue,
        };
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    out
}

pub async fn speak(
    client: &reqwest::Client,
    text: &str,
    voice: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let cleaned = clean_text(text);
    if cleaned.is_empty() {
        return Ok(());
    }

    let api_key = load_gemini_key()?;

    let prompt = format!(
        "Прочитай живым разговорным голосом как близкий друг, с естественной интонацией: {}",
        cleaned
    );

    let body = json!({
        "contents": [
            {
                "role": "user",
                "parts": [{ "text": prompt }]
            }
        ],
        "generationConfig": {
            "responseModalities": ["AUDIO"],
            "speechConfig": {
                "voiceConfig": {
                    "prebuiltVoiceConfig": {
                        "voiceName": voice
                    }
                }
            }
        }
    });

    let mut data: Option<Value> = None;
    let mut last_err = String::new();

    for model in GEMINI_TTS_MODELS {
        let url = format!(
            "https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent?key={}",
            model, api_key
        );
        let resp = client.post(&url).json(&body).send().await?;
        let status = resp.status();

        if status.is_success() {
            data = Some(resp.json().await?);
            break;
        }

        let err_text = resp.text().await.unwrap_or_default();
        last_err = format!("Gemini TTS ({}) HTTP {}: {}", model, status, err_text);
        if status.as_u16() != 429 {
            return Err(last_err.into());
        }
    }

    let data = data.ok_or(last_err)?;
    let b64 = data["candidates"][0]["content"]["parts"][0]["inlineData"]["data"]
        .as_str()
        .ok_or_else(|| format!("Gemini TTS не вернул аудио: {}", data))?;

    let bytes = decode_base64(b64);
    if bytes.is_empty() {
        return Err("Gemini TTS вернул пустой аудиопоток".into());
    }

    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let sink_handle = rodio::DeviceSinkBuilder::open_default_sink()
            .map_err(|e| format!("Не удалось открыть аудиовыход: {}", e))?;
        let player = rodio::Player::connect_new(&sink_handle.mixer());

        if bytes.starts_with(b"RIFF") {
            let cursor = Cursor::new(bytes);
            let source = rodio::Decoder::try_from(cursor)
                .map_err(|e| format!("Ошибка декодирования WAV: {}", e))?;
            player.append(source);
        } else {
            let samples: Vec<f32> = bytes
                .chunks_exact(2)
                .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0)
                .collect();
            let source = rodio::buffer::SamplesBuffer::new(
                NonZero::new(1).unwrap(),
                NonZero::new(24000).unwrap(),
                samples,
            );
            player.append(source);
        }

        player.sleep_until_end();
        Ok(())
    })
    .await??;

    Ok(())
}
