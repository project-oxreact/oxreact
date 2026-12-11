// SPDX-License-Identifier: MIT

use std::{sync::mpsc as std_mpsc, thread, time::Duration};

use futures_util::{SinkExt, StreamExt};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};
use tokio_tungstenite::{
    client_async,
    tungstenite::{Error, Message, client::IntoClientRequest},
};

use super::*;

const LIMIT: Duration = Duration::from_secs(10);

async fn http(addr: SocketAddr, path: &str, headers: &str) -> (u16, Value) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\n{headers}\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    let (header, body) = response.split_once("\r\n\r\n").unwrap();
    (
        header
            .split_ascii_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap(),
        serde_json::from_str(body).unwrap(),
    )
}

#[tokio::test]
async fn discovery_validates_authority_and_lists_only_live_targets() {
    timeout(LIMIT, async {
        assert!(InspectorServer::bind("0.0.0.0:0".parse().unwrap()).is_err());
        let server = InspectorServer::bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = server.local_addr();
        let host = format!("Host: {addr}");
        let registry = server.registry();
        let page = registry
            .register(
                TargetKind::Window,
                "Main".into(),
                "http://oxreact.invalid/".into(),
                || {},
            )
            .unwrap();
        let worker = registry
            .register(
                TargetKind::Worker,
                "Worker".into(),
                "http://oxreact.invalid/w.js".into(),
                || {},
            )
            .unwrap();
        let (status, version) = http(addr, "/json/version", &host).await;
        assert_eq!(status, 200);
        assert_eq!(version["V8-Version"], v8::V8::get_version());
        assert_eq!(version["Protocol-Version"], "1.3");
        let (status, list) = http(addr, "/json/list", &host).await;
        assert_eq!(status, 200);
        let list = list.as_array().unwrap();
        assert_eq!(list.len(), 2);
        let main = list.iter().find(|item| item["type"] == "page").unwrap();
        assert_eq!(main["title"], "Main");
        assert_eq!(main["devtoolsFrontendUrl"], page.frontend_url());
        assert_eq!(
            list.iter().filter(|item| item["type"] == "worker").count(),
            1
        );
        assert_ne!(page.id, worker.id);
        assert_eq!(page.id.len(), 32);

        for headers in [
            "Host: foreign.invalid".into(),
            format!("{host}\r\nOrigin: https://foreign.invalid"),
            format!("{host}\r\nHost: foreign.invalid"),
            format!("{host}\r\nOrigin: devtools://devtools\r\nOrigin: null"),
        ] {
            assert_eq!(http(addr, "/json/list", &headers).await.0, 403);
        }
        assert_eq!(
            http(addr, "/json", &format!("Host: localhost:{}", addr.port()))
                .await
                .0,
            200
        );
        // Independent isolates can both have live clients even when neither
        // owner is currently pumping. A native debugger may omit Origin.
        let attach = |id: &str| {
            let url = format!("ws://{addr}/{id}");
            async move {
                client_async(url, TcpStream::connect(addr).await.unwrap())
                    .await
                    .unwrap()
                    .0
            }
        };
        let mut page_socket = attach(&page.id).await;
        let mut worker_socket = attach(&worker.id).await;
        drop(worker);
        assert!(
            worker_socket
                .next()
                .await
                .is_none_or(|frame| frame.is_err() || matches!(frame, Ok(Message::Close(_))))
        );
        assert_eq!(
            http(addr, "/json", &host).await.1.as_array().unwrap().len(),
            1
        );
        page_socket
            .send(Message::Ping(Vec::new().into()))
            .await
            .unwrap();
        assert!(matches!(
            page_socket.next().await,
            Some(Ok(Message::Pong(_)))
        ));
        drop(page);
        assert_eq!(http(addr, "/json", &host).await.1, json!([]));
        drop(server);
        assert!(TcpStream::connect(addr).await.is_err());
        assert!(
            registry
                .register(TargetKind::Worker, String::new(), String::new(), || {})
                .is_err()
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn websocket_dispatches_on_the_isolate_thread_and_releases_the_session() {
    timeout(LIMIT, exercise_session()).await.unwrap();
}

async fn exercise_session() {
    let server = InspectorServer::bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let addr = server.local_addr();
    let registry = server.registry();
    let (wake, events) = std_mpsc::channel();
    let signal = wake.clone();
    let target = registry
        .register(
            TargetKind::Window,
            "demo".into(),
            "http://oxreact.invalid/".into(),
            move || {
                let _ = signal.send(true);
            },
        )
        .unwrap();
    let url = format!("ws://{addr}/{}", target.id);
    let owner = thread::spawn(move || {
        crate::initialize_test_v8();
        let mut inspected = InspectedIsolate::new(v8::Isolate::new(Default::default()), target);
        let (isolate, inspector) = inspected.parts();
        v8::scope!(let scope, isolate);
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        inspector.context_created(scope, context, "tête", &json!({"isDefault":true}), true);
        while let Ok(true) = events.recv_timeout(LIMIT) {
            inspector.pump(scope);
        }
        inspector.context_destroyed(scope, context);
    });
    let connect = |origin: &'static str| {
        let mut request = url.as_str().into_client_request().unwrap();
        request
            .headers_mut()
            .insert("Origin", origin.parse().unwrap());
        async move { client_async(request, TcpStream::connect(addr).await.unwrap()).await }
    };
    assert!(
        matches!(connect("https://foreign.invalid").await, Err(Error::Http(reply)) if reply.status() == 403)
    );
    let (mut socket, _) = connect("devtools://devtools").await.unwrap();
    assert!(
        matches!(connect("devtools://devtools").await, Err(Error::Http(reply)) if reply.status() == 409)
    );
    socket
        .send(Message::text(r#"{"id":1,"method":"Runtime.enable"}"#))
        .await
        .unwrap();
    let created: Value =
        serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
    assert_eq!(created["method"], "Runtime.executionContextCreated");
    assert_eq!(created["params"]["context"]["name"], "tête");
    assert_eq!(created["params"]["context"]["auxData"]["isDefault"], true);
    assert_eq!(read_id(&mut socket, 1).await["result"], json!({}));
    socket
        .send(Message::text(
            r#"{"id":2,"method":"Runtime.evaluate","params":{"expression":"'héλ😀'"}}"#,
        ))
        .await
        .unwrap();
    assert_eq!(
        read_id(&mut socket, 2).await["result"]["result"]["value"],
        "héλ😀"
    );
    socket.close(None).await.unwrap();
    drop(socket);
    let mut second = loop {
        match connect("devtools://devtools").await {
            Ok((socket, _)) => break socket,
            Err(Error::Http(response)) if response.status() == 409 => {
                tokio::task::yield_now().await
            }
            Err(error) => panic!("reconnect failed: {error}"),
        }
    };
    second
        .send(Message::text(
            r#"{"id":3,"method":"Runtime.evaluate","params":{"expression":"6*7"}}"#,
        ))
        .await
        .unwrap();
    assert_eq!(
        read_id(&mut second, 3).await["result"]["result"]["value"],
        42
    );
    wake.send(false).unwrap();
    owner.join().unwrap();
    assert!(
        second
            .next()
            .await
            .is_none_or(|message| !matches!(message, Ok(Message::Text(_))))
    );
    assert_eq!(
        http(addr, "/json/list", &format!("Host: {addr}")).await.1,
        json!([])
    );
}

async fn read_id(socket: &mut tokio_tungstenite::WebSocketStream<TcpStream>, id: u32) -> Value {
    loop {
        let message = socket.next().await.unwrap().unwrap();
        let value: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
        if value["id"] == id {
            return value;
        }
    }
}

#[test]
fn queue_limits_release_bytes_after_delivery_and_cancel_slow_sessions() {
    let registry = InspectorRegistry::new("127.0.0.1:9229".parse().unwrap());
    let target = registry
        .register(TargetKind::Window, "test".into(), String::new(), || {})
        .unwrap();
    let mut session = registry.attach(&target.id).unwrap();
    assert!(matches!(registry.attach(&target.id), Err(409)));
    // Reserve all but six bytes without allocating a full-sized test message.
    let reserved = session
        .link
        .outgoing
        .budget
        .clone()
        .try_acquire_many_owned((QUEUE_BYTES - 6) as u32)
        .unwrap();
    session.link.reply("123456".into());
    assert_eq!(session.replies.try_recv().unwrap().text, "123456");
    session.link.reply("abcdef".into());
    assert!(!*session.cancelled.borrow());
    session.link.reply("x".into());
    assert!(*session.cancelled.borrow());
    drop(reserved);
    drop(session);
    let new_session = registry.attach(&target.id).unwrap();
    assert!(!*new_session.cancelled.borrow());
    let id = target.id.clone();
    drop(target);
    assert!(*new_session.cancelled.borrow());
    assert!(matches!(registry.attach(&id), Err(404)));
}
