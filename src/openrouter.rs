use anyhow::Ok;
use anyhow::{anyhow, Context};
use core::f32;
use serde::{Deserialize, Serialize};
use spin_sdk::http::{Request, Response};
use spin_sdk::{key_value::Store, variables};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::openrouter;

#[derive(Deserialize, Serialize, Debug)]
struct ModelsResponse {
    data: Vec<Model>,
}

#[derive(Deserialize, Serialize, Debug)]
pub struct Model {
    pub id: String,
    pub pricing: Pricing,
}

#[derive(Deserialize, Serialize, Debug)]
pub struct Pricing {
    pub prompt: String,
}

#[derive(Deserialize, Serialize, Debug)]
struct ChatResponse {
    choices: Vec<Choice>,
}

#[derive(Deserialize, Serialize, Debug)]
struct Choice {
    message: Message,
}

#[derive(Deserialize, Serialize, Debug)]
pub struct Message {
    pub content: String,
    pub role: String,
}

struct ModelResult {
    model: String,
    // status: bool,
    response: String,
}

pub struct Openrouter {
    pub model: String,
    pub free_models: Vec<Model>,
    pub store: Store,
}

impl Openrouter {
    pub async fn new() -> anyhow::Result<Self> {
        let openrouter_key = variables::get("openrouter_key").context("openrouter_key missing")?;
        let openrouter_api =
            variables::get("openrouter_api_endpoint").context("openrouter_api_endpoint missing")?;
        let timestamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();

        let store = Store::open_default().context("store open failed")?;

        let free_models: Vec<Model> = match store.get("models_v2")? {
            Some(bytes) => {
                let last_update: u64 = match store.get("last_update")? {
                    Some(bytes) => {
                        let arr: [u8; 8] = bytes
                            .try_into()
                            .map_err(|_| anyhow::anyhow!("Invalid timestamp bytes"))?;
                        u64::from_le_bytes(arr)
                    }
                    None => 0,
                };

                if timestamp - last_update > 60 * 60 * 24 {
                    Self::refresh_models(&store, &openrouter_key, &openrouter_api, timestamp)
                        .await?
                } else {
                    let models: Vec<Model> = match serde_json::from_slice(&bytes) {
                        Result::Ok(m) => m,
                        Err(err) => {
                            eprintln!("BAD CACHE: {:?}", err);

                            Self::refresh_models(
                                &store,
                                &openrouter_key,
                                &openrouter_api,
                                timestamp,
                            )
                            .await?
                        }
                    };
                    models
                }
            }
            None => {
                Self::refresh_models(&store, &openrouter_key, &openrouter_api, timestamp).await?
            }
        };

        let model = match store.get("model")? {
            Some(bytes) => String::from_utf8(bytes)?,
            None => {
                let model = Self::first_success_model(None, &free_models).await?;
                let m_asb: &[u8] = model.model.as_bytes();
                store.set("model", m_asb)?;
                model.model
            }
        };

        Ok(Self {
            model: model,
            free_models: free_models,
            store: store,
        })
    }

    async fn refresh_models(
        store: &Store,
        openrouter_key: &str,
        openrouter_api: &str,
        timestamp: u64,
    ) -> anyhow::Result<Vec<Model>> {
        let models = Self::get_free_models(openrouter_key, openrouter_api)
            .await
            .context("get_free_models error")?;

        store.set("models_v2", &serde_json::to_vec(&models)?)?;

        store.set("last_update", &timestamp.to_le_bytes())?;

        Ok(models)
    }

    async fn get_free_models(
        openrouter_key: &str,
        openrouter_api: &str,
    ) -> anyhow::Result<Vec<Model>> {
        let url = format!("{openrouter_api}/models");

        let request = Request::get(url)
            .header("Authorization", format!("Bearer {}", openrouter_key))
            .build();

        let response: Response = spin_sdk::http::send(request)
            .await
            .context("failed to send request to OpenRouter")?;

        let status = response.status();
        let body = String::from_utf8_lossy(response.body());

        if *status != 200 {
            return Err(anyhow!("OpenRouter returned status {}: {}", status, body));
        }

        let d: ModelsResponse = serde_json::from_slice(response.body())?;

        let models: Vec<Model> = d
            .data
            .into_iter()
            .filter(|m| m.pricing.prompt.parse::<f32>().unwrap_or(1.0) == 0.0)
            .collect();

        Ok(models)
    }

    async fn first_success_model(
        prompt: Option<&str>,
        models: &[Model],
    ) -> anyhow::Result<ModelResult> {
        for model in models {
            match Self::chat(prompt.unwrap_or("2+2?"), Some(&model.id)).await {
                Result::Ok(response) => {
                    eprintln!("SUCCESS: {}", model.id);
                    let store = Store::open_default().context("store open failed")?;
                    let m_asb: &[u8] = model.id.as_bytes();
                    store.set("model", m_asb)?;
                    return Ok(ModelResult {
                        model: model.id.clone(),
                        // status: true,
                        response: response.content,
                    });
                }

                Result::Err(err) => {
                    eprintln!("MODEL ERROR {}: {:?}", model.id, err);
                }
            }
        }
        Err(anyhow::anyhow!("No working model"))
    }

    pub async fn smart_chat(&self, text: &str) -> anyhow::Result<String> {
        let model = self.model.clone();
        let free_models = &self.free_models;
        let res = Self::chat(text, Some(&model)).await;

        match res {
            Result::Ok(message) => Ok(message.content),
            Result::Err(_) => {
                let result = Self::first_success_model(Some(text), &free_models).await?;
                return Ok(result.response);
            }
        }
    }

    pub async fn set_model(&mut self, model: &str) -> anyhow::Result<()> {
        let m_asb: &[u8] = model.as_bytes();
        self.store.set("model", m_asb)?;
        self.model = model.to_string();
        Ok(())
    }

    async fn chat(text: &str, model: Option<&str>) -> anyhow::Result<Message> {
        let openrouter_key = variables::get("openrouter_key")?;
        let openrouter_api = variables::get("openrouter_api_endpoint")?;

        let url = format!("{openrouter_api}/chat/completions");

        let body = serde_json::json!({
            "model": model,
            "messages": [
                {
                    "role": "user",
                    "content": text
                }
            ],
        });

        let request = Request::post(url, body.to_string())
            .header("Authorization", format!("Bearer {openrouter_key}"))
            .header("Content-Type", "application/json")
            .build();

        let response: Response = spin_sdk::http::send(request).await?;

        let status = response.status(); // возвращает ссылку
        let body = String::from_utf8_lossy(response.body());
        if *status != 200 {
            // разыменовываем ссылку через *
            return Err(anyhow::anyhow!(
                "OpenRouter returned status {}: {}",
                response.status(),
                body
            ));
        }

        let chat_response: ChatResponse = serde_json::from_slice(response.body())?;

        let choice = chat_response
            .choices
            .into_iter() // превращаем Vec в итератор
            .next() // берем первый элемент
            .ok_or_else(|| anyhow::anyhow!("OpenRouter returned empty choices"))?;

        Ok(choice.message)
    }
}
