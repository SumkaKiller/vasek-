use std::io::{self, Write};
mod llm;
mod conservation;
mod memory;
mod persona;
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
    let mut voice = "Fenrir".to_string();

    loop {
        print!("вы: ");
        io::stdout().flush()?;
        let mut user_input = String::new();
        io::stdin().read_line(&mut user_input)?;
        let user_input = user_input.trim();

        if let Some(new_voice) = user_input.strip_prefix("/voice ") {
            let new_voice = new_voice.trim();
            if !new_voice.is_empty() {
                voice = new_voice.to_string();
                println!("[голос: {}]", voice);
            }
            continue;
        }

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

        let raw_text = llm::llm_req(&client, &conv, &conn).await?;

        println!("колонка ответила: {}", raw_text);

        if voice_enabled {
            if let Err(e) = tts::speak(&client, &raw_text, &voice).await {
                eprintln!("[ошибка озвучки: {}]", e);
            }
        }

        memory::append_day_message(&conn, "assistant", &raw_text)?;
        conv.add_assistant(raw_text);
    }
    Ok(())
}
