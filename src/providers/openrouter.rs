use super::openrouter_cache;
use crate::error::{Result, ShimError};
use crate::provider::{Provider, ProviderRequest};
use crate::vision;
use serde_json::{json, Value};

/// OpenRouter (https://openrouter.ai) — an OpenAI Chat Completions-compatible
/// aggregator. Unlike the other providers, which translate *away* from Chat
/// Completions to a native dialect, OpenRouter *is* Chat Completions, so this is
/// a near-passthrough: messages, tools, vision, and `response_format` are
/// already in the target shape and are forwarded unchanged. Model slugs
/// (`vendor/model`, e.g. `anthropic/claude-sonnet-4.5`) contain a slash and
/// arrive here intact because the router splits only on the first `/`.
pub struct OpenRouter {
    pub api_key: String,
    pub base_url: String,
    /// The registered key of this entry, when it is a named instance of the kind (design note
    /// 0032); `None` reports the kind as the admission identity.
    instance: Option<String>,
    ids: crate::ids::SharedIds,
}

impl OpenRouter {
    pub fn new(api_key: String) -> Self {
        Self {
            api_key,
            base_url: "https://openrouter.ai/api/v1".to_string(),
            instance: None,
            ids: crate::ids::default_ids(),
        }
    }

    /// Take tool-call scopes, minted ids and received times from `ids`: with one source, equal input gives equal
    /// request bytes and response values (see [`crate::ids`]).
    pub fn with_ids(mut self, ids: crate::ids::SharedIds) -> Self {
        self.ids = ids;
        self
    }

    /// Make this entry a named instance of its kind: the admission identity (lane, limits,
    /// circuit, usage) is `name`, while pricing, replay and tool handling still read the kind.
    pub fn with_instance(mut self, name: &str) -> Self {
        self.instance = Some(name.to_owned());
        self
    }

    pub fn with_base_url(mut self, url: String) -> Self {
        self.base_url = url;
        self
    }
}

/// OpenRouter's reasoning-effort vocabulary is a superset of the unified one, so
/// the mapping is 1:1 (no per-model clamp — OpenRouter enforces the underlying
/// model's limits itself). `reasoning_mode: "pro"` bumps one tier, mirroring the
/// other providers; explicit `none` always wins.
fn normalize_openrouter_effort(effort: &str, pro: bool) -> &'static str {
    let base = match effort {
        "none" => "none",
        "minimal" => "minimal",
        "low" => "low",
        "medium" => "medium",
        "high" => "high",
        "xhigh" => "xhigh",
        "max" => "max",
        _ => "medium",
    };
    if !pro {
        return base;
    }
    match base {
        "none" => "none",
        "minimal" => "low",
        "low" => "medium",
        "medium" => "high",
        "high" => "xhigh",
        _ => "max", // xhigh, max
    }
}

/// Sanitize messages for OpenRouter (OpenAI Chat Completions native). Strip
/// llmshim-normalized / foreign-provider fields so multi-model conversations
/// don't leak them, and normalize vision blocks to OpenAI form. Messages,
/// `tool_calls`, and `role: "tool"` all stay in Chat Completions shape.
///
/// Same-role adjacency passes through unchanged. OpenRouter is an aggregator:
/// its own API is Chat Completions and documents no alternation rule
/// (openrouter.ai/docs, API reference and parameters). Whether the vendor
/// behind a given slug rejects adjacent turns is unknown from here and is
/// OpenRouter's to reconcile; a faithful passthrough does not pre-empt it by
/// merging, which would destroy message boundaries for the vendors that
/// accept them.
fn sanitize_messages(messages: &[Value]) -> Vec<Value> {
    messages
        .iter()
        .map(|msg| {
            let mut out = msg.clone();
            if let Some(obj) = out.as_object_mut() {
                obj.remove("annotations");
                obj.remove("refusal");
            }
            if let Some(content) = out.get("content").cloned() {
                if content.is_array() {
                    // Normalize any image format to Chat Completions `image_url`,
                    // and any Responses-style `input_text` back to `text`.
                    let translated =
                        vision::translate_content_blocks(&content, vision::to_openai_chat);
                    out["content"] = normalize_text_blocks_to_chat(&translated);
                }
            }
            out
        })
        .collect()
}

