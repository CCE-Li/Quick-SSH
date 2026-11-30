//! AI Provider：LLM 通信层（OpenAI 兼容 HTTP via `curl` / 本地 ollama CLI）
//!
//! Phase 8：零新增依赖。双后端（决策 D3 选项 A/B 兼容）：
//! - [`ProviderKind::OpenAI`]：`curl -s` 调 OpenAI 兼容 `/chat/completions`
//! - [`ProviderKind::Ollama`]：优先走 `ollama run` CLI（本地优先 / 离线可用），
//!   也支持 `curl` 直连本地 11434 端口
//!
//! API Key 解析顺序（OpenAI 兼容后端）：
//! 1. 环境变量 `QSSH_OPENAI_API_KEY`
//! 2. 环境变量 `OPENCODE_API_KEY`（opencode-go 的标准变量）
//! 3. opencode 登录凭证 `~/.local/share/opencode/auth.json`（key 不落盘在本项目配置中）

use std::process::Command;

use serde_json::json;

use super::tools::ToolCall;

/// Provider 类型
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProviderKind {
    /// OpenAI 兼容 HTTP（DeepSeek / Qwen / OpenAI ...）
    #[default]
    OpenAI,
    /// opencode-go（`https://opencode.ai/zen/go/v1`，OpenAI 兼容）
    OpenCodeGo,
    /// 本地 ollama（离线可用）
    Ollama,
}

/// opencode-go 的 API 端点（models.dev 注册表定义，OpenAI 兼容）
pub const OPENCODE_GO_BASE_URL: &str = "https://opencode.ai/zen/go/v1";

/// opencode-go 常用模型名
pub const OPENCODE_GO_MODEL: &str = "deepseek-v4-flash";

/// opencode 登录凭证文件（相对 data 目录）
pub const OPENCODE_AUTH_RELATIVE_PATH: &str = "opencode/auth.json";

/// opencode 登录凭证中的 provider 名
pub const OPENCODE_GO_AUTH_KEY: &str = "opencode-go";

/// opencode 的标准 API key 环境变量
pub const OPENCODE_API_KEY_ENV: &str = "OPENCODE_API_KEY";

/// 供应商预设：端点 + 默认模型 + API Key 环境变量
///
/// 端点与模型 id 取自 models.dev 注册表（与 Command Code `/providers` 向导同源），
/// 不做猜测。`base_url` / `model` 为空表示该供应商必须由用户显式填写。
pub struct ProviderPreset {
    /// `agent.json` 中 `provider` 字段使用的 id
    pub id: &'static str,
    /// 展示名（TUI / WebUI）
    pub label: &'static str,
    /// OpenAI 兼容端点（空 = 需用户填写）
    pub base_url: &'static str,
    /// 默认模型（空 = 需用户填写）
    pub model: &'static str,
    /// API Key 环境变量（按优先级尝试）
    pub api_key_envs: &'static [&'static str],
}

/// 内置供应商预设（WebUI 下拉 / TUI 校验 / 默认值填充共用同一份定义）
pub const PROVIDER_PRESETS: &[ProviderPreset] = &[
    ProviderPreset {
        id: "openai",
        label: "OpenAI",
        base_url: "https://api.openai.com/v1",
        model: "gpt-5.4",
        api_key_envs: &["OPENAI_API_KEY"],
    },
    ProviderPreset {
        id: "deepseek",
        label: "DeepSeek",
        base_url: "https://api.deepseek.com",
        model: "deepseek-v4-flash",
        api_key_envs: &["DEEPSEEK_API_KEY"],
    },
    ProviderPreset {
        id: "gemini",
        label: "Google Gemini（OpenAI 兼容层）",
        base_url: "https://generativelanguage.googleapis.com/v1beta/openai",
        model: "gemini-flash-latest",
        api_key_envs: &[
            "GEMINI_API_KEY",
            "GOOGLE_API_KEY",
            "GOOGLE_GENERATIVE_AI_API_KEY",
        ],
    },
    ProviderPreset {
        id: "doubao",
        label: "豆包 / 火山方舟",
        base_url: "https://ark.cn-beijing.volces.com/api/v3",
        model: "doubao-seed-2-1-pro-260628",
        api_key_envs: &["ARK_API_KEY"],
    },
    // Command Code 未公开 OpenAI 兼容端点（其 BYOK 是反向的：在 CLI 里配置别家），
    // 因此这里只提供 id 与密钥变量，端点需用户填写自己的网关地址。
    ProviderPreset {
        id: "commandcode",
        label: "Command Code（需自填网关）",
        base_url: "",
        model: "",
        api_key_envs: &["COMMANDCODE_API_KEY"],
    },
    ProviderPreset {
        id: "opencode",
        label: "opencode-go",
        base_url: OPENCODE_GO_BASE_URL,
        model: OPENCODE_GO_MODEL,
        api_key_envs: &[OPENCODE_API_KEY_ENV],
    },
    ProviderPreset {
        id: "ollama",
        label: "Ollama（本地）",
        base_url: "http://localhost:11434",
        model: "",
        api_key_envs: &[],
    },
    ProviderPreset {
        id: "custom",
        label: "OpenAI 兼容（自定义）",
        base_url: "",
        model: "",
        api_key_envs: &[],
    },
];

