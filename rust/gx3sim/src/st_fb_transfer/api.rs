use super::{internal, scada, Error, Service};
use axum::{
    extract::{DefaultBodyLimit, FromRequest, Multipart, Path, Request, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use std::{
    ffi::OsString,
    io::{self, BufRead, Write},
    net::Ipv4Addr,
    path::PathBuf,
    sync::Arc,
};
use tokio::sync::Semaphore;

const TOOLS: [(&str, &str, &str); 5] = [
    (
        "generate",
        "st_fb_generate",
        "Generate FB_AddOne for GX Works3.",
    ),
    (
        "readback",
        "st_fb_readback",
        "Read the GX3 pair after manual copy and rebuild.",
    ),
    (
        "test",
        "st_fb_run_tests",
        "Run all eight cases and produce the Markdown report.",
    ),
    (
        "validate_scada_bindings",
        "gx3_validate_scada_bindings",
        "Compare a standard GX3 with a FADB or TAGMAP.csv and return read-only SCADA bindings when valid.",
    ),
    (
        "validate_external_if",
        "gx3_validate_external_if",
        "Validate a declared equipment interface against direct LD, ST and FBD device use in a GX3 and return read-only tags.",
    ),
];

#[derive(Clone)]
struct Host {
    service: Service,
    slots: Arc<Semaphore>,
}

fn failure((code, message): Error) -> Response {
    (
        StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        Json(json!({"error":message})),
    )
        .into_response()
}

async fn request(
    State(host): State<Host>,
    Path(operation): Path<String>,
    request: Request,
) -> Response {
    if !matches!(operation.as_str(), "generate" | "readback" | "test") {
        return failure((404, "部品試験の操作が見つかりません".into()));
    }
    run_request(host, operation, request).await
}

async fn validate_scada_bindings(State(host): State<Host>, request: Request) -> Response {
    run_request(host, "validate_scada_bindings".into(), request).await
}

async fn validate_external_if(State(host): State<Host>, request: Request) -> Response {
    run_request(host, "validate_external_if".into(), request).await
}

async fn run_request(host: Host, operation: String, request: Request) -> Response {
    let scada_request = operation == "validate_scada_bindings";
    let Ok(slot) = host.slots.clone().try_acquire_owned() else {
        return failure((429, "先に開始したリクエストを処理中です".into()));
    };
    let multipart = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("multipart/form-data"));
    let result = if multipart && !matches!(operation.as_str(), "generate" | "validate_external_if") {
        let form = match Multipart::from_request(request, &()).await {
            Ok(form) => form,
            Err(error) => {
                let detail = if scada_request {
                    "標準GX3とFADBまたはTAGMAP.csvを選択してください"
                } else {
                    "標準GX3と圧縮GX3を選択してください"
                };
                return failure((error.status().as_u16(), detail.into()));
            }
        };
        let directory = match tempfile::tempdir() {
            Ok(dir) => dir,
            Err(error) => return failure(internal(error)),
        };
        let files = if scada_request {
            crate::monitor::upload::receive_scada_pair(form, directory.path()).await
        } else {
            crate::monitor::upload::receive_st_fb_pair(form, directory.path()).await
        };
        let [standard, secondary] = match files {
            Ok(files) => files,
            Err((code, detail)) => return failure((code.as_u16(), detail)),
        };
        tokio::task::spawn_blocking(move || {
            let _guard = (directory, slot);
            if scada_request {
                scada::validate(&standard, &secondary)
            } else {
                host.service.call_pair(&operation, &standard, &secondary)
            }
        })
        .await
    } else {
        let args = match Json::<Value>::from_request(request, &()).await {
            Ok(Json(value)) => value,
            Err(error)
                if operation == "generate"
                    && error.status() == StatusCode::UNSUPPORTED_MEDIA_TYPE =>
            {
                json!({})
            }
            Err(error) => return failure((error.status().as_u16(), error.body_text())),
        };
        tokio::task::spawn_blocking(move || {
            let _guard = slot;
            host.service.call(&operation, args)
        })
        .await
    };
    match result {
        Ok(Ok(data)) => (
            if data.get("job_id").is_some() {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            },
            [(header::CACHE_CONTROL, "no-store")],
            Json(data),
        )
            .into_response(),
        Ok(Err(error)) => failure(error),
        Err(error) => failure(internal(error)),
    }
}

async fn artifact(State(host): State<Host>, Path((job, key)): Path<(String, String)>) -> Response {
    let (path, name) = match host.service.artifact(&job, &key) {
        Ok(value) => value,
        Err(error) => return failure(error),
    };
    match tokio::fs::read(path).await {
        Ok(bytes) => {
            let encoded: String = name.bytes().map(|b| format!("%{b:02X}")).collect();
            let mut headers = HeaderMap::new();
            headers.insert(
                header::CONTENT_TYPE,
                "application/octet-stream".parse().unwrap(),
            );
            headers.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
            headers.insert(
                header::CONTENT_DISPOSITION,
                format!("attachment; filename*=UTF-8''{encoded}")
                    .parse()
                    .unwrap(),
            );
            (headers, bytes).into_response()
        }
        Err(error) => failure(internal(error)),
    }
}

pub(crate) fn routes<S: Clone + Send + Sync + 'static>(service: Service) -> Router<S> {
    Router::new()
        .route(
            "/api/v1/st-fb/status",
            get(|| async { Json(json!({"available":true})) }),
        )
        .route(
            "/api/v1/st-fb/{operation}",
            post(request).layer(DefaultBodyLimit::max(257 * 1024 * 1024)),
        )
        .route("/api/v1/st-fb/jobs/{job}/{key}", get(artifact))
        .route(
            "/api/v1/scada/validate-bindings",
            post(validate_scada_bindings).layer(DefaultBodyLimit::max(273 * 1024 * 1024)),
        )
        .route("/api/v1/scada/validate-external-if", post(validate_external_if))
        .with_state(Host {
            service,
            slots: Arc::new(Semaphore::new(2)),
        })
}

