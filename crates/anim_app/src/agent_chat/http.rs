use super::*;
use anim_core::tools::{definition, discovery};
use reqwest::{Client, StatusCode, Url};
use tokio::time::sleep;

fn endpoint(req: &Request, mock: bool) -> Option<Url> {
    if req.provider == Provider::Gemini
        && (req.model.contains(['/', '\\', '?', '#']) || req.model == "." || req.model == "..")
    {
        return None;
    }
    if !mock
        && matches!(req.provider, Provider::Gemini | Provider::Anthropic)
        && req.base != req.provider.base()
    {
        return None;
    }
    let mut url = Url::parse(&req.base).ok()?;
    if url.query().is_some()
        || url.fragment().is_some()
        || url.password().is_some()
        || !url.username().is_empty()
    {
        return None;
    }
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if req.provider == Provider::Local && !local {
        return None;
    }
    if url.scheme() != "https"
        && !(local && url.scheme() == "http" && (mock || req.provider == Provider::Local))
    {
        return None;
    }
    if url.host_str() == Some("localhost") {
        url.set_host(Some("127.0.0.1")).ok()?
    }
    let mut parts = url.path_segments_mut().ok()?;
    parts.pop_if_empty();
    match req.provider {
        Provider::Gemini => {
            parts
                .push("models")
                .push(&format!("{}:generateContent", req.model));
        }
        Provider::Anthropic => {
            parts.push("messages");
        }
        _ => {
            parts.push("chat").push("completions");
        }
    }
    drop(parts);
    Some(url)
}
const SCHEMA_BUDGET: usize = 24 * 1024;
const PINNED: [&str; 3] = ["get_scene_info", "get_bone_pose", "get_production_status"];
fn declarations(provider: Provider, names: &[String]) -> Value {
    let find = discovery();
    let entries = std::iter::once(&find).chain(names.iter().filter_map(|n| definition(n)));
    let defs: Vec<_> = entries
        .map(|t| {
            let mut item = json!({"name":t["name"],"description":t["description"]});
            match provider {
                Provider::Gemini => {
                    item["parametersJsonSchema"] = t["inputSchema"].clone();
                    item
                }
                Provider::Anthropic => {
                    item["input_schema"] = t["inputSchema"].clone();
                    item
                }
                _ => {
                    item["parameters"] = t["inputSchema"].clone();
                    json!({"type":"function","function":item})
                }
            }
        })
        .collect();
    if provider == Provider::Gemini {
        json!([{"functionDeclarations":defs}])
    } else {
        Value::Array(defs)
    }
}
/// The serialized provider payload is the sole budget calculation. Keep
/// all discoveries announced in this response, even across parallel calls.
fn admit_page(
    provider: Provider,
    names: &mut Vec<String>,
    fresh: &mut Vec<String>,
    args: &Value,
    page: &mut Value,
) {
    let Some(list) = page["matches"].as_array_mut() else {
        return;
    };
    let mut count = 0;
    for item in list.iter() {
        let Some(name) = item["name"].as_str() else {
            break;
        };
        if definition(name).is_none() {
            break;
        }
        let mut next = names.clone();
        if !PINNED.contains(&name) {
            next.retain(|n| n != name);
            next.push(name.into());
        }
        while declarations(provider, &next).to_string().len() > SCHEMA_BUDGET {
            let Some(old) = next
                .iter()
                .position(|n| n != name && !PINNED.contains(&n.as_str()) && !fresh.contains(n))
            else {
                break;
            };
            next.remove(old);
        }
        if declarations(provider, &next).to_string().len() > SCHEMA_BUDGET {
            break;
        }
        *names = next;
        if !fresh.iter().any(|n| n == name) {
            fresh.push(name.into())
        }
        count += 1;
    }
    let trimmed = count < list.len();
    list.truncate(count);
    if trimmed || page["more"] == true {
        page["more"] = json!(true);
        page["cursor"] = json!(args["offset"].as_u64().unwrap_or(0) + count as u64);
    }
}
struct Call {
    name: String,
    args: Value,
    id: Value,
}
fn parse(p: Provider, v: &Value) -> Option<(Value, String, Vec<Call>)> {
    let mut text = String::new();
    let mut calls = vec![];
    let turn = match p {
        Provider::Gemini => {
            let c = &v["candidates"][0];
            if !matches!(c["finishReason"].as_str(), Some("STOP")) {
                return None;
            }
            let msg = &c["content"];
            for part in msg["parts"].as_array()? {
                if part["thought"] != true {
                    text.push_str(part["text"].as_str().unwrap_or(""))
                }
                if let Some(call) = part.get("functionCall") {
                    calls.push(Call {
                        name: call["name"].as_str()?.into(),
                        args: call["args"].clone(),
                        id: call["id"].clone(),
                    });
                }
            }
            msg.clone()
        }
        Provider::Anthropic => {
            if !matches!(
                v["stop_reason"].as_str(),
                Some("end_turn" | "tool_use" | "stop_sequence")
            ) {
                return None;
            }
            for block in v["content"].as_array()? {
                match block["type"].as_str()? {
                    "text" => text.push_str(block["text"].as_str()?),
                    "tool_use" => calls.push(Call {
                        name: block["name"].as_str()?.into(),
                        args: block["input"].clone(),
                        id: block["id"].clone(),
                    }),
                    "thinking" | "redacted_thinking" => {}
                    _ => return None,
                }
            }
            json!({"role":"assistant","content":v["content"]})
        }
        _ => {
            let c = &v["choices"][0];
            if !matches!(c["finish_reason"].as_str(), Some("stop" | "tool_calls")) {
                return None;
            }
            let msg = &c["message"];
            text.push_str(msg["content"].as_str().unwrap_or(""));
            for tc in msg["tool_calls"].as_array().into_iter().flatten() {
                if tc["type"] != "function" {
                    return None;
                }
                let f = &tc["function"];
                calls.push(Call {
                    name: f["name"].as_str()?.into(),
                    args: anim_core::tools::bridge::unique_json(
                        f["arguments"].as_str()?.as_bytes(),
                    )
                    .ok()?,
                    id: tc["id"].clone(),
                });
            }
            msg.clone()
        }
    };
    if calls.is_empty() && text.trim().is_empty() {
        return None;
    }
    Some((turn, text, calls))
}
fn authenticate(req: &Request, mut b: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    if !req.key.is_empty() {
        b = match req.provider {
            Provider::Gemini => b.header("x-goog-api-key", &req.key),
            Provider::Anthropic => b
                .header("x-api-key", &req.key)
                .header("anthropic-version", "2023-06-01"),
            _ => b.bearer_auth(&req.key),
        };
    }
    b
}
pub(super) fn list_models(req: &Request) -> Option<Value> {
    let mut url = endpoint(req, false)?;
    {
        let mut path = url.path_segments_mut().ok()?;
        path.pop();
        if req.provider != Provider::Anthropic {
            path.pop();
        }
        path.push("models");
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?
        .block_on(async {
            let client = Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(10))
                .build()
                .ok()?;
            let mut res = authenticate(req, client.get(url))
                .send()
                .await
                .ok()?
                .error_for_status()
                .ok()?;
            let mut bytes = Vec::new();
            while let Some(chunk) = res.chunk().await.ok()? {
                if bytes.len() + chunk.len() > 2 * 1024 * 1024 {
                    return None;
                }
                bytes.extend_from_slice(&chunk)
            }
            let result = anim_core::tools::bridge::unique_json(&bytes).ok()?;
            if !req.key.is_empty() && result.to_string().contains(&req.key) {
                return None;
            }
            Some(result)
        })
}
fn add_effort(req: &Request, body: &mut Value) {
    let Some(e) = req.effort else { return };
    let budget = [1024, 4096, 8192, 16384][e.min(ReasoningEffort::XHigh) as usize];
    match req.provider {
        Provider::OpenAI | Provider::Local => {
            body["reasoning_effort"] = json!(e.min(ReasoningEffort::High).key())
        }
        Provider::Gemini => {
            body["generationConfig"]["thinkingConfig"] = if req.model.starts_with("gemini-2.5-") {
                json!({"thinkingBudget":budget})
            } else {
                json!({"thinkingLevel": e.min(ReasoningEffort::XHigh).key().to_ascii_uppercase()})
            };
        }
        Provider::Anthropic => {
            body["max_tokens"] = json!(budget + 4096);
            if effort::adaptive(&req.model) {
                body["thinking"] = json!({"type":"adaptive"});
                body["output_config"] = json!({"effort":e.min(ReasoningEffort::Max).key()});
            } else {
                body["thinking"] = json!({"type":"enabled","budget_tokens":budget});
            }
        }
        _ => {}
    }
}
async fn post(
    req: &Request,
    bus: &Bus,
    client: &Client,
    url: &Url,
    body: &mut Value,
    fallback: &mut bool,
) -> Result<Value, String> {
    let fail = t(
        "서버 연결이나 응답 형식을 확인하세요.",
        "Check the connection and response format.",
    );
    let mut attempt = 0;
    loop {
        if bus.stopped() {
            return Err("cancelled".into());
        }
        let b = client.post(url.clone()).json(body);
        let b = authenticate(req, b);
        let res = b.send().await;
        if attempt < 2
            && match &res {
                Err(e) => e.is_connect() && !e.is_timeout(),
                Ok(r) => matches!(
                    r.status(),
                    StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
                ),
            }
        {
            bus.send(Event::Status(t("다시 연결 중", "Retrying")));
            let delay = res
                .as_ref()
                .ok()
                .and_then(|r| {
                    r.headers()
                        .get("retry-after")?
                        .to_str()
                        .ok()?
                        .parse::<u64>()
                        .ok()
                })
                .unwrap_or(1 << attempt)
                .min(30);
            attempt += 1;
            sleep(Duration::from_secs(delay)).await;
            continue;
        }
        let mut r = res.map_err(|_| fail)?;
        if r.status() == StatusCode::BAD_REQUEST
            && body.get("reasoning_effort").is_some()
            && !*fallback
        {
            // Only retry a rejected parameter. Never echo the server's error body.
            let mut error = Vec::new();
            while let Ok(Some(chunk)) = r.chunk().await {
                if error.len() + chunk.len() > 16384 {
                    break;
                }
                error.extend_from_slice(&chunk);
            }
            if req.provider == Provider::Local
                || String::from_utf8_lossy(&error)
                    .to_ascii_lowercase()
                    .contains("reasoning_effort")
            {
                *fallback = true;
                body.as_object_mut().unwrap().remove("reasoning_effort");
                bus.send(Event::EffortUnsupported);
                continue;
            }
        }
        if !r.status().is_success() {
            return Err(format!(
                "HTTP {} · {}",
                r.status().as_u16(),
                t(
                    "모델, 키와 도구 지원을 확인하세요.",
                    "Check model, key and tool support."
                )
            ));
        }
        bus.send(Event::Status(t("응답을 읽는 중", "Receiving")));
        let mut bytes = Vec::new();
        while let Some(chunk) = r.chunk().await.map_err(|_| fail)? {
            if bytes.len() + chunk.len() > 4 * 1024 * 1024 {
                return Err(fail.into());
            }
            bytes.extend_from_slice(&chunk);
        }
        if !req.key.is_empty() && String::from_utf8_lossy(&bytes).contains(&req.key) {
            return Err(fail.into());
        }
        let value = anim_core::tools::bridge::unique_json(&bytes).map_err(|_| fail)?;
        if !req.key.is_empty() && value.to_string().contains(&req.key) {
            return Err(fail.into());
        }
        return Ok(value);
    }
}
async fn converse(chat: &ChatRequest, bus: &Bus, mock: bool) -> Result<String, String> {
    let req = &chat.request;
    let invalid = t(
        "지원하지 않는 응답입니다. 모델의 도구 호출 설정을 확인하세요.",
        "Unsupported response. Check model tool support.",
    );
    let url = endpoint(req, mock).ok_or(t(
        "서버 주소를 확인하세요. 로컬 이외에는 HTTPS만 가능합니다.",
        "Check the address. HTTPS is required outside localhost.",
    ))?;
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(req.timeout))
        .build()
        .map_err(|_| invalid)?;
    let p = req.provider;
    let mut messages = vec![if p == Provider::Gemini {
        json!({"role":"user","parts":[{"text":req.prompt}]})
    } else {
        json!({"role":"user","content":req.prompt})
    }];
    if matches!(p, Provider::OpenAI | Provider::Local) {
        messages.insert(0, json!({"role":"system","content":chat.policy}));
    }
    let mut names: Vec<String> = PINNED.into_iter().map(str::to_owned).collect();
    let mut ids = std::collections::HashSet::new();
    let mut denied = Vec::new();
    let mut count = 0;
    let mut image_bytes = 0;
    let mut fallback = false;
    for _ in 0..8 {
        let defs = declarations(p, &names);
        let mut body = match p {
            Provider::Gemini => {
                json!({"systemInstruction":{"parts":[{"text":chat.policy}]},"contents":messages,"tools":defs})
            }
            Provider::Anthropic => {
                json!({"system":chat.policy,"model":req.model,"messages":messages,"max_tokens":4096,"tools":defs})
            }
            _ => {
                json!({"model":req.model,"messages":messages,"stream":false,"tools":defs,"tool_choice":"auto"})
            }
        };
        if !fallback {
            add_effort(req, &mut body)
        }
        if body.to_string().len() > 512 * 1024 + image_bytes {
            return Err(invalid.into());
        }
        bus.send(Event::Status(t(
            "답변을 기다리는 중",
            "Waiting for response",
        )));
        let response = post(req, bus, &client, &url, &mut body, &mut fallback).await?;
        let (turn, text, calls) = parse(p, &response).ok_or(invalid)?;
        if calls.is_empty() {
            return Ok(text);
        }
        if !text.trim().is_empty() {
            bus.send(Event::Assistant(text));
        }
        count += calls.len();
        if count > 24 {
            break;
        }
        for c in &calls {
            if !(p == Provider::Gemini && c.id.is_null()) {
                let id = c.id.as_str().filter(|s| !s.is_empty()).ok_or(invalid)?;
                if !ids.insert(id.to_string()) {
                    return Err(invalid.into());
                }
            }
            let allowed = if p == Provider::Gemini {
                body["tools"][0]["functionDeclarations"].as_array()
            } else {
                body["tools"].as_array()
            };
            if !allowed.is_some_and(|a| {
                a.iter()
                    .any(|t| t["name"] == c.name || t["function"]["name"] == c.name)
            }) {
                return Err(invalid.into());
            }
        }
        messages.push(turn);
        let mut results = vec![];
        let mut fresh = Vec::new();
        let mut images = Vec::new();
        for c in calls {
            if bus.stopped() {
                return Err(invalid.into());
            }
            let signature = (
                c.name.clone(),
                anim_core::tools::chat_args(&c.name, c.args.clone())
                    .unwrap_or_else(|_| c.args.clone()),
            );
            let mut result = if denied.contains(&signature) {
                Err(DENIED.to_string())
            } else {
                match bus.propose(
                    c.name.clone(),
                    c.args.clone(),
                    Arc::new(AtomicBool::new(true)),
                ) {
                    Ok(rx) => loop {
                        match rx.try_recv() {
                            Ok(r) => break r,
                            Err(mpsc::TryRecvError::Disconnected) => return Err(invalid.into()),
                            _ => sleep(Duration::from_millis(25)).await,
                        }
                    },
                    Err(e) => Err(e),
                }
            };
            if matches!(&result,Err(reason) if reason==DENIED) && !denied.contains(&signature) {
                denied.push(signature);
            }
            if c.name == "discover_tools" {
                if let Ok(page) = &mut result {
                    admit_page(p, &mut names, &mut fresh, &c.args, page);
                }
            }
            if c.name == "capture_viewport" {
                if let Ok(v) = &mut result {
                    if let Some(png) = v
                        .get_mut("png_base64")
                        .map(Value::take)
                        .and_then(|x| x.as_str().map(str::to_owned))
                    {
                        if image_bytes + png.len() > 4 * 1024 * 1024 {
                            result = Err(
                                "화면 전송 한도 초과 · 새 대화에서 더 작은 이미지로 시도하세요."
                                    .into(),
                            );
                        } else {
                            image_bytes += png.len();
                            v["image"] = json!("attached");
                            images.push(match p{
                                Provider::Gemini=>json!({"inlineData":{"mimeType":"image/png","data":png}}),
                                Provider::Anthropic=>json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":png}}),
                                _=>json!({"type":"image_url","image_url":{"url":format!("data:image/png;base64,{png}")}})
                            });
                        }
                    }
                }
            }
            let failed = result.is_err();
            let v = match result {
                Ok(v) => json!({"result":v}),
                Err(e) => json!({"error":e}),
            };
            match p{
                Provider::Gemini=>{
                    let mut f=json!({"name":c.name,"response":v});
                    if !c.id.is_null(){f["id"]=c.id}
                    results.push(json!({"functionResponse":f}))
                }
                Provider::Anthropic=>results.push(json!({"type":"tool_result","tool_use_id":c.id,"content":v.to_string(),"is_error":failed})),
                _=>messages.push(json!({"role":"tool","tool_call_id":c.id,"content":v.to_string()})),
            }
        }
        if !images.is_empty() {
            if matches!(p, Provider::Gemini | Provider::Anthropic) {
                results.extend(images)
            } else {
                messages.push(json!({"role":"user","content":images}))
            }
        }
        if !results.is_empty() {
            messages.push(if p == Provider::Gemini {
                json!({"role":"user","parts":results})
            } else {
                json!({"role":"user","content":results})
            })
        }
    }
    Err(t("한 질문의 실행 한도에 도달했습니다.", "Turn limit reached.").into())
}
pub fn run(req: &ChatRequest, bus: &Bus) -> Result<String, String> {
    tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|_|"HTTP")?.block_on(async{
        tokio::select!{
            r=converse(req,bus,cfg!(test))=>r,
            _=async{while !bus.stopped(){sleep(Duration::from_millis(30)).await}}=>Err("cancelled".into()),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::{TcpListener, TcpStream},
    };
    fn request(stream: &TcpStream) -> (String, Value) {
        let mut r = BufReader::new(stream);
        let mut head = String::new();
        loop {
            let mut l = String::new();
            assert!(r.read_line(&mut l).unwrap() > 0);
            if l == "\r\n" {
                break;
            }
            head.push_str(&l)
        }
        let size: usize = head
            .to_lowercase()
            .lines()
            .find_map(|l| {
                l.strip_prefix("content-length: ")
                    .and_then(|n| n.parse().ok())
            })
            .unwrap();
        let mut data = vec![0; size];
        r.read_exact(&mut data).unwrap();
        (head, serde_json::from_slice(&data).unwrap())
    }
    const CUSTOM: &str = "30프레임에서 발 확인";
    fn setup(p: Provider) -> (TcpListener, ChatRequest, Bus, Receiver<Event>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let (tx, rx) = mpsc::sync_channel(32);
        let bus = Bus {
            stop: Arc::new(AtomicBool::new(false)),
            ctx: egui::Context::default(),
            tx,
        };
        let req = Request {
            effort: Some(ReasoningEffort::Low),
            provider: p,
            base: format!("http://{}/v1", listener.local_addr().unwrap()),
            key: if p == Provider::Local {
                String::new()
            } else {
                "key-canary".into()
            },
            model: "custom-id".into(),
            timeout: 5,
            prompt: "hello".into(),
            cli_config: None,
        };
        (listener, req.with_policy(CUSTOM), bus, rx)
    }
    #[test]
    fn http_effort_wire_contracts() {
        for (i, e) in ReasoningEffort::ALL.into_iter().enumerate() {
            for (p, id) in [
                (Provider::Gemini, "gemini-2.5-pro"),
                (Provider::Gemini, "gemini-3-flash-preview"),
                (Provider::Anthropic, "claude-sonnet-4-6"),
                (Provider::Anthropic, "claude-opus-5"),
                (Provider::OpenAI, "custom"),
                (Provider::Local, "local"),
            ] {
                let mut req = setup(p).1.request;
                req.effort = Some(e);
                req.model = id.into();
                let mut body = json!({});
                add_effort(&req, &mut body);
                let budget = [1024, 4096, 8192, 16384][i.min(3)];
                match p {
                    Provider::Gemini if id.contains("2.5") => assert_eq!(
                        body["generationConfig"]["thinkingConfig"]["thinkingBudget"],
                        budget
                    ),
                    Provider::Gemini => assert_eq!(
                        body["generationConfig"]["thinkingConfig"]["thinkingLevel"],
                        ["LOW", "MEDIUM", "HIGH", "XHIGH"][i.min(3)]
                    ),
                    Provider::Anthropic if id.ends_with("-5") => {
                        assert_eq!(body["thinking"]["type"], "adaptive");
                        assert_eq!(
                            body["output_config"]["effort"],
                            e.min(ReasoningEffort::Max).key()
                        );
                    }
                    Provider::Anthropic => {
                        assert_eq!(
                            body["thinking"],
                            json!({"type":"enabled","budget_tokens":budget})
                        );
                        assert_eq!(body["max_tokens"], budget + 4096);
                    }
                    _ => assert_eq!(
                        body["reasoning_effort"],
                        ["low", "medium", "high"][i.min(2)]
                    ),
                }
            }
        }
    }
    #[test]
    fn unsupported_effort_retries_once_without_parameter() {
        for p in [Provider::Local, Provider::OpenAI] {
            let (socket, req, bus, events) = setup(p);
            let worker = std::thread::spawn(move || run(&req, &bus));
            for step in 0..2 {
                let (mut s, _) = socket.accept().unwrap();
                let (_, body) = request(&s);
                if step == 0 {
                    assert_eq!(body["reasoning_effort"], "low")
                } else {
                    assert!(body.get("reasoning_effort").is_none())
                }
                let v = "unsupported parameter reasoning_effort";
                write!(s,"HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{v}",v.len()).unwrap();
            }
            assert!(worker.join().unwrap().unwrap_err().contains("400"));
            assert_eq!(
                events
                    .try_iter()
                    .filter(|e| matches!(e, Event::EffortUnsupported))
                    .count(),
                1
            );
        }
    }
    #[test]
    fn mock_providers_call_and_result() {
        for p in [
            Provider::OpenAI,
            Provider::Local,
            Provider::Gemini,
            Provider::Anthropic,
        ] {
            let (socket, req, bus, events) = setup(p);
            let server = std::thread::spawn(move || {
                for step in 0..2 {
                    let (mut s, _) = socket.accept().unwrap();
                    let (head, body) = request(&s);
                    assert_eq!(body.to_string().matches("130개 전체 도구").count(), 1);
                    assert_eq!(body.to_string().matches(CUSTOM).count(), 1);
                    let policy = effective_policy(CUSTOM);
                    match p {
                        Provider::Anthropic => assert_eq!(body["system"], policy),
                        Provider::Gemini => {
                            assert_eq!(body["systemInstruction"]["parts"][0]["text"], policy)
                        }
                        _ => assert_eq!(
                            body["messages"][0],
                            json!({"role":"system","content":policy})
                        ),
                    }
                    let header = head.to_ascii_lowercase();
                    assert!(!body.to_string().contains("key-canary"));
                    match p {
                        Provider::Gemini => assert!(
                            header.contains("x-goog-api-key: key-canary")
                                && header.contains("custom-id:generatecontent")
                        ),
                        Provider::Anthropic => assert!(
                            header.contains("anthropic-version: 2023-06-01")
                                && header.contains("x-api-key: key-canary")
                        ),
                        Provider::Local => assert!(!header.contains("authorization:")),
                        _ => assert!(header.contains("authorization: bearer key-canary")),
                    }
                    if step == 1 {
                        let s = body.to_string();
                        assert!(s.contains("call-1"));
                        if p == Provider::Gemini {
                            assert!(s.contains("opaque-signature"))
                        }
                        assert!(s.contains(if p == Provider::Local {
                            "denied"
                        } else {
                            "fixture-result"
                        }))
                    }
                    let v=match (p,step){
                        (Provider::Gemini,0)=>json!({"candidates":[{"finishReason":"STOP","content":{"role":"model","parts":[{"thoughtSignature":"opaque-signature","functionCall":{"id":"call-1","name":"get_scene_info","args":{}}}]}}]}),
                        (Provider::Gemini,_)=>json!({"candidates":[{"finishReason":"STOP","content":{"role":"model","parts":[{"text":"ok"}]}}]}),
                        (Provider::Anthropic,0)=>json!({"stop_reason":"tool_use","content":[{"type":"tool_use","id":"call-1","name":"get_scene_info","input":{}}]}),
                        (Provider::Anthropic,_)=>json!({"stop_reason":"end_turn","content":[{"type":"text","text":"ok"}]}),
                        (_,0)=>json!({"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","tool_calls":[{"id":"call-1","type":"function","function":{"name":"get_scene_info","arguments":"{}"}}]}}]}),
                        _=>json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"ok"}}]})
                    }.to_string();
                    write!(
                        s,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{v}",
                        v.len()
                    )
                    .unwrap();
                }
            });
            let worker = std::thread::spawn(move || run(&req, &bus));
            while let Ok(e) = events.recv_timeout(Duration::from_secs(6)) {
                if let Event::Call(c) = e {
                    assert_eq!(c.name, "get_scene_info");
                    if p == Provider::Local {
                        c.reject()
                    } else {
                        c.reply.send(Ok(json!("fixture-result"))).unwrap()
                    }
                }
            }
            assert_eq!(worker.join().unwrap().unwrap(), "ok");
            server.join().unwrap()
        }
    }
    #[test]
    fn discovery_keeps_core_and_pages_to_the_exact_wire_budget() {
        for p in [
            Provider::OpenAI,
            Provider::Local,
            Provider::Gemini,
            Provider::Anthropic,
        ] {
            let mut names: Vec<_> = PINNED.into_iter().map(str::to_owned).collect();
            let mut found = std::collections::BTreeSet::new();
            let mut offset = 0;
            let mut clipped = false;
            loop {
                let args = json!({"offset":offset});
                let mut page = anim_core::tools::search(&args);
                let before = page["matches"].as_array().unwrap().len();
                let mut fresh = Vec::new();
                admit_page(p, &mut names, &mut fresh, &args, &mut page);
                let wire = declarations(p, &names);
                assert!(wire.to_string().len() <= SCHEMA_BUDGET);
                let list = if p == Provider::Gemini {
                    &wire[0]["functionDeclarations"]
                } else {
                    &wire
                };
                let actual: Vec<_> = list
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|t| {
                        t["name"]
                            .as_str()
                            .or(t["function"]["name"].as_str())
                            .unwrap()
                    })
                    .collect();
                assert_eq!(actual.len(), names.len() + 1);
                for name in PINNED {
                    assert!(actual.contains(&name))
                }
                let matches = page["matches"].as_array().unwrap();
                assert!(!matches.is_empty(), "{offset}");
                clipped |= matches.len() < before;
                for m in matches {
                    let n = m["name"].as_str().unwrap();
                    assert!(actual.contains(&n) && found.insert(n.to_string()));
                }
                if page["more"] != true {
                    break;
                }
                offset += matches.len();
                assert_eq!(page["cursor"], offset);
            }
            assert_eq!(found.len(), 130);
            let mut fresh = Vec::new();
            // Simulate multiple discovery calls in one assistant response.
            for start in (0..130).step_by(8) {
                let args = json!({"offset":start});
                let mut page = anim_core::tools::search(&args);
                let before = page["matches"].as_array().unwrap().len();
                admit_page(p, &mut names, &mut fresh, &args, &mut page);
                assert!(fresh.iter().all(|n| names.contains(n)));
                if page["matches"].as_array().unwrap().len() < before {
                    assert_eq!(page["more"], true);
                    assert_eq!(
                        page["cursor"],
                        start + page["matches"].as_array().unwrap().len()
                    );
                    clipped = true;
                    break;
                }
            }
            assert!(clipped);
        }
    }

    #[test]
    fn editor_failure_is_retryable_but_explicit_denial_is_cached() {
        for reject in [false, true] {
            let (socket, req, bus, events) = setup(Provider::Local);
            let server = std::thread::spawn(move || {
                for i in 0..3 {
                    let (mut stream, _) = socket.accept().unwrap();
                    let (_, b) = request(&stream);
                    if i > 0 {
                        let content = b["messages"].as_array().unwrap().last().unwrap()["content"]
                            .as_str()
                            .unwrap();
                        if reject {
                            assert!(content.contains("denied"))
                        } else if i == 1 {
                            assert!(
                                content.contains("foot_contact") && !content.contains("private")
                            )
                        } else {
                            assert!(content.contains("fixed"))
                        }
                    }
                    let reply=if i==2{json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"done"}}]})}
                    else{json!({"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","tool_calls":[{"id":format!("id{i}"),"type":"function","function":{"name":"get_scene_info","arguments":"{}"}}]}}]})}.to_string();
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                        reply.len()
                    )
                    .unwrap()
                }
            });
            let worker = std::thread::spawn(move || run(&req, &bus));
            let mut n = 0;
            while let Ok(e) = events.recv_timeout(Duration::from_secs(5)) {
                if let Event::Call(c) = e {
                    n += 1;
                    if reject {
                        c.reject()
                    } else if n == 1 {
                        let error = paths::production_diagnostic(
                            json!({"clips":[{"status":"failed","failed":["foot_contact"],"checks":[{"status":"failed","problems":[{"detail":"bad pose C:\\private\\file.glb"}]}]}]}),
                            false,
                        );
                        c.reply.send(Err(error)).unwrap()
                    } else {
                        c.reply.send(Ok(json!("fixed"))).unwrap()
                    }
                }
            }
            assert_eq!(worker.join().unwrap().unwrap(), "done");
            server.join().unwrap();
            assert_eq!(n, if reject { 1 } else { 2 })
        }
        let msg = paths::diagnostic("editor", json!("잘못된 값 ".repeat(9999)));
        assert!(msg.len() <= 4096 && msg.contains("잘못된 값"));
    }
    #[test]
    fn cancel_while_waiting() {
        let (socket, req, bus, _rx) = setup(Provider::Local);
        let cancel = bus.clone();
        let worker = std::thread::spawn(move || run(&req, &bus));
        let (s, _) = socket.accept().unwrap();
        request(&s);
        cancel.cancel();
        assert_eq!(worker.join().unwrap().unwrap_err(), "cancelled")
    }
    #[test]
    fn safe_address_and_redacted_failure() {
        let (socket, mut req, bus, _rx) = setup(Provider::OpenAI);
        assert!(endpoint(&req.request, false).is_none());
        req.request.provider = Provider::Local;
        req.request.base = "http://example.org/v1".into();
        assert!(endpoint(&req.request, false).is_none());
        req.request.base = format!("http://{}/v1", socket.local_addr().unwrap());
        let worker = std::thread::spawn(move || run(&req, &bus));
        let (mut s, _) = socket.accept().unwrap();
        request(&s);
        write!(
            s,
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: 10\r\n\r\nkey-canary"
        )
        .unwrap();
        let err = worker.join().unwrap().unwrap_err();
        assert!(!err.contains("key-canary"));
        assert!(err.contains("401"));
    }
}

#[test]
fn model_list_loopback_get_uses_only_base_and_auth() {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut req = Request {
        effort: Some(ReasoningEffort::Low),
        provider: Provider::Local,
        key: "mock-key".into(),
        base: format!("http://{}/v1", listener.local_addr().unwrap()),
        model: "test".into(),
        timeout: 5,
        prompt: "never send this".into(),
        cli_config: None,
    };
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let head = BufReader::new(&stream)
            .lines()
            .map(Result::unwrap)
            .take_while(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            head.starts_with("GET /v1/models HTTP/1.1")
                && head.contains("Bearer mock-key")
                && !head.contains("never send")
        );
        let data = r#"{"data":[{"id":"local"}]}"#;
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{data}",
            data.len()
        )
        .unwrap();
    });
    assert_eq!(list_models(&req).unwrap()["data"][0]["id"], "local");
    server.join().unwrap();
    req.base = "http://example.org/v1".into();
    assert!(list_models(&req).is_none());
}