/// 归一化 provider 字段：预设 id 原样返回，常见别名映射到对应预设 id
pub fn canonical_provider_id(value: &str) -> Option<&'static str> {
    let value = value.trim().to_ascii_lowercase().replace('_', "-");
    if let Some(preset) = PROVIDER_PRESETS.iter().find(|p| p.id == value.as_str()) {
        return Some(preset.id);
    }
    Some(match value.as_str() {
        "openai-compatible" | "compatible" | "qwen" | "dashscope" => "custom",
        "google" | "google-gemini" | "gemini-openai" => "gemini",
        "volcengine" | "volcengine-ark" | "ark" | "volc" => "doubao",
        "command-code" => "commandcode",
        "opencode-go" => "opencode",
        "local" => "ollama",
        _ => return None,
    })
}

/// 查询供应商预设（含别名归一化）
pub fn provider_preset(value: &str) -> Option<&'static ProviderPreset> {
    let id = canonical_provider_id(value)?;
    PROVIDER_PRESETS.iter().find(|preset| preset.id == id)
}

impl ProviderKind {
    /// 从配置字符串解析（供应商预设决定传输类型：仅 ollama / opencode 有专属后端）
    pub fn from_str(s: &str) -> Option<Self> {
        let id = canonical_provider_id(s)?;
        Some(match id {
            "opencode" => ProviderKind::OpenCodeGo,
            "ollama" => ProviderKind::Ollama,
            _ => ProviderKind::OpenAI,
        })
    }

    /// 配置字符串（与 [`from_str`] 互逆）
    pub fn as_str(self) -> &'static str {
        match self {
            ProviderKind::OpenAI => "openai",
            ProviderKind::OpenCodeGo => "opencode",
            ProviderKind::Ollama => "ollama",
        }
    }
}

/// Provider 配置
#[derive(Debug, Clone)]
pub struct ProviderConfig {
    pub kind: ProviderKind,
    /// OpenAI 兼容 base_url（如 `https://api.deepseek.com/v1`）
    pub base_url: String,
    /// 模型名（如 `deepseek-chat` / `qwen2.5:7b`）
    pub model: String,
    /// 请求超时（秒）
    pub timeout_secs: u64,
    /// 显式配置的 API Key（`None` 时回退到环境变量 / opencode auth.json）
    pub api_key: Option<String>,
    /// 供应商预设声明的 API Key 环境变量（按优先级尝试）
    pub api_key_envs: &'static [&'static str],
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            kind: ProviderKind::OpenAI,
            base_url: "https://api.deepseek.com/v1".to_string(),
            model: "deepseek-chat".to_string(),
            timeout_secs: 60,
            api_key: None,
            api_key_envs: &[],
        }
    }
}

/// 单条对话消息
#[derive(Debug, Clone)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

/// LLM 回复
#[derive(Debug, Clone)]
pub struct ChatReply {
    /// 自然语言回复
    pub text: String,
    /// 解析出的工具调用（可能为空）
    pub tool_call: Option<ToolCall>,
}

/// 调用 LLM（阻塞，带超时）。
///
/// 返回 [`ProviderError`]，由调用方决定降级策略。
pub fn chat(
    config: &ProviderConfig,
    messages: &[ChatMessage],
    available_tools: &str,
) -> Result<ChatReply, ProviderError> {
    match config.kind {
        ProviderKind::OpenAI | ProviderKind::OpenCodeGo => {
            chat_openai(config, messages, available_tools)
        }
        ProviderKind::Ollama => match chat_ollama_cli(config, messages, available_tools) {
            Ok(reply) => Ok(reply),
            Err(_) => chat_ollama_http(config, messages, available_tools),
        },
    }
}

