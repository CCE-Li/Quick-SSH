//! 极简 HTTP 服务器 + WebUI 路由（零新增依赖）
//!
//! `qssh web` 提供本地配置页：查看 / 修改设置，并一键测试
//! Provider 连接是否成功（复用 [`crate::agent::provider::chat`]）。
//!
//! 设置页由 Schema 驱动（见 [`super::schema`]）：`GET /api/settings` 下发分组与
//! 字段元数据 + 当前值，前端通用渲染；`POST /api/settings` 保存某分组字段。
//! 新增可设置项时前端无需改动，只需在 schema 里加字段描述与读写映射。

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Instant;

use serde_json::{json, Value};

use crate::agent::config::load_agent_config;
use crate::agent::permissions::Approval;
use crate::agent::provider::{chat, list_models, ChatMessage, ProviderKind};
use crate::agent::tools::ALL_TOOLS;

use super::schema::SettingsCatalog;
use super::WEBUI_VERSION;

/// 内嵌前端页面（src/web/index.html）
const HTML: &str = include_str!("index.html");

// ── 服务入口 ──────────────────────────────────────────────

/// 启动 WebUI 服务（阻塞）
pub fn serve(port: u16) -> anyhow::Result<()> {
    let addr = format!("127.0.0.1:{port}");
    let listener = TcpListener::bind(&addr)?;
    println!("🌐 Quick-SSH WebUI 已启动：http://{addr}");
    println!("   按 Ctrl+C 停止服务");
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                std::thread::spawn(|| handle_connection(stream));
            }
            Err(e) => eprintln!("连接错误: {e}"),
        }
    }
    Ok(())
}

// ── HTTP 请求解析 ─────────────────────────────────────────

struct Request {
    method: String,
    path: String,
    body: Vec<u8>,
}

fn read_request(reader: &mut impl BufRead) -> std::io::Result<Request> {
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let raw_path = parts.next().unwrap_or("/").to_string();
    // 丢弃 query string
    let path = raw_path.split('?').next().unwrap_or("/").to_string();

    let mut content_length = 0usize;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            break;
        }
        if let Some(value) = trimmed.to_ascii_lowercase().strip_prefix("content-length:") {
            content_length = value.trim().parse().unwrap_or(0);
        }
    }

    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body)?;
    }
    Ok(Request { method, path, body })
}

// ── 响应辅助 ──────────────────────────────────────────────

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        500 => "Internal Server Error",
        _ => "OK",
    }
}

fn write_simple(w: &mut TcpStream, status: u16, ctype: &str, body: &str) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\nAccess-Control-Allow-Origin: *\r\n\r\n",
        reason_phrase(status),
        body.len()
    );
    w.write_all(head.as_bytes())?;
    w.write_all(body.as_bytes())?;
    w.flush()
}

fn write_json(w: &mut TcpStream, status: u16, value: &Value) -> std::io::Result<()> {
    let body = value.to_string();
    write_simple(w, status, "application/json; charset=utf-8", &body)
}

// ── 连接处理与路由 ────────────────────────────────────────

fn handle_connection(stream: TcpStream) {
    let mut writer = match stream.try_clone() {
        Ok(w) => w,
        Err(_) => return,
    };
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(30)));
    let mut reader = BufReader::new(stream);

    let req = match read_request(&mut reader) {
        Ok(r) => r,
        Err(_) => {
            let _ = write_simple(&mut writer, 400, "text/plain", "Bad Request");
            return;
        }
    };

    let (method, path) = (req.method.as_str(), req.path.as_str());
    match (method, path) {
        ("GET", "/") => {
            let _ = write_simple(&mut writer, 200, "text/html; charset=utf-8", HTML);
        }
        ("GET", "/api/status") => handle_status(&mut writer),
        ("GET", "/api/settings") => handle_settings_get(&mut writer),
        ("POST", "/api/settings") => handle_settings_post(&mut writer, &req),
        ("GET", "/api/tools") => handle_tools(&mut writer),
        ("POST", "/api/test") => handle_test(&mut writer, &req),
        _ => {
            let _ = write_simple(&mut writer, 404, "text/plain", "Not Found");
        }
    }
}

// ── API Handlers ──────────────────────────────────────────

