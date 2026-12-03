use serde::{Deserialize, Serialize};

use crate::API_KEY;
use crate::conservation::{Conversation, Message};
use serde_json::{json};


const COMPRESS_PROMPT: &str = r#"Ты — аналитик долговременной памяти личного ИИ-советника.
Прочитай текущее «Личное дело» пользователя и полную переписку за день.
Выдели ТОЛЬКО то, что реально важно помнить дальше: цели, привычки, здоровье/вес, планы, машины, проекты, сильные эмоции, проблемы и важные выводы.
Бытовой мусор и случайные справочные вопросы («как работает кондиционер», «сколько время», «привет/пока») — ИГНОРИРУЙ полностью.
Пиши строго трезвым, объективным языком БЕЗ ролевого стёба и мата.

Ответ верни строго в формате json:
{
  "episodes": [
    {
      "summary": "Плотный пересказ важной сцены дня с ключевыми фактами и цифрами",
      "search_keys": "ключевые слова и темы через пробел",
      "importance": 8
    }
  ],
  "core_updates": [
    {
      "section": "identity | active_goals | habits | advisor_rules",
      "content": "Полный обновлённый текст этой секции (если она изменилась за сегодня)"
    }
  ]
}
Если за день не было ничего важного — верни пустые массивы."#;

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
#[derive(Deserialize)]
pub struct DaySummary {
    pub episodes: Vec<ExtractedEpisode>,
    pub core_updates: Vec<CoreUpdate>
}
#[derive(Deserialize)]
pub struct ExtractedEpisode {
    pub summary: String,
    pub search_keys: String,
    pub importance: i64
}
#[derive(Deserialize)]
pub struct CoreUpdate {
    pub section: String,
    pub content: String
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


pub async fn compress_day(client: &reqwest::Client, current_core: &str, day_transcript: &str) -> Result<DaySummary, Box<dyn std::error::Error>> {

    let messages = [
        Message {
            role: "system".to_string(),
            content: COMPRESS_PROMPT.to_string(),
        },
        Message {
            role: "user".to_string(),
            content: format!("{}\n\n{}", current_core, day_transcript),
        },
    ];

    let body = json!({
        "model": "deepseek-flash",
        "messages": &messages,
        "max_tokens": 2500,
        "temperature": 0.2,
        "response_format": { "type": "json_object" },
    });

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

    let summary: DaySummary = serde_json::from_str(&first.message.content).map_err(|e| {
        format!(
            "Ошибка парсинга JSON от DeepSeek ({}):\n---\n{}\n---",
            e, first.message.content
        )
    })?;
    Ok(summary)
}