/// OpenAI 兼容 API：`curl -s <base_url>/chat/completions`
fn chat_openai(
    config: &ProviderConfig,
    messages: &[ChatMessage],
    available_tools: &str,
) -> Result<ChatReply, ProviderError> {
    let api_key = resolve_api_key(config)?;

    let system = format!(
        "你是 Quick-SSH 的运维助手。你可以调用工具管理远程服务器。\n\
         可用工具（每次回复若需工具，请单独一行输出如下格式，不要夹杂其他内容）：\n\
         {available_tools}\n\
         若需要工具，仅输出 tool:name 目标=值 形式，例如：\n\
         tool:server.status\n\
         tool:service.restart 目标=cron\n\
         否则直接输出自然语言回复。"
    );
    let mut payload_messages = vec![json!({ "role": "system", "content": system })];
    for message in messages {
        payload_messages.push(json!({
            "role": message.role,
            "content": message.content,
        }));
    }

    let body = json!({
        "model": config.model,
        "messages": payload_messages,
        "temperature": 0.2,
        "max_tokens": 1024,
    })
    .to_string();

    let base = config.base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err(ProviderError::MissingBaseUrl);
    }
    let url = format!("{base}/chat/completions");
    let mut command = Command::new("curl");
    command
        .args(curl_https_args(config.timeout_secs))
        .args(["-X", "POST"])
        .args(["-H", "Content-Type: application/json"])
        .args(["-H", &format!("Authorization: Bearer {}", api_key)])
        .args(["-d", &body])
        .arg(&url);

    let text = run_curl(command)?;
    let parsed: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| ProviderError::Parse(format!("JSON 解析失败: {e}")))?;

    let payload = openai_payload(&parsed).ok_or_else(|| {
        ProviderError::Parse(format!(
            "响应不是 OpenAI 兼容格式（缺少 choices）: {}",
            truncate_body(&text)
        ))
    })?;
    let choice = &payload["choices"][0];
    let content = choice["message"]["content"]
        .as_str()
        .ok_or_else(|| ProviderError::Parse(missing_content_error(choice)))?;

    Ok(build_reply(content))
}

/// 定位 OpenAI 兼容响应主体。
///
/// 标准格式把 `choices` 放在顶层；部分网关（sub2api 系）会再包一层
/// `{"data": {...}, "success": true}`，此时取内层的 `data`。
fn openai_payload(parsed: &serde_json::Value) -> Option<&serde_json::Value> {
    if parsed["choices"].is_array() {
        Some(parsed)
    } else if parsed["data"]["choices"].is_array() {
        Some(&parsed["data"])
    } else {
        None
    }
}

/// 诊断“响应缺少 content”：附带 finish_reason 与 message 结构线索。
///
/// 兼容 OpenAI 格式（传 `choices[0]`）与 ollama 格式（传 `message`）。
fn missing_content_error(choice_or_message: &serde_json::Value) -> String {
    let msg = &choice_or_message["message"];
    let finish = choice_or_message["finish_reason"]
        .as_str()
        .unwrap_or("unknown");
    let has_tools = msg["tool_calls"].as_array().is_some_and(|c| !c.is_empty());
    let has_reasoning = msg["reasoning_content"]
        .as_str()
        .is_some_and(|s| !s.trim().is_empty());
    format!(
        "响应缺少 content（finish_reason: {finish}, tool_calls: {has_tools}, reasoning_content: {has_reasoning}）"
    )
}

/// 解析 API Key，优先级：
/// 1. 配置中显式设置的 `api_key`（`ProviderConfig.api_key`，WebUI 配置）
/// 2. 供应商预设声明的环境变量（如 `DEEPSEEK_API_KEY` / `GEMINI_API_KEY` / `ARK_API_KEY`）
/// 3. 通用环境变量 `QSSH_OPENAI_API_KEY`（Quick-SSH 专属）
/// 4. 通用环境变量 `OPENCODE_API_KEY`（opencode-go 标准变量）
/// 5. opencode 登录凭证 `~/.local/share/opencode/auth.json` 中对应 provider 的 `key`
fn resolve_api_key(config: &ProviderConfig) -> Result<String, ProviderError> {
    // 1. 显式配置的 key 优先级最高
    if let Some(key) = config.api_key.as_deref() {
        if !key.trim().is_empty() {
            return Ok(key.trim().to_string());
        }
    }
    // 2. 供应商自己的环境变量
    for var in config.api_key_envs {
        if let Ok(key) = std::env::var(var) {
            if !key.trim().is_empty() {
                return Ok(key);
            }
        }
    }
    // 3. 通用环境变量
    for var in ["QSSH_OPENAI_API_KEY", OPENCODE_API_KEY_ENV] {
        if let Ok(key) = std::env::var(var) {
            if !key.trim().is_empty() {
                return Ok(key);
            }
        }
    }
    // 4. opencode 登录凭证回退（仅对 opencode / opencode-go provider）
    let auth_name = match config.kind {
        ProviderKind::OpenCodeGo => Some(OPENCODE_GO_AUTH_KEY),
        _ => None,
    };
    if let Some(name) = auth_name {
        if let Ok(key) = read_opencode_auth_key(name) {
            if !key.trim().is_empty() {
                return Ok(key);
            }
        }
    }
    Err(ProviderError::MissingApiKey)
}

/// opencode 登录凭证路径：`~/.local/share/opencode/auth.json`
///（macOS / Linux 也可用 `~/.config/opencode/auth.json`，这里优先 data 目录）
fn opencode_auth_path() -> std::path::PathBuf {
    if let Some(data) = dirs::data_local_dir() {
        let candidate = data.join(OPENCODE_AUTH_RELATIVE_PATH);
        if candidate.exists() {
            return candidate;
        }
    }
    if let Some(config) = dirs::config_dir() {
        let candidate = config.join(OPENCODE_AUTH_RELATIVE_PATH);
        if candidate.exists() {
            return candidate;
        }
    }
    dirs::data_local_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join(OPENCODE_AUTH_RELATIVE_PATH)
}

