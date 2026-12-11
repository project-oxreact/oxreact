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

#[test]
fn rejection_revocation_follows_the_runtime_subscription_and_replay() {
    use crate::{ErrorRealm, ScriptError, ScriptErrorKind, ScriptErrorObserver};

    crate::initialize_test_v8();
    let registry = InspectorRegistry::new("127.0.0.1:9229".parse().unwrap());
    let target = registry
        .register(TargetKind::Window, "errors".into(), String::new(), || {})
        .unwrap();
    let target_id = target.id.clone();
    let mut socket = registry.attach(&target_id).unwrap();
    let mut inspected = InspectedIsolate::new(v8::Isolate::new(Default::default()), target);
    let (isolate, inspector) = inspected.parts();
    v8::scope!(let scope, isolate);
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    inspector.context_created(scope, context, "errors", &json!({"isDefault":true}), true);
    let enable = r#"{"id":1,"method":"Runtime.enable"}"#;
    assert!(socket.incoming.send(enable.into()));
    inspector.pump(scope);
    let drain = |socket: &mut SocketSession| -> Vec<Value> {
        std::iter::from_fn(|| socket.replies.try_recv().ok())
            .map(|p| serde_json::from_str(&p.text).unwrap())
            .collect()
    };
    drain(&mut socket);
    let reason = v8::String::new(scope, "reason").unwrap().into();
    let mut error = ScriptError {
        id: 311,
        kind: ScriptErrorKind::UnhandledRejection,
        realm: ErrorRealm::Window,
        value: reason,
        message: None,
        filename: "http://oxreact.invalid/rejections.js",
        line: 2,
        column: 3,
        text: "Uncaught (in promise) reason",
        default_prevented: true,
    };
    ExceptionObserver.reported(scope, &error);
    assert!(drain(&mut socket).is_empty());
    error.default_prevented = false;
    ExceptionObserver.reported(scope, &error);
    let thrown = drain(&mut socket);
    assert_eq!(thrown.len(), 1);
    assert_eq!(thrown[0]["method"], "Runtime.exceptionThrown");
    let details = &thrown[0]["params"]["exceptionDetails"];
    assert_eq!(details["text"], error.text);
    assert_eq!(details["lineNumber"], 1);
    assert_eq!(details["columnNumber"], 2);
    let id = &details["exceptionId"];
    ExceptionObserver.rejection_handled(scope, error.id);
    ExceptionObserver.rejection_handled(scope, error.id);
    let revoked = drain(&mut socket);
    assert_eq!(revoked.len(), 1);
    assert_eq!(revoked[0]["method"], "Runtime.exceptionRevoked");
    assert_eq!(&revoked[0]["params"]["exceptionId"], id);
    drop(socket);

    let mut new_session = registry.attach(&target_id).unwrap();
    assert!(new_session.incoming.send(enable.into()));
    inspector.pump(scope);
    let replay = drain(&mut new_session);
    assert!(
        replay
            .windows(2)
            .any(|pair| pair[0]["method"] == "Runtime.exceptionThrown"
                && pair[1]["method"] == "Runtime.exceptionRevoked"
                && &pair[1]["params"]["exceptionId"] == id)
    );

    assert!(
        new_session
            .incoming
            .send(r#"{"id":2,"method":"Runtime.disable"}"#.into())
    );
    inspector.pump(scope);
    drain(&mut new_session);
    ExceptionObserver.reported(scope, &error);
    ExceptionObserver.rejection_handled(scope, error.id);
    assert!(drain(&mut new_session).is_empty());
    inspector.context_destroyed(scope, context);
}

#[tokio::test]
async fn dev_resources_read_sequentially_and_check_redirect_origins() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use tokio::net::TcpListener;

    timeout(LIMIT, async {
        let http = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = url::Url::parse(&format!("http://{}/", http.local_addr().unwrap())).unwrap();
        let other = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let foreign = format!("http://{}/secret", other.local_addr().unwrap());
        let location = foreign.clone();
        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let (mut socket, _) = http.accept().await.unwrap();
                let mut request = String::new();
                let mut chunk = [0u8; 1024];
                while !request.contains("\r\n\r\n") {
                    let len = socket.read(&mut chunk).await.unwrap();
                    assert_ne!(len, 0);
                    request.push_str(&String::from_utf8_lossy(&chunk[..len]));
                }
                let response = match request.split_whitespace().nth(1).unwrap() {
                    "/forward" => {
                        "HTTP/1.1 302 Found\r\nConnection: close\r\nLocation: /source\r\nContent-Length: 0\r\n\r\n"
                            .to_owned()
                    }
                    "/source" => "HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\naé".to_owned(),
                    "/escape" => format!(
                        "HTTP/1.1 302 Found\r\nConnection: close\r\nLocation: {location}\r\nContent-Length: 0\r\n\r\n"
                    ),
                    path => panic!("unexpected request {path}"),
                };
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let registry = InspectorRegistry::new("127.0.0.1:9229".parse().unwrap());
        let target = registry
            .register(TargetKind::Window, "dev".into(), origin.to_string(), || {})
            .unwrap();
        let mut socket = registry.attach(&target.id).unwrap();
        let resources = super::resources::Resources::new(origin.clone());
        let dispatch = |method, params| {
            assert!(resources.dispatch(
                &json!({"id":1,"method":method,"params":params}),
                &socket.link
            ));
        };
        let response = async |replies: &mut mpsc::Receiver<Packet>| -> Value {
            serde_json::from_str(&replies.recv().await.unwrap().text).unwrap()
        };
        dispatch(
            "Network.loadNetworkResource",
            json!({"url":origin.join("forward").unwrap().as_str()}),
        );
        let opened = response(&mut socket.replies).await;
        let handle = &opened["result"]["resource"]["stream"];
        assert!(handle.is_string(), "{opened}");
        let mut bytes = Vec::new();
        loop {
            dispatch("IO.read", json!({"handle":handle, "size":1}));
            let packet = response(&mut socket.replies).await;
            let result = &packet["result"];
            if result["eof"] == true {
                break;
            }
            assert_eq!(result["base64Encoded"], true);
            bytes.extend(STANDARD.decode(result["data"].as_str().unwrap()).unwrap());
        }
        assert_eq!(bytes, "aé".as_bytes());
        dispatch("IO.close", json!({"handle": handle}));
        assert_eq!(response(&mut socket.replies).await["result"], json!({}));
        dispatch("IO.read", json!({"handle":handle}));
        assert!(response(&mut socket.replies).await["error"].is_object());
        for url in [
            origin.join("escape").unwrap().to_string(),
            foreign,
            "file:///tmp/source.ts".into(),
        ] {
            dispatch("Network.loadNetworkResource", json!({"url":url}));
            assert_eq!(
                response(&mut socket.replies).await["result"]["resource"]["success"],
                false
            );
        }
        server.await.unwrap();
        assert!(
            timeout(Duration::from_millis(25), other.accept())
                .await
                .is_err()
        );
    })
    .await
    .unwrap();
}