/// GET /api/status — 运行状态（provider / 权限 / key 提示）
fn handle_status(w: &mut TcpStream) {
    let config = load_agent_config();
    let kind = ProviderKind::from_str(&config.provider).unwrap_or_default();
    let (provider_label, key_hint) = match kind {
        ProviderKind::OpenAI => (
            "OpenAI Compatible",
            "可在下方直接填写 API Key；留空则读取 QSSH_OPENAI_API_KEY / OPENCODE_API_KEY",
        ),
        ProviderKind::OpenCodeGo => (
            "opencode-go",
            "复用 ~/.local/share/opencode/auth.json（opencode-go），也可直接填写",
        ),
        ProviderKind::Ollama => ("Ollama", "本地 ollama CLI（无需 key）"),
    };
    let _ = write_json(
        w,
        200,
        &json!({
            "version": WEBUI_VERSION,
            "provider": kind.as_str(),
            "provider_label": provider_label,
            "base_url": config.base_url,
            "model": config.model,
            "permission": config.permission,
            "permission_label": config.permission_level().label(),
            "timeout_secs": config.timeout_secs,
            "api_key": config.api_key,
            "key_hint": key_hint,
        }),
    );
}

/// GET /api/settings — 所有设置分组（元数据 + 当前值），前端通用渲染
fn handle_settings_get(w: &mut TcpStream) {
    let _ = write_json(w, 200, &SettingsCatalog::load_all());
}

/// POST /api/settings — 保存某个分组的字段更新
///
/// 请求体：`{ "group": "<id>", "values": { "field": value, ... } }`
fn handle_settings_post(w: &mut TcpStream, req: &Request) {
    let body: Value = match serde_json::from_slice(&req.body) {
        Ok(v) => v,
        Err(e) => {
            let _ = write_json(w, 400, &json!({ "error": format!("请求格式错误: {e}") }));
            return;
        }
    };
    let Some(group) = body["group"].as_str() else {
        let _ = write_json(w, 400, &json!({ "error": "缺少 group 字段" }));
        return;
    };
    let values = body.get("values").cloned().unwrap_or(Value::Null);
    match SettingsCatalog::apply(group, &values) {
        Ok(()) => {
            let _ = write_json(w, 200, &json!({ "ok": true }));
        }
        Err(e) => {
            let _ = write_json(w, 400, &json!({ "error": e }));
        }
    }
}

/// GET /api/tools — Agent 可用工具清单（名称 / 描述 / 危险等级 / 当前权限下的决策）
fn handle_tools(w: &mut TcpStream) {
    let config = load_agent_config();
    let permission = config.permission_level();
    let tools: Vec<Value> = ALL_TOOLS
        .iter()
        .map(|&id| {
            let danger = id.danger();
            let decision = permission.decide(danger);
            let approval_label = match decision {
                Approval::Allowed => "直接执行",
                Approval::NeedsApproval => "需确认",
                Approval::Denied => "已拒绝",
            };
            json!({
                "name": id.name(),
                "description": id.description(),
                "danger": danger.label(),
                "danger_key": format!("{:?}", danger),
                "read_only": danger.is_read(),
                "approval": approval_label,
            })
        })
        .collect();
    let _ = write_json(
        w,
        200,
        &json!({
            "permission": permission.label(),
            "tools": tools,
        }),
    );
}

/// POST /api/test — 用（表单）配置向 Provider 发最小请求，验证连接
fn handle_test(w: &mut TcpStream, req: &Request) {
    let mut config = load_agent_config();
    let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
    if let Some(v) = body["provider"].as_str() {
        // 归一化：别名（google / volcengine / openai-compatible …）按预设 id 处理
        if let Some(id) = crate::agent::provider::canonical_provider_id(v) {
            config.provider = id.to_string();
        }
    }
    if let Some(v) = body["base_url"].as_str() {
        config.base_url = v.to_string();
    }
    if let Some(v) = body["model"].as_str() {
        config.model = v.to_string();
    }
    if let Some(v) = body["timeout_secs"].as_u64() {
        config.timeout_secs = v.clamp(5, 60);
    }
    if let Some(v) = body["api_key"].as_str() {
        config.api_key = v.trim().to_string();
    }
    let provider_config = config.to_provider_config();
    let ping = ChatMessage {
        role: "user".to_string(),
        content: "回复 OK 即可，不要调用任何工具。".to_string(),
    };
    let start = Instant::now();
    match chat(&provider_config, &[ping], "") {
        Ok(reply) => {
            let elapsed_ms = start.elapsed().as_millis();
            // 连接成功后自动拉取模型列表（失败不影响主结果，但要告知原因）
            let (models, models_error) = match list_models(&provider_config) {
                Ok(models) => (models, None),
                Err(e) => (Vec::new(), Some(e.to_string())),
            };
            let _ = write_json(
                w,
                200,
                &json!({
                    "ok": true,
                    "elapsed_ms": elapsed_ms,
                    "reply": truncate(&reply.text, 200),
                    "models": models,
                    "models_error": models_error,
                }),
            );
        }
        Err(e) => {
            let _ = write_json(w, 200, &json!({ "ok": false, "error": e.to_string() }));
        }
    }
}