/// 读取 opencode `auth.json` 中指定 provider 的 API key。
///
/// 结构示例：`{ "opencode-go": { "type": "api", "key": "sk-..." } }`
fn read_opencode_auth_key(provider_name: &str) -> Result<String, ProviderError> {
    let path = opencode_auth_path();
    let content = std::fs::read_to_string(&path).map_err(|_| ProviderError::MissingApiKey)?;
    let parsed: serde_json::Value =
        serde_json::from_str(&content).map_err(|_| ProviderError::MissingApiKey)?;
    let key = parsed[provider_name]["key"]
        .as_str()
        .map(|s| s.to_string())
        .ok_or(ProviderError::MissingApiKey)?;
    Ok(key)
}

/// ollama CLI：`ollama run <model> "<prompt>"`
fn chat_ollama_cli(
    config: &ProviderConfig,
    messages: &[ChatMessage],
    available_tools: &str,
) -> Result<ChatReply, ProviderError> {
    // 拼接对话历史为单一提示（ollama run 单轮）
    let mut prompt = String::new();
    prompt.push_str(&format!(
        "你是 Quick-SSH 的运维助手。可用工具：\n{}\n\n",
        available_tools
    ));
    for message in messages {
        let role = match message.role.as_str() {
            "user" => "用户",
            "assistant" => "助手",
            _ => "系统",
        };
        prompt.push_str(&format!("{role}: {}\n", message.content));
    }
    prompt.push_str("\n请回复。若需调用工具，单独一行输出 tool:name 目标=值。");

    let mut command = Command::new("ollama");
    command
        .args(["run", &config.model, &prompt])
        .env("OLLAMA_HOST", config.base_url.clone());

    let output = command
        .output()
        .map_err(|e| ProviderError::Spawn(e.to_string()))?;

    if !output.status.success() {
        return Err(ProviderError::Http(format!(
            "ollama 退出码 {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        )));
    }

    Ok(build_reply(&String::from_utf8_lossy(&output.stdout)))
}

/// ollama HTTP：`curl -s <base_url>/api/chat`
fn chat_ollama_http(
    config: &ProviderConfig,
    messages: &[ChatMessage],
    available_tools: &str,
) -> Result<ChatReply, ProviderError> {
    let system = format!(
        "你是 Quick-SSH 的运维助手。可用工具：\n{available_tools}\n\
         若需调用工具，单独一行输出 tool:name 目标=值。"
    );
    let mut payload_messages = vec![json!({ "role": "system", "content": system })];
    for message in messages {
        payload_messages.push(json!({ "role": message.role, "content": message.content }));
    }
    let body = json!({
        "model": config.model,
        "messages": payload_messages,
        "stream": false,
    })
    .to_string();

    let base = if config.base_url.is_empty() {
        "http://localhost:11434".to_string()
    } else {
        config.base_url.clone()
    };
    let url = format!("{}/api/chat", base.trim_end_matches('/'));

    let mut command = Command::new("curl");
    command
        .args(curl_https_args(config.timeout_secs))
        .args(["-X", "POST"])
        .args(["-H", "Content-Type: application/json"])
        .args(["-d", &body])
        .arg(&url);

    let text = run_curl(command)?;
    let parsed: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| ProviderError::Parse(format!("JSON 解析失败: {e}")))?;

    let content = parsed["message"]["content"]
        .as_str()
        .ok_or_else(|| ProviderError::Parse(missing_content_error(&parsed)))?;

    Ok(build_reply(content))
}

/// 获取 Provider 支持的模型列表（OpenAI 兼容 API）。
///
/// 通过 `curl -s <base_url>/models` 拉取 `data[].id` 列表；
/// Ollama 本地后端通过 `/api/tags` 获取。失败时返回 [`ProviderError`]。
pub fn list_models(config: &ProviderConfig) -> Result<Vec<String>, ProviderError> {
    match config.kind {
        ProviderKind::OpenAI | ProviderKind::OpenCodeGo => list_models_openai(config),
        ProviderKind::Ollama => list_models_ollama(config),
    }
}

/// OpenAI 兼容：`curl -s <base_url>/models` → `data[].id`
fn list_models_openai(config: &ProviderConfig) -> Result<Vec<String>, ProviderError> {
    let base = config.base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err(ProviderError::MissingBaseUrl);
    }
    let api_key = resolve_api_key(config)?;
    let url = format!("{base}/models");

    let mut command = Command::new("curl");
    command
        .args(curl_https_args(config.timeout_secs))
        .args(["-H", &format!("Authorization: Bearer {}", api_key)])
        .arg(&url);

    let text = run_curl(command)?;
    let parsed: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| ProviderError::Parse(format!("JSON 解析失败: {e}")))?;

    let mut models = Vec::new();
    if let Some(arr) = parsed["data"].as_array() {
        for item in arr {
            if let Some(id) = item["id"].as_str() {
                if !id.trim().is_empty() {
                    models.push(id.to_string());
                }
            }
        }
    }
    models.sort();
    models.dedup();
    Ok(models)
}

