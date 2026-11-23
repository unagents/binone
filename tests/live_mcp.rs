//! Manual check against a running server (ignored by default):
//! `BINONE_LIVE_ADDR=127.0.0.1:47610 cargo test --test live_mcp -- --ignored --nocapture`
//! Flow: POST /key -> MCP save_draft -> submit_request -> list_requests.
//! The key is never printed.

use rmcp::model::{CallToolRequestParams, ClientConfig, ProtocolVersion};
use rmcp::service::ServiceExt;
use rmcp::transport::streamable_http_client::{
    StreamableHttpClientTransport, StreamableHttpClientTransportConfig,
};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn fetch_key(addr: &str) -> String {
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "POST /key HTTP/1.1\r\nHost: {addr}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    assert!(
        out.starts_with("HTTP/1.1 200"),
        "key request failed: {}",
        out.lines().next().unwrap_or("")
    );
    let body = out.split("\r\n\r\n").nth(1).unwrap();
    let v: Value = serde_json::from_str(body.trim()).unwrap();
    v["key"].as_str().unwrap().to_string()
}

#[tokio::test]
#[ignore]
async fn live_key_draft_todo_list_over_mcp() {
    let addr = std::env::var("BINONE_LIVE_ADDR").expect("BINONE_LIVE_ADDR");
    let key = fetch_key(&addr).await;
    println!("key obtained (len {})", key.len());
    let t = StreamableHttpClientTransport::from_config(
        StreamableHttpClientTransportConfig::with_uri(format!("http://{addr}/mcp"))
            .auth_header(key),
    );
    let c = ClientConfig::default()
        .with_protocol_version(ProtocolVersion::LATEST_WITH_INITIALIZE)
        .serve(t)
        .await
        .unwrap();
    let call = async |tool: &'static str, args: Value| -> String {
        let Value::Object(a) = args else { panic!() };
        let r = c
            .peer()
            .call_tool(CallToolRequestParams::new(tool).with_arguments(a))
            .await
            .unwrap();
        assert!(!r.is_error.unwrap_or(false));
        r.content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.clone()))
            .collect()
    };
    let d: Value = serde_json::from_str(
        &call(
            "save_draft",
            json!({"title":"live","project":"p","kind":"feature","protocol":"spec-driven"}),
        )
        .await,
    )
    .unwrap();
    println!(
        "save_draft: id={} lane={} version={}",
        d["id"], d["lane"], d["version"]
    );
    let s: Value = serde_json::from_str(
        &call(
            "submit_request",
            json!({"id": d["id"], "version": d["version"]}),
        )
        .await,
    )
    .unwrap();
    println!("submit_request: lane={}", s["lane"]);
    let l: Value = serde_json::from_str(&call("list_requests", json!({})).await).unwrap();
    println!("list_requests: {}", l);
    assert_eq!(l[0]["lane"], "todo");
}