/// Convert Responses-style `input_text` blocks back to Chat Completions `text`.
/// (llmshim's canonical input already uses `text`; this only matters when a
/// caller mixes in Responses-format blocks.)
fn normalize_text_blocks_to_chat(content: &Value) -> Value {
    match content {
        Value::Array(blocks) => Value::Array(
            blocks
                .iter()
                .map(|b| {
                    if b.get("type").and_then(|t| t.as_str()) == Some("input_text") {
                        let mut out = b.clone();
                        out["type"] = json!("text");
                        out
                    } else {
                        b.clone()
                    }
                })
                .collect(),
        ),
        _ => content.clone(),
    }
}

impl Provider for OpenRouter {
    fn name(&self) -> &str {
        "openrouter"
    }

    fn instance(&self) -> &str {
        self.instance.as_deref().unwrap_or(self.name())
    }

    fn request_admission_policy(&self) -> crate::provider::RequestAdmissionPolicy {
        crate::provider::RequestAdmissionPolicy::namespaced(
            "x-openrouter",
            &["model", "messages"],
            &["tools", "tool_choice", "response_format", "reasoning"],
            &["max_tokens", "max_completion_tokens"],
        )
    }

    fn replay_target(&self, model: &str) -> crate::reasoning::ReplayTarget {
        crate::reasoning::ReplayTarget::new(
            self.name(),
            model,
            crate::reasoning::WireFormat::OpenAiChat,
        )
        .with_ids(self.ids.clone())
        .bind_account(&self.base_url, Some(&self.api_key))
    }

    fn transcription_models(&self) -> Vec<crate::audio::TranscriptionModelInfo> {
        super::openrouter_audio::transcription_models(self.name())
    }

    /// OpenRouter's `/audio/transcriptions` takes the OpenAI multipart form.
    /// Its schema has no `prompt` field and answers only `json` or
    /// `verbose_json`, so a prompt and `text` are refused here rather than
    /// forwarded. Model slugs are not checked
    /// locally; OpenRouter refuses a model it does not serve.
    fn transcription_request(
        &self,
        model: &str,
        request: &crate::audio::TranscriptionRequest,
    ) -> Result<crate::audio::TranscriptionUpload> {
        use crate::error::provider_error as error;
        if !matches!(
            request.response_format.as_deref().unwrap_or("json"),
            "json" | "verbose_json"
        ) {
            return Err(error(
                400,
                "OpenRouter transcription supports json or verbose_json response format",
            ));
        }
        if request.prompt.is_some() {
            return Err(error(
                400,
                "OpenRouter transcription does not accept a prompt",
            ));
        }
        crate::audio::transcription_upload(&self.base_url, &self.api_key, model, request)
    }

    /// Usage keeps OpenRouter's `seconds` and token counts. The bill is its
    /// reported `usage.cost`; without one the cost is unknown, because the
    /// catalog's transcription rates cover only OpenAI's own models.
    fn transcription_response(
        &self,
        _model: &str,
        _request: &crate::audio::TranscriptionRequest,
        response: Value,
    ) -> Result<crate::audio::TranscriptionResponse> {
        body_error(&response)?;
        let (text, mut usage) = crate::audio::transcript(response)?;
        let reported = crate::cost::reported(&usage);
        usage["cost_usd"] = reported.map_or(Value::Null, Value::from);
        usage["cost_source"] = if reported.is_some() {
            crate::cost::SOURCE_PROVIDER
        } else {
            "unknown"
        }
        .into();
        Ok(crate::audio::TranscriptionResponse { text, usage })
    }

    fn credential_check_request(&self) -> Result<Option<ProviderRequest>> {
        Ok(Some(ProviderRequest {
            url: format!("{}/key", self.base_url),
            headers: vec![(
                "Authorization".to_string(),
                format!("Bearer {}", self.api_key),
            )],
            body: Value::Null,
        }))
    }