/// Ollama：`curl -s <base_url>/api/tags` → `models[].name`
fn list_models_ollama(config: &ProviderConfig) -> Result<Vec<String>, ProviderError> {
    let base = if config.base_url.is_empty() {
        "http://localhost:11434".to_string()
    } else {
        config.base_url.clone()
    };
    let url = format!("{}/api/tags", base.trim_end_matches('/'));

    let mut command = Command::new("curl");
    command.args(curl_https_args(config.timeout_secs)).arg(&url);

    let text = run_curl(command)?;
    let parsed: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| ProviderError::Parse(format!("JSON 解析失败: {e}")))?;

    let mut models = Vec::new();
    if let Some(arr) = parsed["models"].as_array() {
        for item in arr {
            if let Some(name) = item["name"].as_str() {
                if !name.trim().is_empty() {
                    models.push(name.to_string());
                }
            }
        }
    }
    models.sort();
    models.dedup();
    Ok(models)
}

/// 从 LLM 回复构建 [`ChatReply`]：提取首行 `tool:` 调用
fn build_reply(content: &str) -> ChatReply {
    // 优先整段匹配（LLM 可能在回复后附带工具调用）
    let tool_call = content
        .lines()
        .find_map(|line| super::tools::parse_tool_call(line.trim()))
        .or_else(|| super::tools::parse_tool_call(content));
    let text = if tool_call.is_some() {
        // 移除工具调用行，保留其余说明
        content
            .lines()
            .filter(|line| super::tools::parse_tool_call(line.trim()).is_none())
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_string()
    } else {
        content.to_string()
    };
    ChatReply { text, tool_call }
}

/// 构建 HTTPS curl 基础参数：
/// - `-sS`：静默成功输出，但失败时保留 curl 的 stderr 诊断信息
///   （此前用 `-s` 会把 curl 35 等具体错误完全吞掉）
/// - `--ssl-no-revoke`：Windows Schannel 后端禁用证书吊销检查。
///   吊销检查在受限网络 / 代理下失败是 curl 35（`CURLE_SSL_CONNECT_ERROR`）
///   的最常见根因，禁用后证书链验证仍由 Schannel 完成。
///
/// 刻意不用 `-f`：`-f` 会让 curl 丢弃 4xx/5xx 的响应体，只留下
/// `(22) The requested URL returned error: 404`，于是网关真正的原因
/// （如“模型不存在”“余额不足”）永远看不到。HTTP 状态码与响应体改由
/// [`run_curl`] 通过 `-w` 取回并解析。
fn curl_https_args(timeout_secs: u64) -> Vec<String> {
    vec![
        "-sS".to_string(),
        "-m".to_string(),
        timeout_secs.to_string(),
        "--ssl-no-revoke".to_string(),
    ]
}

/// 状态码标记：curl `-w` 追加在响应体末尾，用不可见控制字符分隔，
/// 避免与 JSON 响应体本身混淆。
const HTTP_STATUS_MARKER: &str = "\u{1}__HTTP_STATUS__:";

/// 执行 curl 并返回响应体；HTTP 4xx/5xx 时把状态码与响应体一起作为错误返回。
fn run_curl(mut command: Command) -> Result<String, ProviderError> {
    command
        .args(["-w", &format!("{HTTP_STATUS_MARKER}%{{http_code}}")])
        .arg("-o")
        .arg("-");
    let output = command
        .output()
        .map_err(|e| ProviderError::Spawn(e.to_string()))?;

    if !output.status.success() {
        return Err(ProviderError::Http(curl_error(
            output.status.code(),
            &output.stderr,
        )));
    }

    let raw = String::from_utf8_lossy(&output.stdout).to_string();
    let (body, status) = match raw.rsplit_once(HTTP_STATUS_MARKER) {
        Some((body, status)) => (body, status.trim().parse::<u16>().ok()),
        None => (raw.as_str(), None),
    };
    let status = status.unwrap_or(0);
    if status >= 400 {
        return Err(ProviderError::Http(http_status_error(status, body)));
    }
    Ok(body.to_string())
}

/// 格式化 HTTP 错误：状态码 + 网关返回的响应体（截断，避免撑爆 UI）。
fn http_status_error(status: u16, body: &str) -> String {
    let detail = body.trim();
    let hint = match status {
        401 | 403 => "；鉴权失败（请检查 API Key 是否正确、是否有权限）",
        404 => "；资源不存在（通常是模型名或 Base URL 路径不对）",
        429 => "；请求过于频繁或余额不足",
        _ => "",
    };
    if detail.is_empty() {
        format!("HTTP 状态码 {status}{hint}")
    } else {
        format!("HTTP 状态码 {status}{hint}: {}", truncate_body(detail))
    }
}

