//! Test-owned TLS MQTT endpoint. All certificates and messages are synthetic.
use bytes::BytesMut;
use rumqttc::mqttbytes::v4::{
    ConnAck, ConnectReturnCode, Packet, Publish, SubAck, SubscribeReasonCode,
};
use rumqttc::QoS;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{broadcast, Mutex, Notify};

#[allow(dead_code)]
pub struct Fake {
    pub refuse_connections: Arc<AtomicUsize>,
    pub refused_connections: Arc<AtomicUsize>,
    pub port: u16,
    pub server: rustls::ServerConfig,
    pub authorization: Arc<AtomicBool>,
    pub reject_login: Arc<AtomicBool>,
    pub hold_login: Arc<AtomicBool>,
    pub withhold_control_reply: Arc<AtomicBool>,
    pub lose_reply: Arc<AtomicBool>,
    pub hold_reply: Arc<AtomicBool>,
    pub entered: Arc<Notify>,
    pub release: Arc<Notify>,
    pub stall_reply: Arc<Mutex<Option<bool>>>,
    pub ready: Arc<AtomicBool>,
    pub wrong_sequence: Arc<AtomicBool>,
    pub no_state: Arc<AtomicBool>,
    /// Sends the full report twice in one write.
    pub repeat_report: Arc<AtomicBool>,
    pub commands: Arc<Mutex<Vec<serde_json::Value>>>,
    pub cert: rustls::pki_types::CertificateDer<'static>,
    pub pem: String,
    pub reports: broadcast::Sender<serde_json::Value>,
    pub connections: Arc<AtomicUsize>,
    pub requests: Arc<AtomicUsize>,
    pub processed: Arc<AtomicUsize>,
    pub disconnects: Arc<AtomicUsize>,
    pub credentials: Arc<AtomicUsize>,
    pub tasks: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Fake {
    fn drop(&mut self) {
        self.task.abort();
        if let Ok(tasks) = self.tasks.try_lock() {
            for task in tasks.iter() {
                task.abort();
            }
        }
    }
}
impl Fake {
    pub async fn new() -> Self {
        let key = rcgen::generate_simple_self_signed(vec!["TESTSERIAL".into()]).unwrap();
        let cert = key.cert.der().clone();
        let pem = key.cert.pem();
        let server = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.clone()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(key.signing_key.serialize_der()).into(),
        )
        .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server.clone()));
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let (reports, _) = broadcast::channel::<serde_json::Value>(64);
        let connections = Arc::new(AtomicUsize::new(0));
        let requests = Arc::new(AtomicUsize::new(0));
        let processed = Arc::new(AtomicUsize::new(0));
        let processing = processed.clone();
        let disconnects = Arc::new(AtomicUsize::new(0));
        let credentials = Arc::new(AtomicUsize::new(0));
        let authorization = Arc::new(AtomicBool::new(false));
        let reject_login = Arc::new(AtomicBool::new(false));
        let hold_login = Arc::new(AtomicBool::new(false));
        let withhold_control_reply = Arc::new(AtomicBool::new(false));
        let lose_reply = Arc::new(AtomicBool::new(false));
        let stall_reply = Arc::new(Mutex::new(None));
        let no_state = Arc::new(AtomicBool::new(false));
        let wrong_sequence = Arc::new(AtomicBool::new(false));
        let ready = Arc::new(AtomicBool::new(false));
        let hold_reply = Arc::new(AtomicBool::new(false));
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let commands = Arc::new(Mutex::new(Vec::new()));
        let live = Arc::new(Mutex::new(
            serde_json::json!({"print":{"gcode_state":"IDLE","nozzle_diameter":"0.4","nozzle_type":"stainless_steel","vt_tray":{"tray_type":"PLA"},"hms":[],"mc_percent":20,"mc_remaining_time":3,"nozzle_temper":210,"bed_temper":55,"subtask_name":"Test cube"}}),
        ));
        let tasks = Arc::new(Mutex::new(Vec::new()));
        let repeat_report = Arc::new(AtomicBool::new(false));
        let refuse_connections = Arc::new(AtomicUsize::new(0));
        let refused_connections = Arc::new(AtomicUsize::new(0));
        let task = {
            let reject_login = reject_login.clone();
            let hold_login = hold_login.clone();
            let withhold_control_reply = withhold_control_reply.clone();
            let hold_reply = hold_reply.clone();
            let entered = entered.clone();
            let release = release.clone();
            let refuse_connections = refuse_connections.clone();
            let refused_connections = refused_connections.clone();
            let stall_reply = stall_reply.clone();
            let repeat_report = repeat_report.clone();
            let wrong_sequence = wrong_sequence.clone();
            let (authorization, lose_reply, ready, commands, live, no_state) = (
                authorization.clone(),
                lose_reply.clone(),
                ready.clone(),
                commands.clone(),
                live.clone(),
                no_state.clone(),
            );
            let (reports, connections, requests, disconnects, credentials, tasks) = (
                reports.clone(),
                connections.clone(),
                requests.clone(),
                disconnects.clone(),
                credentials.clone(),
                tasks.clone(),
            );
            tokio::spawn(async move {
                loop {
                    let (socket, _) = listener.accept().await.unwrap();
                    // Take one refusal if any remain (a compare-exchange loop works on every
                    // supported Rust; `fetch_update` is deprecated on newer releases).
                    let mut left = refuse_connections.load(Ordering::SeqCst);
                    let refuse = loop {
                        let Some(next) = left.checked_sub(1) else {
                            break false;
                        };
                        match refuse_connections.compare_exchange(
                            left,
                            next,
                            Ordering::SeqCst,
                            Ordering::SeqCst,
                        ) {
                            Ok(_) => break true,
                            Err(current) => left = current,
                        }
                    };
                    if refuse {
                        refused_connections.fetch_add(1, Ordering::SeqCst);
                        drop(socket);
                        continue;
                    }
                    connections.fetch_add(1, Ordering::SeqCst);
                    let broadcast = reports.clone();
                    let processing = processing.clone();
                    let (acceptor, mut reports, requests, disconnects, credentials) = (
                        acceptor.clone(),
                        reports.subscribe(),
                        requests.clone(),
                        disconnects.clone(),
                        credentials.clone(),
                    );
                    let (authorization, lose_reply, ready, commands, live, broadcast, no_state) = (
                        authorization.clone(),
                        lose_reply.clone(),
                        ready.clone(),
                        commands.clone(),
                        live.clone(),
                        broadcast,
                        no_state.clone(),
                    );
                    let wrong_sequence = wrong_sequence.clone();
                    let repeat_report = repeat_report.clone();
                    let reject_login = reject_login.clone();
                    let hold_login = hold_login.clone();
                    let withhold_control_reply = withhold_control_reply.clone();
                    let hold_reply = hold_reply.clone();
                    let entered = entered.clone();
                    let release = release.clone();
                    let stall_reply = stall_reply.clone();
                    let task = tokio::spawn(async move {
                        let Ok(mut socket) = acceptor.accept(socket).await else {
                            return;
                        };
                        let mut buffer = BytesMut::new();
                        let mut ignore_ping = false;
                        // Like a real broker, publish reports only after the client subscribes.
                        let mut subscribed = false;
                        let mut held_reply = None;
                        loop {
                            tokio::select! {
                                () = release.notified(), if held_reply.is_some() => {
                                    if let Some(reply) = held_reply.take() {
                                        if send(&mut socket, reply).await.is_err() { return; }
                                    }
                                }

                                result = reports.recv(), if subscribed => {
                                    let Ok(value) = result else { return; };
                                    if value.is_null() { return; }
                                    if value.get("test_ignore_ping").is_some() { ignore_ping = true; continue; }
                                    if let Some(delta) = value.get("print").and_then(serde_json::Value::as_object) {
                                        let mut state = live.lock().await;
                                        for (key, field) in delta {
                                            state["print"].as_object_mut().unwrap().insert(key.clone(), field.clone());
                                        }
                                    }
                                    if send(&mut socket, Packet::Publish(Publish::new("device/TESTSERIAL/report", QoS::AtMostOnce, value.to_string()))).await.is_err() { return; }
                                }
                                packet = read(&mut socket, &mut buffer) => {
                                    let Ok(packet) = packet else { return; };
                                    let reply = match packet {
                                        Packet::Connect(c) => {
                                            credentials.fetch_add(1, Ordering::SeqCst);
                                            if hold_login.load(Ordering::SeqCst) {
                                                // Drain until the timed-out client closes; never acknowledge CONNECT.
                                                let _ = tokio::io::copy(&mut socket, &mut tokio::io::sink()).await;
                                                return;
                                            }
                                            let ok = !reject_login.load(Ordering::SeqCst) && c.login.is_some_and(|l| l.username == "bblp" && l.password == "test-access");
                                            Packet::ConnAck(ConnAck::new(if ok { ConnectReturnCode::Success } else { ConnectReturnCode::BadUserNamePassword }, false))
                                        }
                                        Packet::Subscribe(s) => {
                                            assert_eq!(s.filters.len(), 1);
                                            assert_eq!(s.filters[0].path, "device/TESTSERIAL/report");
                                            subscribed = true;
                                            Packet::SubAck(SubAck::new(s.pkid, vec![SubscribeReasonCode::Success(QoS::AtMostOnce)]))
                                        }
                                        Packet::Publish(p) => {
                                            assert_eq!(p.topic, "device/TESTSERIAL/request");
                                            let value: serde_json::Value = serde_json::from_slice(&p.payload).unwrap();
                                            if value.get("pushing").is_some() {
                                                assert_eq!(value, serde_json::json!({"pushing":{"command":"pushall","sequence_id":"0","version":1,"push_target":1}}));
                                                requests.fetch_add(1, Ordering::SeqCst);
                                                let mut state = live.lock().await.clone();
                                                if ready.load(Ordering::SeqCst) { state["print"]["print_error"] = serde_json::json!(0); }
                                                Packet::Publish(Publish::new("device/TESTSERIAL/report", QoS::AtMostOnce, state.to_string()))
                                            } else {
                                                commands.lock().await.push(value.clone());
                                                if withhold_control_reply.load(Ordering::SeqCst) { continue; }
                                                if let Some(partial) = *stall_reply.lock().await {
                                                    if partial {
                                                        socket.write_all(&[0x30, 100, 0]).await.unwrap();
                                                    }
                                                    std::future::pending::<()>().await;
                                                }
                                                if p.qos == QoS::AtLeastOnce && send(&mut socket, Packet::PubAck(rumqttc::mqttbytes::v4::PubAck::new(p.pkid))).await.is_err() { return; }
                                                let command = value["print"]["command"].as_str().unwrap();
                                                let mut reply = serde_json::json!({"print":{"command":command,"sequence_id":value["print"]["sequence_id"],"result":"SUCCESS"}});
                                                if wrong_sequence.load(Ordering::SeqCst) { reply["print"]["sequence_id"] = serde_json::json!("unrelated"); }
                                                if authorization.load(Ordering::SeqCst) {
                                                    reply["print"]["result"] = serde_json::json!("FAIL");
                                                    reply["print"]["reason"] = serde_json::json!("verification");
                                                } else if !no_state.load(Ordering::SeqCst) {
                                                    let mut state = live.lock().await;
                                                    state["print"]["gcode_state"] = serde_json::json!(match command { "project_file" | "resume" => "RUNNING", "pause" => "PAUSE", "stop" => "FAILED", _ => panic!("Unexpected command") });
                                                    state["print"]["print_error"] = serde_json::json!(0);
                                                    if command == "project_file" {
                                                        state["print"]["subtask_name"] = value["print"]["subtask_name"].clone();
                                                        state["print"]["gcode_start_time"] = value["print"]["sequence_id"].clone();
                                                    }
                                                    let _ = broadcast.send(state.clone());
                                                }
                                                processing.fetch_add(1, Ordering::SeqCst);
                                                if lose_reply.load(Ordering::SeqCst) { return; }
                                                Packet::Publish(Publish::new("device/TESTSERIAL/report", QoS::AtMostOnce, reply.to_string()))
                                            }
                                        }
                                        Packet::PingReq if ignore_ping => continue,
                                        Packet::PingReq => Packet::PingResp,
                                        Packet::Disconnect => { disconnects.fetch_add(1, Ordering::SeqCst); return; }
                                        _ => panic!("Unexpected MQTT packet"),
                                    };
                                    let command_reply = matches!(&reply, Packet::Publish(p) if serde_json::from_slice::<serde_json::Value>(&p.payload).ok().is_some_and(|v| v["print"]["result"].is_string()));
                                    if command_reply && hold_reply.swap(false, Ordering::SeqCst) {
                                        held_reply = Some(reply);
                                        entered.notify_one();
                                        continue;
                                    }
                                    let report = matches!(&reply, Packet::Publish(p) if p.topic.ends_with("/report"));
                                    if report && repeat_report.load(Ordering::SeqCst) {
                                        let mut bytes = BytesMut::new();
                                        reply.write(&mut bytes, 1 << 20).unwrap();
                                        let twice = bytes.repeat(2);
                                        if socket.write_all(&twice).await.is_err() { return; }
                                        continue;
                                    }
                                    if send(&mut socket, reply).await.is_err() { return; }
                                }
                            }
                        }
                    });
                    tasks.lock().await.push(task);
                }
            })
        };
        Self {
            refuse_connections,
            refused_connections,
            server,
            authorization,
            reject_login,
            hold_login,
            withhold_control_reply,
            lose_reply,
            hold_reply,
            entered,
            release,
            stall_reply,
            ready,
            no_state,
            repeat_report,
            wrong_sequence,
            commands,
            port,
            cert,
            pem,
            reports,
            connections,
            requests,
            processed,
            disconnects,
            credentials,
            tasks,
            task,
        }
    }
    pub async fn wait(counter: &AtomicUsize, n: usize) {
        let waited = tokio::time::timeout(std::time::Duration::from_secs(30), async {
            while counter.load(Ordering::SeqCst) < n {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(
            waited.is_ok(),
            "timed out waiting for {n}; the count is {}",
            counter.load(Ordering::SeqCst)
        );
    }
}
async fn read<S: tokio::io::AsyncRead + Unpin>(s: &mut S, b: &mut BytesMut) -> Result<Packet, ()> {
    loop {
        if let Ok(p) = Packet::read(b, 1 << 20) {
            return Ok(p);
        }
        if s.read_buf(b).await.map_err(|_| ())? == 0 {
            return Err(());
        }
    }
}
async fn send<S: tokio::io::AsyncWrite + Unpin>(s: &mut S, p: Packet) -> Result<(), ()> {
    let mut b = BytesMut::new();
    p.write(&mut b, 1 << 20).unwrap();
    s.write_all(&b).await.map_err(|_| ())
}
