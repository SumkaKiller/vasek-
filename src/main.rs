use std::io::{self, Write};
mod llm;
mod conservation;
mod memory;
mod persona;
use crate::conservation::Conversation;

pub const API_KEY: &str = include_str!("api_key.txt").trim_ascii();

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let prompt = persona::build_system_prompt("", "", &[]);
    let client = reqwest::Client::new();
    let mut conv = Conversation::new(&prompt);

    loop {
        print!("вы: ");
        io::stdout().flush()?;
        let mut user_input = String::new();
        io::stdin().read_line(&mut user_input)?;
        let user_input = user_input.trim();

        if user_input.is_empty() {
            continue;
        }

        if user_input == "exit" {
            println!("пока");
            break;
        }

        conv.add_user(user_input);
        let raw_text = llm::llm_req(&client, &conv).await?;
        println!("колонка ответила: {}", raw_text);
        conv.add_assistant(raw_text);
    }
    Ok(())
}
