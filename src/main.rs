use std::io::{self, Write};
mod llm;
mod conservation;
mod memory;
mod persona;
mod stt;
mod tts;
use crate::conservation::Conversation;

pub const API_KEY: &str = include_str!("api_key.txt").trim_ascii();

async fn flush(
    client: &reqwest::Client,
    conn: &rusqlite::Connection,
) -> Result<(), Box<dyn std::error::Error>> {
    let msgs = memory::get_day_messages(conn)?;
    if msgs.is_empty() {
        return Ok(());
    }

    let mut transcript = String::new();
    for (role, content) in &msgs {
        let line = format!("{}: {}\n", role, content);
        transcript.push_str(&line);
    }

    let core = memory::get_core_portrait(conn)?;
    let summary = llm::compress_day(client, &core, &transcript).await?;

    let ep_count = summary.episodes.len();
    let core_count = summary.core_updates.len();

    for ep in summary.episodes {
        memory::save_episode(conn, &ep.summary, &ep.search_keys, ep.importance)?;
    }
    for upd in summary.core_updates {
        memory::set_core_section(conn, &upd.section, &upd.content)?;
    }

    memory::clear_day_buffer(conn)?;
    println!("[память: +{} сцен, +{} обновл. ядра]", ep_count, core_count);
    Ok(())
}

async fn handle_turn(
    client: &reqwest::Client,
    conn: &rusqlite::Connection,
    conv: &mut Conversation,
    tts_worker: &mut tts::TtsWorker,
    voice_enabled: bool,
    user_input: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    if memory::has_yesterday_messages(conn)? {
        flush(client, conn).await?;
        let core = memory::get_core_portrait(conn)?;
        *conv = Conversation::new(&persona::build_system_prompt(&core, "", &[]));
    }

    conv.add_user(user_input);
    memory::append_day_message(conn, "user", user_input)?;

    let started_at = std::time::Instant::now();
    let raw_text = llm::llm_req(client, conv, conn).await?;

    println!("колонка ответила: {}", raw_text);
    println!(
        "[таймер: ответ LLM {:.2}с]",
        started_at.elapsed().as_secs_f64()
    );

    if voice_enabled {
        if let Err(e) = tts_worker.speak(&raw_text, started_at).await {
            eprintln!("[ошибка озвучки: {}]", e);
        }
    }

    memory::append_day_message(conn, "assistant", &raw_text)?;
    conv.add_assistant(raw_text);
    Ok(())
}

