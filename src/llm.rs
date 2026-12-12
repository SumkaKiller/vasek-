use std::sync::{Mutex, OnceLock};

use chrono::{Datelike, Local, Timelike, Weekday};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::API_KEY;
use crate::conservation::{Conversation, Message};
use crate::memory;
use crate::tts;

static ALERTS: OnceLock<Mutex<Vec<(String, chrono::DateTime<Local>)>>> = OnceLock::new();

fn alerts_store() -> &'static Mutex<Vec<(String, chrono::DateTime<Local>)>> {
    ALERTS.get_or_init(|| Mutex::new(Vec::new()))
}

fn ru_weekday(w: Weekday) -> &'static str {
    match w {
        Weekday::Mon => "понедельник",
        Weekday::Tue => "вторник",
        Weekday::Wed => "среда",
        Weekday::Thu => "четверг",
        Weekday::Fri => "пятница",
        Weekday::Sat => "суббота",
        Weekday::Sun => "воскресенье",
    }
}

fn schedule_alert(kind: &'static str, wait_secs: u64, label: String) -> String {
    let fire_at = Local::now() + chrono::Duration::seconds(wait_secs as i64);
    let fire_str = fire_at.format("%H:%M:%S").to_string();
    let desc = format!("{} «{}» на {}", kind, label, fire_str);

    if let Ok(mut list) = alerts_store().lock() {
        let now = Local::now();
        list.retain(|(_, at)| *at > now);
        list.push((desc.clone(), fire_at));
    }

    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(wait_secs)).await;
        println!("\n[{} СРАБОТАЛ: {}]", kind, label);
        let _ = tokio::task::spawn_blocking(tts::play_alarm).await;
    });

    println!("[поставлен {}]", desc);
    format!("Готово, поставлен {}.", desc)
}


const OPENROUTER_URL: &str = "https://openrouter.ai/api/v1/chat/completions";
const CHAT_MODEL: &str = "z-ai/glm-5.3-flash";
const COMPRESS_MODEL: &str = "z-ai/glm-5.3";

const COMPRESS_PROMPT: &str = r#"Ты — аналитик долговременной памяти личного ИИ-советника.
Прочитай текущее «Личное дело» пользователя и полную переписку за день.
Выдели ТОЛЬКО то, что реально важно помнить дальше: цели, привычки, здоровье/вес, планы, машины, проекты, сильные эмоции, проблемы и важные выводы.
Бытовой мусор и случайные справочные вопросы («как работает кондиционер», «сколько время», «привет/пока») — ИГНОРИРУЙ полностью.
КРИТИЧЕСКИ ВАЖНО: в `core_updates` и как факты о пользователе записывай ТОЛЬКО то, что сообщил, решил или подтвердил сам пользователь (`user:`). НИКОГДА не записывай туда советы, предположения или примеры от `assistant:` (если пользователь не ответил на них явным согласием).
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