/// 截断响应体，保留可诊断的前半部分
fn truncate_body(text: &str) -> String {
    const MAX: usize = 500;
    if text.chars().count() <= MAX {
        text.to_string()
    } else {
        format!("{}…", text.chars().take(MAX).collect::<String>())
    }
}

/// 格式化 curl 失败错误，附带常见退出码诊断提示。
///
/// `code` 为 curl 进程的退出码（`ExitStatus::code()`，进程被信号终止时为 `None`）。
fn curl_error(code: Option<i32>, stderr: &[u8]) -> String {
    let detail = String::from_utf8_lossy(stderr).trim().to_string();
    let hint = match code {
        Some(35) => "；SSL 连接错误（已禁用证书吊销检查，若仍失败请检查网络 / 代理 / Base URL）",
        Some(6) => "；DNS 解析失败（请检查网络或 Base URL）",
        Some(7) => "；连接被拒绝（请检查 Base URL 与端口）",
        Some(60) => "；证书验证失败（自签名 / MITM / 过期证书）",
        _ => "",
    };
    let code_str = match code {
        Some(c) => c.to_string(),
        None => "unknown".to_string(),
    };
    if detail.is_empty() {
        format!("curl 退出码 {code_str}{hint}")
    } else {
        format!("curl 退出码 {code_str}: {detail}{hint}")
    }
}

/// Provider 错误
#[derive(Debug, Clone)]
pub enum ProviderError {
    /// 缺少 API Key（OpenAI 后端）
    MissingApiKey,
    /// 未配置 Base URL（供应商预设没有默认端点时需用户填写）
    MissingBaseUrl,
    /// 无法启动子进程（curl / ollama 未安装）
    Spawn(String),
    /// HTTP / 退出码错误
    Http(String),
    /// 响应解析失败
    Parse(String),
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProviderError::MissingApiKey => {
                write!(
                    f,
                    "未找到 API Key（已依次检查配置、供应商环境变量、QSSH_OPENAI_API_KEY、OPENCODE_API_KEY 与 opencode auth.json）"
                )
            }
            ProviderError::MissingBaseUrl => {
                write!(
                    f,
                    "未配置 Base URL（该 Provider 没有默认端点，请在设置中填写）"
                )
            }
            ProviderError::Spawn(msg) => write!(f, "无法启动子进程: {msg}"),
            ProviderError::Http(msg) => write!(f, "HTTP 错误: {msg}"),
            ProviderError::Parse(msg) => write!(f, "解析失败: {msg}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 串行化会读写进程级环境变量的测试（并行执行会互相污染环境变量导致偶发失败）
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn build_reply_plain_text() {
        let reply = build_reply("服务器状态正常。");
        assert_eq!(reply.text, "服务器状态正常。");
        assert!(reply.tool_call.is_none());
    }

    #[test]
    fn build_reply_extracts_tool_call() {
        let reply = build_reply("我来查看一下。\ntool:server.status");
        assert!(reply.tool_call.is_some());
        let call = reply.tool_call.unwrap();
        assert_eq!(call.tool.name(), "server.status");
        // 工具调用行被移除
        assert_eq!(reply.text, "我来查看一下。");
    }

    #[test]
    fn provider_kind_parsing() {
        assert_eq!(ProviderKind::from_str("openai"), Some(ProviderKind::OpenAI));
        assert_eq!(ProviderKind::from_str("OLLAMA"), Some(ProviderKind::Ollama));
        assert_eq!(ProviderKind::from_str("local"), Some(ProviderKind::Ollama));
        assert_eq!(
            ProviderKind::from_str("opencode"),
            Some(ProviderKind::OpenCodeGo)
        );
        assert_eq!(
            ProviderKind::from_str("opencode-go"),
            Some(ProviderKind::OpenCodeGo)
        );
        // 新增供应商（OpenAI 兼容传输）
        for id in [
            "deepseek",
            "gemini",
            "google",
            "doubao",
            "volcengine",
            "commandcode",
            "custom",
            "openai-compatible",
        ] {
            assert_eq!(
                ProviderKind::from_str(id),
                Some(ProviderKind::OpenAI),
                "{id} 应为 OpenAI 兼容传输"
            );
        }
        assert_eq!(ProviderKind::from_str("bogus"), None);
    }

    /// 预设表自洽：id 唯一、可归一化，且端点来自 models.dev 注册表
    #[test]
    fn provider_presets_are_self_consistent() {
        let mut ids: Vec<&str> = PROVIDER_PRESETS.iter().map(|p| p.id).collect();
        let total = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), total, "预设 id 重复: {ids:?}");
        for preset in PROVIDER_PRESETS {
            assert_eq!(canonical_provider_id(preset.id), Some(preset.id));
            assert!(!preset.label.is_empty());
        }