/// 截断长文本（测试结果展示用）
fn truncate(text: &str, max: usize) -> String {
    let mut s = text.trim().to_string();
    if s.chars().count() > max {
        s = s.chars().take(max).collect::<String>();
        s.push('…');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::config::AgentConfig;
    use crate::agent::permissions::PermissionLevel;

    #[test]
    fn reason_phrase_mapping() {
        assert_eq!(reason_phrase(200), "OK");
        assert_eq!(reason_phrase(400), "Bad Request");
        assert_eq!(reason_phrase(404), "Not Found");
        assert_eq!(reason_phrase(500), "Internal Server Error");
        assert_eq!(reason_phrase(299), "OK");
    }

    #[test]
    fn request_parse_drops_query() {
        let raw = "GET /api/status?x=1 HTTP/1.1\r\nHost: localhost\r\n\r\n";
        let mut reader = BufReader::new(raw.as_bytes());
        let req = read_request(&mut reader).expect("parse ok");
        assert_eq!(req.method, "GET");
        assert_eq!(req.path, "/api/status");
        assert!(req.body.is_empty());
    }

    #[test]
    fn request_parse_reads_body() {
        let raw = "POST /api/config HTTP/1.1\r\nContent-Type: application/json\r\nContent-Length: 15\r\n\r\n{\"a\":\"b\",\"c\":1}";
        let mut reader = BufReader::new(raw.as_bytes());
        let req = read_request(&mut reader).expect("parse ok");
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, "/api/config");
        let parsed: Value = serde_json::from_slice(&req.body).expect("json ok");
        assert_eq!(parsed["a"], "b");
        assert_eq!(parsed["c"], 1);
    }

    #[test]
    fn truncate_short_text_unchanged() {
        assert_eq!(truncate("hello", 10), "hello");
    }

    #[test]
    fn truncate_long_text_marks() {
        let s = truncate("你好世界，这是一个比较长的回复内容", 5);
        assert!(s.ends_with('…'));
    }

    #[test]
    fn tools_endpoint_lists_registry_with_decisions() {
        // 使用固定权限（执行前确认），不依赖真实 agent.json，保证测试可复现
        let config = AgentConfig {
            permission: PermissionLevel::AskBeforeExecute.as_str().to_string(),
            ..AgentConfig::default()
        };
        let permission = config.permission_level();
        let tools: Vec<Value> = ALL_TOOLS
            .iter()
            .map(|&id| {
                let danger = id.danger();
                let decision = permission.decide(danger);
                let approval_label = match decision {
                    Approval::Allowed => "直接执行",
                    Approval::NeedsApproval => "需确认",
                    Approval::Denied => "已拒绝",
                };
                json!({
                    "name": id.name(),
                    "danger": danger.label(),
                    "read_only": danger.is_read(),
                    "approval": approval_label,
                })
            })
            .collect();
        assert!(tools.len() >= 17, "工具清单应包含全部工具");
        let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
        assert!(names.contains(&"shell.run"));
        assert!(names.contains(&"files.mkdir"));
        assert!(names.contains(&"server.status"));
        // 默认权限（执行前确认）下：只读工具直接执行，shell.run 需确认
        let shell = tools.iter().find(|t| t["name"] == "shell.run").unwrap();
        assert_eq!(shell["approval"], "需确认");
        let status = tools.iter().find(|t| t["name"] == "server.status").unwrap();
        assert_eq!(status["approval"], "直接执行");
    }
}
