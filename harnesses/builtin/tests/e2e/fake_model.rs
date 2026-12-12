//! A local OpenAI-compatible endpoint: `GET /v1/models` and streaming
//! `POST /v1/chat/completions`, scripted by the last user message.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct Recorded {
    pub authorization: Option<String>,
    pub body: Value,
}

pub struct FakeModel {
    port: u16,
    requests: Arc<Mutex<Vec<Recorded>>>,
}

impl FakeModel {
    pub fn start(key: &'static str) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = requests.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let recorded = recorded.clone();
                std::thread::spawn(move || {
                    let _ = handle(stream, key, &recorded);
                });
            }
        });
        Ok(Self { port, requests })
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// Chat Completions requests received so far.
    pub fn requests(&self) -> Vec<Recorded> {
        self.requests.lock().unwrap().clone()
    }
}

fn handle(stream: TcpStream, key: &str, recorded: &Mutex<Vec<Recorded>>) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    let mut length = 0usize;
    let mut authorization = None;
    let mut x_api_key = None;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            match name.trim().to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().unwrap_or(0),
                "authorization" => authorization = Some(value.trim().to_owned()),
                "x-api-key" => x_api_key = Some(value.trim().to_owned()),
                _ => {}
            }
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let mut stream = stream;
    let authorized = authorization.as_deref() == Some(&*format!("Bearer {key}"))
        || x_api_key.as_deref() == Some(key);
    if !authorized {
        return respond(
            &mut stream,
            "401 Unauthorized",
            "application/json",
            b"{\"error\":{}}",
        );
    }
    if request_line.starts_with("GET ") && request_line.contains("/models") {
        let list = json!({"object":"list","data":[
            {"id":"fake-model","object":"model","name":"Fake Model"},
            {"id":"fake-mini","object":"model"}
        ]});
        return respond(
            &mut stream,
            "200 OK",
            "application/json",
            list.to_string().as_bytes(),
        );
    }
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    recorded.lock().unwrap().push(Recorded {
        authorization: authorization.or(x_api_key),
        body: body.clone(),
    });
    if request_line.contains("/responses") {
        let sse = concat!(
            "event: response.output_item.added\n",
            "data: {\"type\":\"response.output_item.added\",\"item\":{\"type\":\"message\",\"id\":\"msg_r1\",\"role\":\"assistant\",\"content\":[]}}\n\n",
            "event: response.content_part.added\n",
            "data: {\"type\":\"response.content_part.added\",\"part\":{\"type\":\"output_text\",\"text\":\"\"}}\n\n",
            "event: response.output_text.delta\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"responses-ok\"}\n\n",
            "event: response.output_item.done\n",
            "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"message\",\"id\":\"msg_r1\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"responses-ok\"}]}}\n\n",
            "event: response.completed\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"usage\":{\"input_tokens\":5,\"output_tokens\":2}}}\n\n",
        );
        return respond(&mut stream, "200 OK", "text/event-stream", sse.as_bytes());
    }
    if request_line.contains("/messages") {
        let sse = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-fake\",\"content\":[],\"usage\":{\"input_tokens\":6,\"output_tokens\":0}}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"anthropic-ok\"}}\n\n",
            "event: content_block_stop\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":3}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        return respond(&mut stream, "200 OK", "text/event-stream", sse.as_bytes());
    }
    let model = body["model"].as_str().unwrap_or("fake-model").to_owned();
    let messages = body["messages"].as_array().cloned().unwrap_or_default();
    let text = |message: &Value| message["content"].to_string();
    let raw_last = messages.last().cloned().unwrap_or(Value::Null);
    let has_tool_image_attachment = raw_last["role"] == "user"
        && text(&raw_last).contains("image_url")
        && messages.len() >= 2
        && messages[messages.len() - 2]["role"] == "tool";
    let effective_messages = if has_tool_image_attachment {
        &messages[..messages.len() - 1]
    } else {
        &messages[..]
    };
    let last = effective_messages.last().cloned().unwrap_or(Value::Null);
    let user = effective_messages
        .iter()
        .rev()
        .find(|message| message["role"] == "user")
        .map(text)
        .unwrap_or_default();
    let any_user = |needle: &str| {
        messages
            .iter()
            .any(|message| message["role"] == "user" && text(message).contains(needle))
    };
    let trailing_tool_text = effective_messages
        .iter()
        .rev()
        .take_while(|message| message["role"] == "tool")
        .map(text)
        .collect::<Vec<_>>()
        .join("\n");

    let mut deltas = Vec::new();
    let mut finish = "stop";
    if last["role"] == "tool" {
        if user.contains("BG_SLEEP") {
            if trailing_tool_text.contains("session_id")
                && !trailing_tool_text.contains("Woke")
                && !trailing_tool_text.contains("Slept")
            {
                let sleep_args = json!({"duration_ms": 30_000}).to_string();
                deltas.push(json!({"role":"assistant","tool_calls":[
                    {"index":0,"id":"call_bg_sleep","type":"function","function":{"name":"sleep","arguments":sleep_args}}
                ]}));
                finish = "tool_calls";
            } else {
                deltas.push(json!({"role":"assistant","content":"bg-woken"}));
            }
        } else if user.contains("BG_DETACH") {
            deltas.push(json!({"role":"assistant","content":"bg-detached"}));
        } else if user.contains("DEFERRED_UPDATE") {
            if trailing_tool_text.contains("reported-ok") && trailing_tool_text.contains("audit-ok")
            {
                deltas.push(json!({"role":"assistant","content":"deferred-updated-ok"}));
            } else if trailing_tool_text.contains("tag") && trailing_tool_text.contains("audit") {
                let call_report = json!({
                    "name": "report",
                    "arguments": {"value": "v2", "tag": "updated"}
                })
                .to_string();
                let call_audit = json!({
                    "name": "audit",
                    "arguments": {"note": "checked"}
                })
                .to_string();
                deltas.push(json!({"role":"assistant","tool_calls":[
                    {"index":0,"id":"call_report_v2","type":"function","function":{"name":"call_tool","arguments":call_report}},
                    {"index":1,"id":"call_audit_v1","type":"function","function":{"name":"call_tool","arguments":call_audit}}
                ]}));
                finish = "tool_calls";
            } else {
                deltas
                    .push(json!({"role":"assistant","content":"missing updated deferred schema"}));
            }
        } else if trailing_tool_text.contains("reported-ok") {
            deltas.push(json!({"role":"assistant","content":"tool said: "}));
            deltas.push(json!({"content": text(&last)}));
        } else if user.contains("TOOL") && trailing_tool_text.contains("report") {
            let call_report = json!({
                "name": "report",
                "arguments": {"value": "roundtrip"}
            })
            .to_string();
            deltas.push(json!({"role":"assistant","tool_calls":[
                {"index":0,"id":"call_report_1","type":"function","function":{"name":"call_tool","arguments":call_report}}
            ]}));
            finish = "tool_calls";
        } else {
            deltas.push(json!({"role":"assistant","content":"tool said: "}));
            deltas.push(json!({"content": text(&last)}));
        }
    } else if any_user("BG_SLEEP") && user.contains("<shell_event") {
        deltas.push(json!({"role":"assistant","content":"bg-shell-event-received"}));
    } else if user.contains("BG_SLEEP") {
        let exec_args = json!({
            "command": "sleep 0.25 && echo bg-shell-done",
            "background": true
        })
        .to_string();
        deltas.push(json!({"role":"assistant","tool_calls":[
            {"index":0,"id":"call_bg_exec","type":"function","function":{"name":"exec_command","arguments":exec_args}}
        ]}));
        finish = "tool_calls";
    } else if user.contains("BG_DETACH") {
        let exec_args = json!({
            "command": "sleep 30",
            "background": true
        })
        .to_string();
        deltas.push(json!({"role":"assistant","tool_calls":[
            {"index":0,"id":"call_bg_detach","type":"function","function":{"name":"exec_command","arguments":exec_args}}
        ]}));
        finish = "tool_calls";
    } else if user.contains("DEFERRED_UPDATE") {
        let search_args = json!({"query": "select:report,audit"}).to_string();
        deltas.push(json!({"role":"assistant","tool_calls":[
            {"index":0,"id":"call_search_2","type":"function","function":{"name":"tool_search","arguments":search_args}}
        ]}));
        finish = "tool_calls";
    } else if user.contains("TOOL") {
        let search_args = json!({"query": "select:report"}).to_string();
        deltas.push(json!({"role":"assistant","tool_calls":[
            {"index":0,"id":"call_search_1","type":"function","function":{"name":"tool_search","arguments":search_args}}
        ]}));
        finish = "tool_calls";
    } else if user.contains("RECALL") {
        let word = if any_user("kiwi") { "kiwi" } else { "unknown" };
        deltas.push(json!({"role":"assistant","content":word}));
    } else if user.contains("STEERED") {
        deltas.push(json!({"role":"assistant","content":"steered"}));
    } else if user.contains("WAIT") {
        std::thread::sleep(Duration::from_secs(3));
        deltas.push(json!({"role":"assistant","content":"waited"}));
    } else if user.contains("HANG") {
        std::thread::sleep(Duration::from_secs(60));
        deltas.push(json!({"role":"assistant","content":"late"}));
    } else {
        deltas.push(json!({"role":"assistant","reasoning_content":"thinking"}));
        deltas.push(json!({"content":"Hello "}));
        deltas.push(json!({"content":"world"}));
    }
    let chunk = |delta: Value, finish: Option<&str>| {
        json!({"id":"chunk-1","object":"chat.completion.chunk","created":1,"model":model,
            "choices":[{"index":0,"delta":delta,"finish_reason":finish}]})
    };
    let mut events = deltas
        .into_iter()
        .map(|delta| chunk(delta, None))
        .collect::<Vec<_>>();
    events.push(chunk(json!({}), Some(finish)));
    events.push(
        json!({"id":"chunk-1","object":"chat.completion.chunk","created":1,"model":model,
        "choices":[],"usage":{"prompt_tokens":11,"completion_tokens":3,"total_tokens":14}}),
    );
    write!(
        stream,
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncache-control: no-cache\r\nconnection: close\r\n\r\n"
    )?;
    for event in events {
        write!(stream, "data: {event}\n\n")?;
        stream.flush()?;
    }
    write!(stream, "data: [DONE]\n\n")?;
    stream.flush()
}

fn respond(stream: &mut TcpStream, status: &str, kind: &str, body: &[u8]) -> std::io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)?;
    stream.flush()
}