#[test]
fn a_forgotten_rejection_leaves_the_exception_map_and_a_kept_one_can_still_be_revoked() {
    use crate::ScriptErrorObserver;
    use crate::context_slots::ContextSlots;

    crate::initialize_test_v8();
    let registry = InspectorRegistry::new("127.0.0.1:9229".parse().unwrap());
    let target = registry
        .register(TargetKind::Window, "forgotten".into(), String::new(), || {})
        .unwrap();
    let target_id = target.id.clone();
    let mut socket = registry.attach(&target_id).unwrap();
    let mut inspected = InspectedIsolate::new(v8::Isolate::new(Default::default()), target);
    let (isolate, inspector) = inspected.parts();
    v8::scope!(let scope, isolate);
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    inspector.context_created(
        scope,
        context,
        "forgotten",
        &json!({"isDefault":true}),
        true,
    );
    assert!(
        socket
            .incoming
            .send(r#"{"id":1,"method":"Runtime.enable"}"#.into())
    );
    inspector.pump(scope);
    let drain = |socket: &mut SocketSession| -> Vec<Value> {
        std::iter::from_fn(|| socket.replies.try_recv().ok())
            .map(|p| serde_json::from_str(&p.text).unwrap())
            .collect()
    };
    drain(&mut socket);
    let reason = v8::String::new(scope, "reason").unwrap().into();
    fn report<'s>(scope: &mut v8::PinScope<'s, '_>, id: u64, value: v8::Local<'s, v8::Value>) {
        use crate::{ErrorRealm, ScriptError, ScriptErrorKind, ScriptErrorObserver};
        let error = ScriptError {
            id,
            kind: ScriptErrorKind::UnhandledRejection,
            realm: ErrorRealm::Window,
            value,
            message: None,
            filename: "http://oxreact.invalid/rejections.js",
            line: 1,
            column: 1,
            text: "Uncaught (in promise) reason",
            default_prevented: false,
        };
        ExceptionObserver.reported(scope, &error);
    }
    for id in 1..=3 {
        report(scope, id, reason);
    }
    let size = |scope: &mut v8::PinScope<'_, '_>| {
        scope
            .context_slot::<super::exceptions::PendingRejections>()
            .map_or(0, |pending| pending.0.len())
    };
    assert_eq!(size(scope), 3);
    drain(&mut socket);

    ExceptionObserver.rejection_forgotten(scope, 1);
    assert_eq!(size(scope), 2, "the entry is dropped");
    ExceptionObserver.rejection_handled(scope, 1);
    assert!(
        drain(&mut socket).is_empty(),
        "nothing to revoke for a forgotten one"
    );
    ExceptionObserver.rejection_handled(scope, 2);
    let revoked = drain(&mut socket);
    assert_eq!(revoked.len(), 1);
    assert_eq!(revoked[0]["method"], "Runtime.exceptionRevoked");
    assert_eq!(size(scope), 1);
    drop(socket);
}