    fn credential_check_response(&self, response: Value) -> Result<()> {
        body_error(&response)?;
        let data = response.get("data").and_then(Value::as_object);
        let valid = data.is_some_and(|data| {
            data.get("label")
                .and_then(Value::as_str)
                .is_some_and(|label| !label.is_empty())
                && data.get("usage").is_some_and(Value::is_number)
                && data.get("is_management_key").is_some_and(Value::is_boolean)
        });
        if valid {
            return Ok(());
        }
        Err(ShimError::ProviderError {
            status: 502,
            body: "OpenRouter's key response carried no usable key data".into(),
            retry_after: None,
        })
    }

    fn transform_request(&self, model: &str, request: &Value) -> Result<ProviderRequest> {
        crate::reasoning::preflight_request(request)?;
        let mut schema_budget = crate::schema::RequestBudget::new();
        let request = crate::schema::prepare_request(request, &mut schema_budget)?;
        // Apply cache markers if the model family supports them on OpenRouter.
        let request = if let Some(config) = openrouter_cache::model_cache_config(model) {
            crate::cache::prepare_request_with_config(&request, config)?
        } else {
            crate::cache::prepare_request(&request, crate::reasoning::WireFormat::OpenAiChat)?
        };
        let request = crate::reasoning::prepare_request(&request, &self.replay_target(model))?;
        let request = crate::toolcall::prepare_request(&request, &self.replay_target(model))?;
        let obj = request.as_object().ok_or(ShimError::MissingModel)?;
        let messages = obj
            .get("messages")
            .and_then(|m| m.as_array())
            .ok_or(ShimError::MissingModel)?;

        let mut body = json!({
            "model": model,
            "messages": sanitize_messages(messages),
        });
        let body_obj = body.as_object_mut().unwrap();

        // Standard Chat Completions params — forwarded unchanged (OpenRouter is
        // the target format, so tools/response_format need no translation).
        for key in [
            "max_tokens",
            "max_completion_tokens",
            "temperature",
            "top_p",
            "top_k",
            "frequency_penalty",
            "presence_penalty",
            "stop",
            "seed",
            "stream",
            "stream_options",
            // `usage: {include: bool}`, OpenRouter's former accounting
            // switch. Forwarded but never injected: measured 2026-09-22,
            // accounting is unconditional — a stream carries it with no
            // `stream_options`, and `include: false` does not suppress it.
            // OpenRouter's docs now call both parameters deprecated and
            // without effect. So there is nothing to ask for, and injecting a
            // no-op would be a passthrough that invents a parameter; an
            // explicit caller value still rides through for any
            // OpenRouter-compatible endpoint that does honour it.
            "usage",
            "tools",
            "tool_choice",
            "parallel_tool_calls",
            "response_format",
            "logprobs",
            "top_logprobs",
            "n",
        ] {
            if let Some(v) = obj.get(key) {
                body_obj.insert(key.to_string(), v.clone());
            }
        }

        // Unified reasoning -> OpenRouter `reasoning: {effort}`. A native
        // `x-openrouter.reasoning` object takes precedence and is copied below.
        let has_native_reasoning = obj
            .get("x-openrouter")
            .and_then(|x| x.get("reasoning"))
            .is_some();
        if !has_native_reasoning {
            if let Some(effort) = obj.get("reasoning_effort").and_then(|e| e.as_str()) {
                let pro = obj.get("reasoning_mode").and_then(|m| m.as_str()) == Some("pro");
                let effort = normalize_openrouter_effort(effort, pro);
                body_obj.insert("reasoning".to_string(), json!({ "effort": effort }));
            }
        }

        let mut headers = vec![
            (
                "Authorization".to_string(),
                format!("Bearer {}", self.api_key),
            ),
            ("Content-Type".to_string(), "application/json".to_string()),
        ];

        // x-openrouter namespace: OpenRouter-only controls. Body params
        // (provider, models, transforms, route, reasoning) are copied into the
        // body; the two attribution headers are copied to headers, not the body.
        if let Some(ext) = obj.get("x-openrouter").and_then(|e| e.as_object()) {
            for (k, v) in ext {
                match k.as_str() {
                    "http_referer" | "HTTP-Referer" => {
                        if let Some(s) = v.as_str() {
                            headers.push(("HTTP-Referer".to_string(), s.to_string()));
                        }
                    }
                    "x_title" | "X-Title" => {
                        if let Some(s) = v.as_str() {
                            headers.push(("X-Title".to_string(), s.to_string()));
                        }
                    }
                    _ => {
                        body_obj.insert(k.clone(), v.clone());
                    }
                }
            }
        }

        // OpenRouter enables the `middle-out` transform by default, which
        // silently drops middle messages to fit the context window. For a
        // faithful passthrough we disable it; callers opt back in via
        // `x-openrouter.transforms`.
        if !body_obj.contains_key("transforms") {
            body_obj.insert("transforms".to_string(), json!([]));
        }

        let url = format!("{}/chat/completions", self.base_url);
        crate::toolcall::validate_native(&body, &self.replay_target(model))?;
        crate::schema::normalize_native_tools(
            crate::schema::Target::OpenAiChat,
            &mut body,
            &mut schema_budget,
        )?;
        crate::shim::native_format(
            &request,
            crate::reasoning::WireFormat::OpenAiChat,
            &mut body,
            &mut schema_budget,
        )?;
        // Finish request with model-specific cache config if needed.
        if let Some(config) = openrouter_cache::model_cache_config(model) {
            crate::cache::finish_request_with_config(&request, &mut body, config)?;
        } else {
            // For models without explicit cache support, just remove x-cache header.
            if let Some(obj) = body.as_object_mut() {
                obj.remove("x-cache");
            }
        }
        Ok(ProviderRequest { url, headers, body })
    }