#[derive(Deserialize)]
struct ChatResponse {
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct Choice {
    message: AssistantMessage,
}

#[derive(Deserialize, Serialize)]
struct AssistantMessage {
    role: Option<String>,
    content: Option<String>,
    tool_calls: Option<Vec<ToolCall>>,
}

#[derive(Deserialize, Serialize)]
struct ToolCall {
    id: String,
    #[serde(rename = "type")]
    call_type: String,
    function: FunctionCall,
}

#[derive(Deserialize, Serialize)]
struct FunctionCall {
    name: String,
    arguments: String,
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
fn tools_schema() -> Value {
    json!([
        {
            "type": "function",
            "function": {
                "name": "search_episodes",
                "description": "Поиск прошлых эпизодов и событий из памяти по ключевым словам.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": {
                            "type": "string",
                            "description": "Ключевые слова для поиска (через пробел, например: 'вес диета' или 'оранж пай проект')"
                        }
                    },
                    "required": ["query"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "get_recent_episodes",
                "description": "Получить эпизоды памяти за последние N дней (удобно, когда спрашивают про вчера, неделю и т.д.).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "days_back": {
                            "type": "integer",
                            "description": "За сколько последних дней искать: 1 = со вчера, 7 = за неделю, 30 = за месяц"
                        }
                    },
                    "required": ["days_back"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "update_core_section",
                "description": "Обновить или удалить секцию в 'Личном деле' пользователя. Вызывай ТОЛЬКО когда пользователь сам сообщил новый важный факт о себе или явно попросил что-то запомнить, исправить или забыть. На приветствия и болтовню НЕ вызывай.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "section": {
                            "type": "string",
                            "enum": ["identity", "active_goals", "habits", "advisor_rules"],
                            "description": "Имя секции в Личном деле"
                        },
                        "content": {
                            "type": "string",
                            "description": "Новый полный текст секции. Передай пустую строку, чтобы удалить секцию."
                        }
                    },
                    "required": ["section", "content"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "get_current_time",
                "description": "Узнать точное текущее локальное время, дату и день недели.",
                "parameters": {
                    "type": "object",
                    "properties": {}
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "set_timer",
                "description": "Поставить таймер обратного отсчёта на указанное количество секунд.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "seconds": {
                            "type": "integer",
                            "description": "Длительность таймера в секундах (например, 300 для 5 минут)"
                        },
                        "label": {
                            "type": "string",
                            "description": "Короткое название таймера (например: 'пельмени', 'отдых')"
                        }
                    },
                    "required": ["seconds"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "set_alarm",
                "description": "Поставить будильник на конкретное локальное время (часы и минуты, формат 24 часа).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "hour": {
                            "type": "integer",
                            "description": "Час (0..23)"
                        },
                        "minute": {
                            "type": "integer",
                            "description": "Минута (0..59)"
                        },
                        "label": {
                            "type": "string",
                            "description": "Название будильника (например: 'подъём в школу')"
                        }
                    },
                    "required": ["hour", "minute"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "list_timers",
                "description": "Показать список всех активных таймеров и будильников.",
                "parameters": {
                    "type": "object",
                    "properties": {}
                }
            }
        }
    ])
}

fn run_tool(conn: &rusqlite::Connection, name: &str, args_json: &str) -> String {
    let args: Value = serde_json::from_str(args_json).unwrap_or_else(|_| json!({}));

    match name {
        "search_episodes" => {
            let query = args["query"].as_str().unwrap_or("");
            match memory::search_episodes(conn, query, 8) {
                Ok(items) if items.is_empty() => "Ничего не найдено.".to_string(),
                Ok(items) => items.join("\n"),
                Err(e) => format!("Ошибка поиска: {}", e),
            }
        }
        "get_recent_episodes" => {
            let days = args["days_back"].as_i64().unwrap_or(7);
            match memory::get_recent_episodes(conn, days, 15) {
                Ok(items) if items.is_empty() => "За этот период эпизодов нет.".to_string(),
                Ok(items) => items.join("\n"),
                Err(e) => format!("Ошибка чтения эпизодов: {}", e),
            }
        }
        "update_core_section" => {
            let section = args["section"].as_str().unwrap_or("");
            let content = args["content"].as_str().unwrap_or("");
            if section.is_empty() {
                return "Ошибка: не указана секция.".to_string();
            }
            match memory::set_core_section(conn, section, content) {
                Ok(()) => {
                    println!("[память: обновлена секция {}]", section);
                    "Готово, секция обновлена.".to_string()
                }
                Err(e) => format!("Ошибка обновления ядра: {}", e),
            }
        }
        "get_current_time" => {
            let now = Local::now();
            format!(
                "{}, {}",
                now.format("%Y-%m-%d %H:%M:%S"),
                ru_weekday(now.weekday())
            )
        }
        "set_timer" => {
            let secs = args["seconds"].as_u64().unwrap_or(0);
            if secs == 0 {
                return "Ошибка: укажи количество секунд больше нуля.".to_string();
            }
            let label = args["label"].as_str().unwrap_or("таймер").to_string();
            schedule_alert("ТАЙМЕР", secs, label)
        }
        "set_alarm" => {
            let hour = args["hour"].as_i64().unwrap_or(-1);
            let minute = args["minute"].as_i64().unwrap_or(-1);
            if !(0..=23).contains(&hour) || !(0..=59).contains(&minute) {
                return "Ошибка: некорректное время (час 0..23, минута 0..59).".to_string();
            }
            let now = Local::now();
            let now_secs =
                now.hour() as i64 * 3600 + now.minute() as i64 * 60 + now.second() as i64;
            let target_secs = hour * 3600 + minute * 60;
            let mut wait_secs = target_secs - now_secs;
            if wait_secs <= 0 {
                wait_secs += 24 * 3600;
            }
            let label = args["label"].as_str().unwrap_or("будильник").to_string();
            schedule_alert("БУДИЛЬНИК", wait_secs as u64, label)
        }
        "list_timers" => {
            let now = Local::now();
            if let Ok(mut list) = alerts_store().lock() {
                list.retain(|(_, at)| *at > now);
                if list.is_empty() {
                    "Активных таймеров и будильников нет.".to_string()
                } else {
                    list.iter()
                        .map(|(desc, _)| desc.as_str())
                        .collect::<Vec<_>>()
                        .join("\n")
                }
            } else {
                "Ошибка чтения списка таймеров.".to_string()
            }
        }
        _ => format!("Неизвестный инструмент: {}", name),
    }
}