        assert_eq!(
            provider_preset("deepseek").unwrap().base_url,
            "https://api.deepseek.com"
        );
        assert_eq!(
            provider_preset("doubao").unwrap().base_url,
            "https://ark.cn-beijing.volces.com/api/v3"
        );
        assert!(provider_preset("gemini")
            .unwrap()
            .base_url
            .contains("generativelanguage.googleapis.com"));
        assert!(provider_preset("openai")
            .unwrap()
            .base_url
            .starts_with("https://api.openai.com"));
        // Command Code 未公开 OpenAI 兼容端点：留空，由用户填写网关
        assert!(provider_preset("commandcode").unwrap().base_url.is_empty());
        assert_eq!(
            provider_preset("commandcode").unwrap().api_key_envs,
            ["COMMANDCODE_API_KEY"].as_slice()
        );
    }

    /// 别名归一化到预设 id
    #[test]
    fn canonical_provider_id_maps_aliases() {
        assert_eq!(canonical_provider_id("google"), Some("gemini"));
        assert_eq!(canonical_provider_id("volcengine"), Some("doubao"));
        assert_eq!(canonical_provider_id("ARK"), Some("doubao"));
        assert_eq!(canonical_provider_id("openai_compatible"), Some("custom"));
        assert_eq!(canonical_provider_id("command-code"), Some("commandcode"));
        assert_eq!(canonical_provider_id(" DeepSeek "), Some("deepseek"));
        assert_eq!(canonical_provider_id("bogus"), None);
    }

    /// 按供应商声明的环境变量解析 API Key（如 DEEPSEEK_API_KEY）
    #[test]
    fn resolve_api_key_uses_provider_env_var() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            std::env::remove_var("QSSH_OPENAI_API_KEY");
            std::env::remove_var("OPENCODE_API_KEY");
            std::env::set_var("DEEPSEEK_API_KEY", "sk-deepseek-test");
        }
        let config = ProviderConfig {
            api_key_envs: &["DEEPSEEK_API_KEY"],
            ..ProviderConfig::default()
        };
        let key = resolve_api_key(&config).expect("应读取供应商环境变量");
        assert_eq!(key, "sk-deepseek-test");
        unsafe {
            std::env::remove_var("DEEPSEEK_API_KEY");
        }
    }

    /// 未配置 Base URL 时给出明确错误（不启动 curl）
    #[test]
    fn missing_base_url_reports_clear_error() {
        let config = ProviderConfig {
            api_key: Some("sk-test".to_string()),
            base_url: String::new(),
            ..ProviderConfig::default()
        };
        assert!(matches!(
            chat(&config, &[], ""),
            Err(ProviderError::MissingBaseUrl)
        ));
        assert!(matches!(
            list_models(&config),
            Err(ProviderError::MissingBaseUrl)
        ));
    }

    #[test]
    fn opencode_go_defaults() {
        assert_eq!(OPENCODE_GO_BASE_URL, "https://opencode.ai/zen/go/v1");
        assert_eq!(ProviderKind::OpenCodeGo.as_str(), "opencode");
    }

    #[test]
    fn resolve_api_key_uses_explicit_first() {
        // 以下三个测试都读写进程级环境变量，串行化避免并行执行互相污染
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let config = ProviderConfig {
            kind: ProviderKind::OpenAI,
            base_url: "https://example.com/v1".to_string(),
            model: "test".to_string(),
            timeout_secs: 10,
            api_key: Some("sk-explicit".to_string()),
            api_key_envs: &[],
        };
        unsafe {
            std::env::set_var("QSSH_OPENAI_API_KEY", "sk-env");
        }
        let key = resolve_api_key(&config).expect("explicit key should win");
        assert_eq!(key, "sk-explicit");
        unsafe {
            std::env::remove_var("QSSH_OPENAI_API_KEY");
        }
    }

    #[test]
    fn resolve_api_key_uses_env_fallback() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            std::env::remove_var("QSSH_OPENAI_API_KEY");
            std::env::set_var("OPENCODE_API_KEY", "sk-env-test");
        }
        let config = ProviderConfig {
            api_key: None,
            ..ProviderConfig::default()
        };
        let key = resolve_api_key(&config).expect("env key should be found");
        assert_eq!(key, "sk-env-test");
        unsafe {
            std::env::remove_var("OPENCODE_API_KEY");
        }
    }

    #[test]
    fn resolve_api_key_missing_returns_error() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            std::env::remove_var("QSSH_OPENAI_API_KEY");
            std::env::remove_var("OPENCODE_API_KEY");
        }
        let config = ProviderConfig {
            api_key: None,
            kind: ProviderKind::OpenAI,
            ..ProviderConfig::default()
        };
        assert!(matches!(
            resolve_api_key(&config),
            Err(ProviderError::MissingApiKey)
        ));
    }

    #[test]
    fn curl_https_args_includes_no_revoke_and_show_errors() {
        let args = curl_https_args(30);
        assert!(args.iter().any(|a| a == "-sS"));
        assert!(args.iter().any(|a| a == "--ssl-no-revoke"));
        assert!(args.iter().any(|a| a == "30"));
        // 不能用 -f：它会吞掉 4xx/5xx 的响应体，只剩 curl 22
        assert!(!args.iter().any(|a| a == "-f"), "不应使用 -f");
    }

    #[test]
    fn http_status_error_includes_body_and_hint() {
        let msg = http_status_error(404, r#"{"error":{"message":"model not found"}}"#);
        assert!(msg.contains("404"), "{msg}");
        assert!(msg.contains("model not found"), "{msg}");
        assert!(msg.contains("模型名"), "{msg}");
    }

    #[test]
    fn http_status_error_handles_empty_body() {
        let msg = http_status_error(401, "  ");
        assert!(msg.contains("401"), "{msg}");
        assert!(msg.contains("API Key"), "{msg}");
    }

    #[test]
    fn http_status_error_truncates_long_body() {
        let body = "x".repeat(2000);
        let msg = http_status_error(500, &body);
        assert!(msg.chars().count() < 700, "响应体应被截断");
        assert!(msg.ends_with('…'), "{msg}");
    }

    #[test]
    fn openai_payload_reads_standard_shape() {
        let parsed = json!({
            "choices": [{ "message": { "content": "OK" } }]
        });
        let payload = openai_payload(&parsed).expect("标准格式应被识别");
        assert_eq!(payload["choices"][0]["message"]["content"], "OK");
    }

    /// sub2api 系网关把标准响应包在 `{"data": …, "success": true}` 里
    #[test]
    fn openai_payload_reads_wrapped_data_shape() {
        let parsed = json!({
            "success": true,
            "data": { "choices": [{ "message": { "content": "OK" } }] }
        });
        let payload = openai_payload(&parsed).expect("包装格式应被识别");
        assert_eq!(payload["choices"][0]["message"]["content"], "OK");
    }

    #[test]
    fn openai_payload_rejects_unknown_shape() {
        let parsed = json!({ "error": { "message": "nope" } });
        assert!(openai_payload(&parsed).is_none());
    }

    #[test]
    fn missing_content_error_includes_diagnostics() {
        let choice = json!({
            "finish_reason": "tool_calls",
            "message": {
                "content": null,
                "tool_calls": [{"function": {"name": "bash"}}]
            }
        });
        let err = missing_content_error(&choice);
        assert!(err.contains("tool_calls: true"));
        assert!(err.contains("finish_reason: tool_calls"));
    }

    #[test]
    fn curl_error_formats_ssl_code_35() {
        let msg = curl_error(Some(35), b"schannel: failed to verify revocation");
        assert!(msg.contains("35"));
        assert!(msg.contains("schannel: failed to verify revocation"));
        assert!(msg.contains("SSL"));
    }

    #[test]
    fn curl_error_empty_detail_still_has_hint() {
        let msg = curl_error(Some(35), b"");
        assert!(msg.contains("35"));
        assert!(msg.contains("SSL"));
    }

    #[test]
    fn list_models_parses_openai_data() {
        let text = r#"{"object":"list","data":[{"id":"deepseek-chat"},{"id":"deepseek-reasoner"},{"id":"deepseek-chat"}]}"#;
        let parsed: serde_json::Value = serde_json::from_str(text).unwrap();
        let mut models = Vec::new();
        if let Some(arr) = parsed["data"].as_array() {
            for item in arr {
                if let Some(id) = item["id"].as_str() {
                    models.push(id.to_string());
                }
            }
        }
        models.sort();
        models.dedup();
        assert_eq!(models, vec!["deepseek-chat", "deepseek-reasoner"]);
    }

    #[test]
    fn list_models_parses_ollama_tags() {
        let text = r#"{"models":[{"name":"qwen2.5:7b"},{"name":"llama3:latest"}]}"#;
        let parsed: serde_json::Value = serde_json::from_str(text).unwrap();
        let mut models = Vec::new();
        if let Some(arr) = parsed["models"].as_array() {
            for item in arr {
                if let Some(name) = item["name"].as_str() {
                    models.push(name.to_string());
                }
            }
        }
        models.sort();
        models.dedup();
        assert_eq!(models, vec!["llama3:latest", "qwen2.5:7b"]);
    }

    #[test]
    fn read_opencode_auth_key_parses_json() {
        use std::io::Write;
        let tmp = std::env::temp_dir().join(format!("qssh-auth-test-{}", std::process::id()));
        std::fs::create_dir_all(tmp.join("opencode")).unwrap();
        let auth = tmp.join("opencode").join("auth.json");
        let mut f = std::fs::File::create(&auth).unwrap();
        write!(
            f,
            r#"{{"opencode-go": {{"type": "api", "key": "sk-auth-123"}}}}"#
        )
        .unwrap();
        let content = std::fs::read_to_string(&auth).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&content).unwrap();
        let key = parsed["opencode-go"]["key"].as_str().unwrap();
        assert_eq!(key, "sk-auth-123");
        // 清理
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