    fn transform_response(&self, model: &str, response: Value) -> Result<Value> {
        let native = response.clone();
        let mut result = self.transform_response_native(model, response)?;
        crate::derived_response::capture_unary(&self.replay_target(model), &native, &mut result)?;
        Ok(result)
    }

    fn transform_stream_chunk(&self, model: &str, chunk: &str) -> Result<Option<String>> {
        crate::json_bounds::enforce_sse_complexity(chunk)?;
        let result = self.transform_stream_chunk_native(model, chunk)?;
        let native: Value = match serde_json::from_str(chunk) {
            Ok(v) => v,
            Err(_) => return Ok(result),
        };
        crate::reasoning::capture_stream(&self.replay_target(model), &native, result)
    }
}

impl OpenRouter {
    fn transform_response_native(&self, _model: &str, mut response: Value) -> Result<Value> {
        if !response.is_object() {
            return Err(ShimError::ProviderError {
                status: 502,
                body: "invalid upstream response shape".into(),
                retry_after: None,
            });
        }
        body_error(&response)?;
        crate::usage::normalize_response(&mut response);
        Ok(response)
    }
}

/// Non-stream errors usually surface via HTTP status, but a 200 answer can
/// also carry a body-level `error` object; turn it into a ProviderError with
/// OpenRouter's own code and message.
fn body_error(response: &Value) -> Result<()> {
    if let Some(err) = response.get("error") {
        if !err.is_null() {
            let message = err
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("unknown error")
                .to_string();
            let status = err.get("code").and_then(|c| c.as_u64()).unwrap_or(400) as u16;
            return Err(ShimError::ProviderError {
                status,
                body: message,
                retry_after: None,
            });
        }
    }
    Ok(())
}

impl OpenRouter {
    fn transform_stream_chunk_native(&self, _model: &str, chunk: &str) -> Result<Option<String>> {
        // OpenRouter's SSE chunks are OpenAI-delta shaped. Parse, normalize the
        // reasoning delta, and forward. Unparseable payloads (e.g. stray
        // keepalive text) are skipped. `data: [DONE]` and `:`-comment keepalives
        // are already handled by the client's SSE reader.
        let mut parsed: Value = match serde_json::from_str(chunk) {
            Ok(v) => v,
            Err(_) => return Ok(None),
        };

        if parsed.get("usage").is_some_and(Value::is_object) {
            crate::usage::normalize_response(&mut parsed);
        }
        Ok(Some(serde_json::to_string(&parsed)?))
    }
}
