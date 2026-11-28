use serde::{Deserialize, Serialize};

use crate::API_KEY;
use crate::conservation::{Conversation, Message};

#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: &'a [Message],
    max_tokens: u32,
    temperature: f32,
}

#[derive(Deserialize)]
struct ChatResponse {
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct Choice {
    message: AssistantMessage,
}

#[derive(Deserialize)]
struct AssistantMessage {
    content: String,
}

pub async fn llm_req(
    client: &reqwest::Client,
    conv: &Conversation,
) -> Result<String, Box<dyn std::error::Error>> {
    let body = ChatRequest {
        model: "deepseek-flash",
        messages: conv.history(),
        max_tokens: 1000,
        temperature: 1.3,
    };

    let resp = client
        .post("https://api.deepseek.com/chat/completions")
        .header("Authorization", format!("Bearer {}", API_KEY))
        .json(&body)
        .send()
        .await?;

    if !resp.status().is_success() {
        let status = resp.status();
        let err_text = resp.text().await?;
        return Err(format!("DeepSeek HTTP {}: {}", status, err_text).into());
    }

    let data: ChatResponse = resp.json().await?;
    let first = data
        .choices
        .into_iter()
        .next()
        .ok_or("Пустой ответ от DeepSeek")?;

    Ok(first.message.content)
}
