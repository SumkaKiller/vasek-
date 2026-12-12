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

    loop {
        if talk_mode {
            print!("[Enter — говорить, stop — выйти]: ");
        } else {
            print!("вы: ");
        }
        io::stdout().flush()?;
        let mut raw_input = String::new();
        io::stdin().read_line(&mut raw_input)?;
        let mut user_input = raw_input.trim().to_string();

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

        let use_mic = user_input == "/m" || user_input == "/mic" || (talk_mode && user_input.is_empty());
        if use_mic {
            if stt_worker.is_none() {
                stt_worker = Some(stt::SttWorker::start()?);
            }
            let wav_path = stt::record_until_enter()?;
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

        if memory::has_yesterday_messages(&conn)? {
            flush(&client, &conn).await?;
            let core = memory::get_core_portrait(&conn)?;
            conv = Conversation::new(&persona::build_system_prompt(&core, "", &[]));
        }

        conv.add_user(user_input);
        memory::append_day_message(&conn, "user", user_input)?;

        let started_at = std::time::Instant::now();
        let raw_text = llm::llm_req(&client, &conv, &conn).await?;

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

        memory::append_day_message(&conn, "assistant", &raw_text)?;
        conv.add_assistant(raw_text);
    }
    Ok(())
}