fn rpc_error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0", "id":id, "error":{"code":code,"message":message}})
}

fn mcp_request(service: &Service, message: Value) -> Option<Value> {
    let Some(method) = message["method"]
        .as_str()
        .filter(|_| message["jsonrpc"] == "2.0")
    else {
        return Some(rpc_error(&Value::Null, -32600, "Invalid Request"));
    };
    let id = message.get("id")?;
    if !id.is_string() && id.as_i64().is_none() {
        return Some(rpc_error(&Value::Null, -32600, "Invalid Request ID"));
    }
    let answer = match method {
        "initialize" => {
            json!({"protocolVersion": if message["params"]["protocolVersion"] == "2025-06-18" { "2025-06-18" } else { "2025-11-25" },
            "serverInfo":{"name":"gx3-st-fb", "version":"1.0.0"},"capabilities":{"tools":{}},
            "instructions":"Place input files in the workspace inputs directory, and pass their basenames to tools."})
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools": TOOLS.iter().map(|(op,name,description)| {
            let keys: &[&str] = match *op {
                "generate" => &[],
                "validate_scada_bindings" => &["standard", "tagmap"],
                "validate_external_if" => &["standard", "definition"],
                _ => &["standard", "compressed"],
            };
            let mut properties = keys.iter().map(|&key| (key.to_owned(), json!({"type":"string"})))
                .collect::<serde_json::Map<_, _>>();
            if *op == "validate_external_if" {
                properties.insert("compressed".into(), json!({"type":"string"}));
            }
            json!({"name":name,"description":description,"inputSchema":{"type":"object","required":keys,"properties":properties,"additionalProperties":false}})
        }).collect::<Vec<_>>()}),
        "tools/call" => {
            let Some((operation, _, _)) = TOOLS
                .iter()
                .find(|tool| message["params"]["name"] == tool.1)
            else {
                return Some(rpc_error(id, -32602, "Unknown tool"));
            };
            let result = service.call(
                operation,
                message["params"]
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({})),
            );
            let data = result.unwrap_or_else(
                |(code, message)| json!({"status":"error","code":code,"error":message}),
            );
            json!({"content":[{"type":"text","text":data.to_string()}], "structuredContent":data,
                "isError": matches!(data["status"].as_str(), Some("rejected"|"error"))})
        }
        _ => return Some(rpc_error(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc":"2.0", "id":id, "result":answer}))
}

pub(crate) fn run(mut args: impl Iterator<Item = OsString>) -> std::result::Result<(), String> {
    let usage = "gx3sim --st-fb mcp|rest [作業フォルダ] [ポート（RESTのみ）]";
    let mode = args.next().ok_or(usage)?;
    let root = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(Service::default_root);
    let service = Service::new(root);
    std::fs::create_dir_all(service.root.join("inputs")).map_err(|e| e.to_string())?;
    if mode == "mcp" && args.next().is_none() {
        let mut output = io::stdout().lock();
        for line in io::stdin().lock().split(b'\n') {
            let line = line.map_err(|e| e.to_string())?;
            let response = match serde_json::from_slice(&line) {
                Ok(message) => mcp_request(&service, message),
                Err(_) => Some(rpc_error(&Value::Null, -32700, "Parse error")),
            };
            if let Some(value) = response {
                writeln!(output, "{value}")
                    .and_then(|_| output.flush())
                    .map_err(|e| e.to_string())?;
            }
        }
        return Ok(());
    }
    if mode != "rest" {
        return Err(usage.into());
    }
    let port = args
        .next()
        .map(|arg| arg.to_string_lossy().parse::<u16>())
        .transpose()
        .map_err(|_| usage)?
        .unwrap_or(8765);
    if args.next().is_some() {
        return Err(usage.into());
    }
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?
        .block_on(async {
            let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port))
                .await
                .map_err(|e| e.to_string())?;
            let port = listener.local_addr().map_err(|e| e.to_string())?.port();
            let addresses = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
            eprintln!("http://{}/api/v1/st-fb", addresses[0]);
            let app = routes(service).layer(axum::middleware::from_fn(
                move |req: Request, next: axum::middleware::Next| {
                    let allowed = addresses.iter().any(|host| {
                        req.headers()
                            .get(header::HOST)
                            .is_some_and(|h| h == host.as_str())
                            && req.headers().get(header::ORIGIN).is_none_or(|o| {
                                o.to_str().ok().and_then(|s| s.strip_prefix("http://"))
                                    == Some(host.as_str())
                            })
                    });
                    async move {
                        if allowed {
                            next.run(req).await
                        } else {
                            failure((403, "ローカルのRESTエンドポイントを指定してください".into()))
                        }
                    }
                },
            ));
            axum::serve(listener, app).await.map_err(|e| e.to_string())
        })
}