fn is_stop_phrase(text: &str) -> bool {
    let lower = text.to_lowercase().replace('ё', "е");
    lower
        .split_whitespace()
        .map(|w| w.chars().filter(|c| c.is_alphabetic()).collect::<String>())
        .any(|w| matches!(w.as_str(), "стоп" | "выход" | "хватит" | "выключись"))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = reqwest::Client::new();
    let conn = memory::init()?;

    if memory::has_yesterday_messages(&conn)? {
        flush(&client, &conn).await?;
    }

    let core = memory::get_core_portrait(&conn)?;
    let prompt = persona::build_system_prompt(&core, "", &[]);
    let mut conv = Conversation::new(&prompt);

    for (role, content) in memory::get_day_messages(&conn)? {
        conv.add_message(&role, &content);
    }

    let mut voice_enabled = true;
    let mut tts_worker = tts::TtsWorker::start()?;
    let mut stt_worker: Option<stt::SttWorker> = None;
    let mut talk_mode = false;
    let mut auto_wake = std::env::args().any(|a| a == "--wake");

    loop {
        let mut user_input = if auto_wake {
            auto_wake = false;
            "/wake".to_string()
        } else {
            if talk_mode {
                print!("[Enter — говорить, stop — выйти]: ");
            } else {
                print!("вы: ");
            }
            io::stdout().flush()?;
            let mut raw_input = String::new();
            io::stdin().read_line(&mut raw_input)?;
            raw_input.trim().to_string()
        };

        if user_input == "/talk" || (talk_mode && user_input == "stop") {
            talk_mode = !talk_mode;
            if talk_mode && stt_worker.is_none() {
                stt_worker = Some(stt::SttWorker::start()?);
            }
            println!(
                "[голосовой режим: {}]",
                if talk_mode { "вкл" } else { "выкл" }
            );
            continue;
        }

        if user_input == "/wake" {
            if stt_worker.is_none() {
                stt_worker = Some(stt::SttWorker::start()?);
            }
            println!("[режим \"Васёк\" включён — просто зови по имени; скажи \"Васёк, стоп\" чтобы выйти]");
            loop {
                let Some(wav_path) = stt::record_until_silence(0.0, 1.5, None)? else {
                    continue;
                };
                let started_stt = std::time::Instant::now();
                let recognized = stt_worker.as_mut().unwrap().transcribe(&wav_path)?;
                let _ = std::fs::remove_file(&wav_path);
                if recognized.is_empty() {
                    continue;
                }

                let Some(mut cmd) = stt::extract_wake_command(&recognized) else {
                    continue;
                };

                if cmd.is_empty() {
                    println!("[васёк: слушаю...]");
                    tts::play_beep();
                    let Some(q_wav) = stt::record_until_silence(7.0, 1.8, None)? else {
                        println!("[stt: тишина]");
                        continue;
                    };
                    let q_start = std::time::Instant::now();
                    let q_text = stt_worker.as_mut().unwrap().transcribe(&q_wav)?;
                    let _ = std::fs::remove_file(&q_wav);
                    if q_text.is_empty() {
                        println!("[stt: тишина]");
                        continue;
                    }
                    println!(
                        "вы (голос, {:.2}с): {}",
                        q_start.elapsed().as_secs_f64(),
                        q_text
                    );
                    cmd = q_text;
                } else {
                    println!(
                        "вы (голос, {:.2}с): {}",
                        started_stt.elapsed().as_secs_f64(),
                        cmd
                    );
                }

                if is_stop_phrase(&cmd) {
                    println!("[режим \"Васёк\" выключен]");
                    break;
                }

                handle_turn(&client, &conn, &mut conv, &mut tts_worker, voice_enabled, &cmd).await?;

                // После ответа ещё 3.5 сек слушаем продолжение диалога без слова «Васёк»
                let mut exit_wake = false;
                loop {
                    let Some(f_wav) = stt::record_until_silence(
                        3.5,
                        1.8,
                        Some("[слушаю продолжение 3.5с...]"),
                    )? else {
                        println!("[жду \"Васёк\"...]");
                        break;
                    };
                    let f_start = std::time::Instant::now();
                    let f_text = stt_worker.as_mut().unwrap().transcribe(&f_wav)?;
                    let _ = std::fs::remove_file(&f_wav);
                    if f_text.is_empty() {
                        println!("[жду \"Васёк\"...]");
                        break;
                    }
                    println!(
                        "вы (голос, {:.2}с): {}",
                        f_start.elapsed().as_secs_f64(),
                        f_text
                    );
                    if is_stop_phrase(&f_text) {
                        exit_wake = true;
                        break;
                    }
                    handle_turn(&client, &conn, &mut conv, &mut tts_worker, voice_enabled, &f_text).await?;
                }
                if exit_wake {
                    println!("[режим \"Васёк\" выключен]");
                    break;
                }
            }
            continue;
        }

        let use_mic = user_input == "/m" || user_input == "/mic" || (talk_mode && user_input.is_empty());
        if use_mic {
            if stt_worker.is_none() {
                stt_worker = Some(stt::SttWorker::start()?);
            }
            let Some(wav_path) = stt::record_until_silence(8.0, 1.8, Some("[слушаю... говори, стоп сам по тишине]"))? else {
                println!("[stt: тишина]");
                continue;
            };
            let started_stt = std::time::Instant::now();
            let recognized = stt_worker.as_mut().unwrap().transcribe(&wav_path)?;
            let _ = std::fs::remove_file(&wav_path);
            if recognized.is_empty() {
                println!("[stt: тишина]");
                continue;
            }
            println!(
                "вы (голос, {:.2}с): {}",
                started_stt.elapsed().as_secs_f64(),
                recognized
            );
            user_input = recognized;
        }

        let user_input = user_input.as_str();

        match user_input {
            "" => continue,
            "exit" => {
                println!("пока");
                break;
            }
            "/mute" => {
                voice_enabled = !voice_enabled;
                println!(
                    "[звук: {}]",
                    if voice_enabled { "вкл" } else { "выкл" }
                );
                continue;
            }
            "/sleep" => {
                flush(&client, &conn).await?;
                let core = memory::get_core_portrait(&conn)?;
                conv = Conversation::new(&persona::build_system_prompt(&core, "", &[]));
                continue;
            }
            _ => {}
        }

        handle_turn(&client, &conn, &mut conv, &mut tts_worker, voice_enabled, user_input).await?;
    }
    Ok(())
}
