use spin_sdk::http::{IntoResponse, Params, Request, Response, Router};
use spin_sdk::{http_component, key_value::Store, variables};

mod openrouter;

// test -1002041281515

use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
#[serde(untagged)] // попытка десериализация JSON по очреди для каждого типа, пока не будет совпадения -> выбирает вариант
pub enum UpdateKind {
    Message { message: Message },
    InlineQuery { inline_query: InlineQuery },
}

#[derive(Debug, Deserialize)]
// тип, содержащий общее поле + вставляет подходящий enum через untagged
struct Update {
    pub update_id: i64,

    // уплощает и вставляет подходящую структуру на тот же уровень, то есть убирает kind: {}
    // {update: kind: {message: {message_id: 0}}} -> {update: message: {message_id: 0}}
    #[serde(flatten)]
    pub kind: UpdateKind,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InlineQuery {
    pub id: String,
    pub query: String,
    pub offset: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct InputMessageContent {
    pub message_text: String,
}

#[derive(Debug, Clone, Serialize)]
// emum хранит структурные варианты, serde мы добавляем само название структурного варианта в структуру и делаем его с нижнего регистра чтобы соответствовал
// Article {id: string} -> {type: article, id: string} :: добавляем структурный вариант как тип и приводим к нижнему регистру
// при сериализации enum добавь поле "type" и положи туда имя variant
#[serde(tag = "type")]
pub enum InlineQueryResult {
    #[serde(rename = "article")]
    Article {
        id: String,
        title: String,
        input_message_content: InputMessageContent,
    },
}

#[derive(Debug, Deserialize)]
pub struct Message {
    message_id: i64,
    chat: Chat,
    text: Option<String>,
    from: Option<User>,
    reply_to_message: Option<Box<Message>>,
}

#[derive(Debug, Deserialize)]
struct User {
    id: i64,
    is_bot: bool,
    first_name: String,
    last_name: Option<String>,
    username: Option<String>,
    language_code: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct GetMeResponse {
    ok: bool,
    result: MeData,
}

#[derive(Deserialize, Serialize)]
struct MeData {
    id: i64,
    username: String,
}

#[derive(Debug, Deserialize)]
struct Chat {
    id: i64,
}

#[derive(Deserialize)]
struct TelegramApiResponse {
    ok: bool,
}

#[http_component]
fn handle_hello(req: Request) -> anyhow::Result<impl IntoResponse> {
    if !authorized(&req) {
        return Ok(Response::builder().status(401).body("unauthorized").build());
    }

    println!("Handling request to {:?}", req.header("spin-full-url"));

    let mut router = Router::new();
    router.get_async("/me", |_r: Request, _p: Params| proxy("Me"));
    router.post_async("/webhook", webhook);
    router.post_async("/start", start);
    router.post_async("/stop", stop);
    router.get_async("/hookinfo", |_r: Request, _p: Params| proxy("WebhookInfo"));
    router.post_async("/chat", chat);

    Ok(router.handle(req))
}

// echo
async fn send_message(chat_id: i64, text: &str) -> anyhow::Result<()> {
    let api_endpoint = variables::get("telegram_api_endpoint")?;

    let url = format!("{api_endpoint}/sendMessage");

    let body = serde_json::json!({
        "chat_id": chat_id,
        "text": text
    });

    let request = Request::post(url, body.to_string())
        .header("content-type", "application/json")
        .build();

    // let r = Request::post(url, body.to_string());
    let response: Response = spin_sdk::http::send(request).await?;

    Ok(())
}

// open
async fn open(msg: Message) -> anyhow::Result<()> {
    match msg.text.as_deref() {
        Some(text) => {
            let prefix = "open";
            let mut open = openrouter::Openrouter::new().await?;
            let api_endpoint = variables::get("telegram_api_endpoint")?;
            let url = format!("{api_endpoint}/sendMessage");

            // переписать на enum (open, set model) + match
            if text.to_lowercase().starts_with(prefix) {
                let prompt = text.strip_prefix(prefix).map(str::trim).unwrap_or("");

                if prompt.is_empty() {
                    return Ok(());
                }

                let chat = match open.smart_chat(prompt).await {
                    Ok(chat) => chat,
                    Err(err) => {
                        format!("open failed: {}", err)
                        // return Ok(());
                    }
                };

                let body = serde_json::json!({
                    "chat_id": msg.chat.id,
                    "text": chat,
                    "reply_to_message_id": msg.message_id,
                });

                let request = Request::post(url, body.to_string())
                    .header("content-type", "application/json")
                    .build();

                let _response: Response = spin_sdk::http::send(request).await?;
                // match spin_sdk::http::send::<_, Response>(request).await {
                //     Ok(_) => {}
                //     Err(err) => {
                //         eprintln!("telegram send failed: {err}");
                //     }
                // }

                return Ok(());
            } else if text.to_lowercase().starts_with("set") {
                let m = text
                    .strip_prefix("set")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("");

                if m.is_empty() {
                    return Ok(());
                }

                open.set_model(m).await?;

                let body = serde_json::json!({
                    "chat_id": msg.chat.id,
                    "text": format!("Установлена {}", m),
                    "reply_to_message_id": msg.message_id,
                });

                let request = Request::post(url, body.to_string())
                    .header("content-type", "application/json")
                    .build();

                let _response: Response = spin_sdk::http::send(request).await?;

                return Ok(());
            } else {
                if let Some(reply) = msg.reply_to_message {
                    let store = Store::open_default()?;

                    let bytes = store
                        .get("bot")?
                        .ok_or_else(|| anyhow::anyhow!("bot not found"))?;

                    let bot: GetMeResponse = serde_json::from_slice(&bytes)?;
                    if let Some(user) = reply.from {
                        if user.id == bot.result.id {
                            let ctx = format!(
                                "Твой предыдущий ответ: {}. Мой следующий вопрос: {}",
                                reply.text.unwrap_or_else(|| "".to_string()),
                                text
                            );
                            let chat = match open.smart_chat(&ctx).await {
                                Ok(chat) => chat,
                                Err(err) => {
                                    format!("context failed: {}", err)
                                }
                            };

                            let body = serde_json::json!({
                                "chat_id": msg.chat.id,
                                "text": chat,
                                "reply_to_message_id": msg.message_id,
                            });

                            let request = Request::post(url, body.to_string())
                                .header("content-type", "application/json")
                                .build();

                            let _response: Response = spin_sdk::http::send(request).await?;
                        }
                    }
                }
                return Ok(());
            };
        }
        _ => Ok(()),
    }
}

// chat
async fn chat(req: Request, _params: Params) -> anyhow::Result<impl IntoResponse> {
    let b = req.body();

    let open = openrouter::Openrouter::new().await.map_err(|e| {
        eprintln!("OPENROUTER INIT ERROR: {:?}", e);
        e
    })?;

    let req: openrouter::Message = serde_json::from_slice(b)?;

    let c = open.smart_chat(&req.content).await?;

    // let json = serde_json::to_string(&m)?;
    let resp_body = openrouter::Message {
        role: "test".to_string(),
        content: c,
    };
    let body_json = serde_json::to_vec(&resp_body)?;

    Ok(Response::builder().status(200).body(body_json).build())
}

//  context
async fn reply(msg: Message) -> anyhow::Result<()> {
    let store = Store::open_default()?;

    // генерируется в начале подключения вебхука
    let bytes = store
        .get("bot")?
        .ok_or_else(|| anyhow::anyhow!("bot not found"))?;

    let bot: GetMeResponse = serde_json::from_slice(&bytes)?;

    if let Some(reply) = msg.reply_to_message {
        if let Some(user) = reply.from {
            if user.id == bot.result.id {
                let api_endpoint = variables::get("telegram_api_endpoint")?;
                let url = format!("{api_endpoint}/sendMessage");

                let body = serde_json::json!({
                    "chat_id": msg.chat.id,
                    "text": msg.text.as_ref().map(|t| t.as_str()),
                    "reply_to_message_id": msg.message_id,
                });

                let request = Request::post(url, body.to_string())
                    .header("content-type", "application/json")
                    .build();

                let _response: Response = spin_sdk::http::send(request).await?;
            }
        }
    }

    Ok(())
}

async fn proxy(s: &str) -> anyhow::Result<Response> {
    let api_endpoint = variables::get("telegram_api_endpoint").expect("could not get variable");
    let url = format!("{api_endpoint}/get{s}");
    let request = Request::get(url).body(()).build();
    let response: Response = spin_sdk::http::send(request).await?;
    Ok(response)
}

fn authorized(req: &Request) -> bool {
    let expected = match variables::get("telegram_secret") {
        Ok(v) => v,
        Err(_) => return false,
    };

    match req.header("X-Telegram-Bot-Api-Secret-Token") {
        Some(v) => v.as_bytes() == expected.as_bytes(),
        None => false,
    }
}

async fn webhook(req: Request, _params: Params) -> anyhow::Result<impl IntoResponse> {
    let body = String::from_utf8(req.body().to_vec())?;

    let update: Update = serde_json::from_str(&body)?;
    let conf = variables::get("conf")?;

    match update.kind {
        UpdateKind::Message { message } => {
            if message.chat.id == conf.parse::<i64>().unwrap_or(0)
                || message.chat.id == -1002041281515
            {
                if let Some(_text) = message.text.as_ref() {
                    open(message).await?;
                }
            }
        }
        UpdateKind::InlineQuery { inline_query } => {
            let open = openrouter::Openrouter::new().await?;
            let model = open.model;
            let free_models = open.free_models; // Vec<Model>
            let q = inline_query.query.to_lowercase();
            let id = inline_query.id;

            let api_endpoint = variables::get("telegram_api_endpoint")?;
            let url = format!("{api_endpoint}/answerInlineQuery");

            let results: Vec<InlineQueryResult> = free_models
                .iter()
                .filter(|m| m.id.to_lowercase().contains(&q))
                .enumerate()
                .map(|(index, m)| {
                    let selected = m.id == model;
                    InlineQueryResult::Article {
                        id: index.to_string(),
                        title: format!("{}{}", if selected { "✅ " } else { "" }, m.id),
                        input_message_content: InputMessageContent {
                            message_text: format!("set {}", m.id),
                        },
                    }
                })
                .collect();

            let payload = serde_json::json!({
                "inline_query_id": id,
                "results": results,
                "cache_time": 0,
            });

            let request = Request::post(url, payload.to_string())
                .header("content-type", "application/json")
                .build();

            let response: Response = spin_sdk::http::send(request).await?;
        }
    }

    Ok(Response::builder().status(200).body("ok").build())
}

async fn start(_req: Request, _params: Params) -> anyhow::Result<impl IntoResponse> {
    let api_endpoint = variables::get("telegram_api_endpoint")?;
    let fermyon_cloud = variables::get("fermyon_cloud")?;

    let secret = variables::get("telegram_secret")?;

    let webhook_url = format!("https://{fermyon_cloud}/webhook");

    println!("Webhook URL: {}", webhook_url);

    let url = format!("{api_endpoint}/setWebhook");

    let body = serde_json::json!({
        "url": webhook_url,
        "secret_token": secret,
        "drop_pending_updates": true,
        "allowed_updates": ["message", "inline_query"]
    });

    let request = Request::post(url, body.to_string())
        .header("content-type", "application/json")
        .build();

    let response: Response = spin_sdk::http::send(request).await?;

    let tg_resp: TelegramApiResponse = serde_json::from_slice(response.body())?;

    if !tg_resp.ok {
        return Ok(Response::builder()
            .status(500)
            .body("setWebhook failed")
            .build());
    }

    // при удачной привязке хука запрашиваем данные бота для сохранения в store
    let me_response = proxy("Me").await?;
    let me_resp: GetMeResponse = serde_json::from_slice(me_response.body())?;
    let me_data = serde_json::to_vec(&me_resp)?;

    let store = Store::open_default()?;
    store.set("bot", &me_data)?;

    Ok(response)
}

async fn stop(_req: Request, _params: Params) -> anyhow::Result<impl IntoResponse> {
    let api_endpoint = variables::get("telegram_api_endpoint")?;

    let url = format!("{api_endpoint}/deleteWebhook");

    let body = serde_json::json!({
        "drop_pending_updates": true
    });

    let request = Request::post(url, body.to_string())
        .header("content-type", "application/json")
        .build();

    let response: Response = spin_sdk::http::send(request).await?;

    Ok(response)
}