pub async fn llm_req(
    client: &reqwest::Client,
    conv: &Conversation,
    conn: &rusqlite::Connection,
) -> Result<String, Box<dyn std::error::Error>> {
    let mut messages: Vec<Value> = conv
        .history()
        .iter()
        .map(|m| json!({"role": m.role, "content": m.content}))
        .collect();
    let tools = tools_schema();

    for _ in 0..4 {
        let body = json!({
            "model": CHAT_MODEL,
            "messages": &messages,
            "tools": &tools,
            "max_tokens": 1500,
            "temperature": 0.65,
        });

        let resp = client
            .post(OPENROUTER_URL)
            .header("Authorization", format!("Bearer {}", API_KEY))
            .json(&body)
            .send()
            .await?;

        if !resp.status().is_success() {
            let status = resp.status();
            let err_text = resp.text().await?;
            return Err(format!("OpenRouter HTTP {}: {}", status, err_text).into());
        }

        let data: ChatResponse = resp.json().await?;
        let first = data
            .choices
            .into_iter()
            .next()
            .ok_or("Пустой ответ от OpenRouter")?;

        let msg = first.message;
        if let Some(tool_calls) = msg.tool_calls.filter(|tc| !tc.is_empty()) {
            messages.push(json!({
                "role": "assistant",
                "content": msg.content,
                "tool_calls": &tool_calls,
            }));

            for tc in tool_calls {
                let result = run_tool(conn, &tc.function.name, &tc.function.arguments);
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": tc.id,
                    "content": result,
                }));
            }
            continue;
        }

        return Ok(msg.content.unwrap_or_default());
    }

    Err("Превышен лимит вызовов инструментов".into())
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
        "model": COMPRESS_MODEL,
        "messages": &messages,
        "max_tokens": 4000,
        "temperature": 0.2,
        "response_format": { "type": "json_object" },
    });

    let resp = client
        .post(OPENROUTER_URL)
        .header("Authorization", format!("Bearer {}", API_KEY))
        .json(&body)
        .send()
        .await?;

    if !resp.status().is_success() {
        let status = resp.status();
        let err_text = resp.text().await?;
        return Err(format!("OpenRouter HTTP {}: {}", status, err_text).into());
    }

    let data: ChatResponse = resp.json().await?;
    let first = data
        .choices
        .into_iter()
        .next()
        .ok_or("Пустой ответ от OpenRouter")?;

    let raw = first.message.content.unwrap_or_default();
    let cleaned = raw
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    let summary: DaySummary = serde_json::from_str(cleaned).map_err(|e| {
        format!(
            "Ошибка парсинга JSON от OpenRouter ({}):\n---\n{}\n---",
            e, raw
        )
    })?;
    Ok(summary)
}
