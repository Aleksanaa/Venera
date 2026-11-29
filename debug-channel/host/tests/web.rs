#![cfg(feature = "web")]

use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::{
    io::{ErrorKind, Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

struct Server {
    child: Child,
    addr: SocketAddr,
    dir: tempfile::TempDir,
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Server {
    fn start(populate: bool) -> Self {
        Self::launch(populate, false)
    }
    fn launch(populate: bool, installed: bool) -> Self {
        let loopback = Ipv4Addr::LOCALHOST.into();
        Self::launch_on(populate, installed, loopback, loopback)
    }
    fn launch_on(populate: bool, installed: bool, bind: IpAddr, destination: IpAddr) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let assets = dir.path().join("share/venera/web");
        std::fs::create_dir_all(&assets).unwrap();
        std::fs::write(assets.join("index.html"), "<h1>History</h1>").unwrap();
        std::fs::write(assets.join("app.js"), "window.historyReady=true;").unwrap();
        if populate {
            let db = Connection::open(dir.path().join("history.db")).unwrap();
            db.execute_batch(include_str!("support/archive.sql")).unwrap();
            for (id, received, raw) in [
                (
                    "9007199254740993",
                    "2026-11-10T08:00:00Z",
                    r#"{"component":"UMD","level":"INFO","process":{"pid":42,"exe_path":"C:\\Game.exe"},"text":"first"}"#,
                ),
                (
                    "9007199254740994",
                    "2026-11-10T09:00:01+01:00",
                    r#"{"component":"umd","level":"ERROR","process":{"pid":42,"exe_path":"C:\\Game.exe"},"text":"中文 Hello","seq":18446744073709551615}"#,
                ),
                (
                    "9007199254740995",
                    "2026-11-10T08:00:02Z",
                    r#"{"component":"KMD","level":"INFO","process":{"pid":142,"exe_path":"C:\\Other.exe"},"text":"latest"}"#,
                ),
            ] {
                db.execute(
                    "INSERT INTO events(id,received_at,message) VALUES(?1,?2,?3)",
                    params![id, received, raw],
                )
                .unwrap();
            }
        }
        let listener = TcpListener::bind((bind, 0)).unwrap();
        let listen = listener.local_addr().unwrap();
        let addr = SocketAddr::new(destination, listen.port());
        drop(listener);
        let binary = env!("CARGO_BIN_EXE_venera-debug-host");
        let mut command = if installed {
            let bin_dir = dir.path().join("bin");
            std::fs::create_dir(&bin_dir).unwrap();
            let path = bin_dir.join("venera-debug-host");
            std::fs::copy(binary, &path).unwrap();
            Command::new(path)
        } else {
            Command::new(binary)
        };
        command.arg("serve");
        if !installed {
            command.arg("--assets").arg(assets);
        }
        command
            .arg("--database")
            .arg(dir.path().join("history.db"))
            .args(["--listen", &listen.to_string()])
            .args(["--max-bytes", "1048576", "--cid", "42"])
            .arg("--control")
            .arg(dir.path().join("control.sock"))
            .stdout(Stdio::null());
        if installed {
            command
                .env_remove("RUST_LOG")
                .stderr(std::fs::File::create(dir.path().join("host.log")).unwrap());
        }
        let child = command.spawn().unwrap();
        let mut server = Self { child, addr, dir };
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            assert!(server.child.try_wait().unwrap().is_none(), "server stopped");
            let ready = || -> std::io::Result<bool> {
                let mut stream = TcpStream::connect(addr)?;
                stream.set_read_timeout(Some(Duration::from_millis(100)))?;
                stream.set_write_timeout(Some(Duration::from_millis(100)))?;
                write!(stream, "GET /api/health HTTP/1.0\r\nHost: {addr}\r\n\r\n")?;
                let mut response = String::new();
                stream.read_to_string(&mut response)?;
                Ok(response
                    .split_once("\r\n\r\n")
                    .is_some_and(|(headers, body)| {
                        headers.split_whitespace().nth(1) == Some("200")
                            && serde_json::from_str::<Value>(body).ok()
                                == Some(json!({"status":"ok"}))
                    }))
            };
            if ready().unwrap_or(false) {
                break;
            }
            assert!(Instant::now() < deadline, "server startup timed out");
            sleep(Duration::from_millis(20));
        }
        Connection::open(server.dir.path().join("history.db"))
            .unwrap()
            .execute(
                "DELETE FROM events WHERE json_extract(message,'$.type')='host.started'",
                [],
            )
            .unwrap();
        server
    }
    fn get(&self, path: &str) -> (u16, String) {
        self.request("GET", path)
    }
    fn request(&self, method: &str, path: &str) -> (u16, String) {
        self.request_body(method, path, "")
    }
    fn request_body(&self, method: &str, path: &str, body: &str) -> (u16, String) {
        self.send(method,path,&format!("Host: {}\r\n",self.addr),body)
    }
    fn request_with_headers(&self, method: &str, path: &str, headers: &str) -> (u16, String) {
        self.send(method,path,headers,"")
    }
    fn send(&self,method:&str,path:&str,headers:&str,body:&str)->(u16,String){
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut stream = loop {
            match TcpStream::connect(self.addr) {
                Ok(stream) => break stream,
                Err(error)
                    if error.kind() == ErrorKind::ConnectionRefused
                        && Instant::now() < deadline =>
                {
                    sleep(Duration::from_millis(20));
                }
                Err(error) => panic!("HTTP connection to {} failed: {error}", self.addr),
            }
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        write!(
            stream,
            "{method} {path} HTTP/1.0\r\n{headers}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()
        )
        .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        (
            headers.split_whitespace().nth(1).unwrap().parse().unwrap(),
            body.to_owned(),
        )
    }
    fn json(&self, path: &str) -> Value {
        let (status, body) = self.get(path);
        assert_eq!(status, 200, "{body}");
        serde_json::from_str(&body).unwrap()
    }
    fn ids(&self, query: &str) -> Vec<String> {
        self.json(&format!("/api/events{query}"))["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["id"].as_str().unwrap().to_owned())
            .collect()
    }
}

#[test]
fn following_reconciles_gap_ids_in_the_requested_window() {
    let server = Server::start(false);
    let db = Connection::open(server.dir.path().join("history.db")).unwrap();
    db.execute_batch(r#"INSERT INTO events(id,received_at,message,journal_id) VALUES
      (100,'2026-11-11T00:00:00Z','{"reason":"retention_expired","first_position":"1","last_position":"6"}','a'),
      (101,'2026-11-11T00:00:00Z','{"reason":"retention_expired","first_position":"1","last_position":"2"}','b');"#).unwrap();
    // The diagnostic carries the same message as the synthetic gap.
    db.execute_batch("INSERT INTO events(id,received_at,message) SELECT 99,received_at,message FROM events WHERE id=100").unwrap();
    let page = server.json("/api/events");
    assert_eq!(page["next_id"], "101");
    assert_eq!(server.json("/api/events/99"), page["events"][0]);
    assert_eq!(server.json("/api/events/100"), page["events"][1]);
    for page in [page, server.json("/api/events?after=98"), server.json("/api/events?before=102")] {
        let rows = page["events"].as_array().unwrap();
        assert_eq!(rows[0]["id"], "99");
        assert_eq!(rows[0]["message"], rows[1]["message"]);
        assert!(rows[0].get("managed_gap").is_none());
        assert_eq!(rows[1]["id"], "100");
        assert_eq!(rows[1]["managed_gap"], true);
    }
    db.execute_batch("DELETE FROM events WHERE id=100; INSERT INTO events(received_at,message) VALUES('2026-11-11T00:00:00Z','{}')").unwrap();
    let updates = server.json("/api/events?after=101&gap_window=100:101&q=nomatch");
    assert_eq!(updates["retained_gaps"], json!(["101"]));
    assert_eq!(updates["next_id"], "102");

    let follow = |ids: Value| server.request_body("POST", "/api/events/follow?after=101&q=nomatch",
        &json!({"gap_ids": ids}).to_string());
    let (status, body) = follow(json!(["100", "101", "9007199254740993"]));
    assert_eq!(status, 200, "{body}");
    let page: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(page["removed_gaps"], json!(["100", "9007199254740993"]));
    assert_eq!(page["events"], json!([]));
    assert_eq!(page["next_id"], "102");
    assert_eq!(follow(json!(vec!["101"; 5002])).0, 400);
    assert_eq!(follow(json!(["2.5"])).0, 400);
}

#[test]
fn dashboard_routes_require_the_exact_listener_authority() {
    let server = Server::start(false);
    for (path, body) in [
        ("/", "<h1>History</h1>"),
        ("/api/health", r#"{"status":"ok"}"#),
    ] {
        for host in [
            server.addr.to_string(),
            format!("LOCALHOST:{}", server.addr.port()),
        ] {
            assert_eq!(
                server.request_with_headers("GET", path, &format!("Host: {host}\r\n")),
                (200, body.into())
            );
        }
        for headers in [
            format!("Host: dashboard.invalid:{}\r\n", server.addr.port()),
            format!("Host: 127.0.0.2:{}\r\n", server.addr.port()),
            "Host: 127.0.0.1:0\r\n".into(),
            "Host: localhost:65536\r\n".into(),
            "Host: localhost\r\n".into(),
            String::new(),
            format!("Host: {}\r\nHost: {}\r\n", server.addr, server.addr),
        ] {
            assert_eq!(
                server.request_with_headers("GET", path, &headers),
                (400, r#"{"error":"Invalid dashboard authority"}"#.into()),
                "{path}: {headers:?}"
            );
        }
    }
    let absolute = format!("http://dashboard.invalid:{}/api/health", server.addr.port());
    assert_eq!(
        server.get(&absolute),
        (400, r#"{"error":"Invalid dashboard authority"}"#.into())
    );
}

#[test]
fn wildcard_listener_uses_the_connections_local_destination() {
    let server = Server::launch_on(
        false,
        false,
        Ipv4Addr::UNSPECIFIED.into(),
        Ipv4Addr::new(127, 0, 0, 2).into(),
    );
    assert_eq!(
        server.get("/app.js"),
        (200, "window.historyReady=true;".into())
    );
    let localhost = format!("Host: localhost:{}\r\n", server.addr.port());
    assert_eq!(
        server.request_with_headers("GET", "/api/health", &localhost),
        (200, r#"{"status":"ok"}"#.into())
    );
    for host in ["127.0.0.1", "0.0.0.0", "dashboard.invalid"] {
        let headers = format!("Host: {host}:{}\r\n", server.addr.port());
        assert_eq!(
            server.request_with_headers("GET", "/api/health", &headers),
            (400, r#"{"error":"Invalid dashboard authority"}"#.into()),
            "{host}"
        );
    }
}

#[test]
fn installed_host_serves_its_bundled_dashboard() {
    let server = Server::launch(false, true);
    assert_eq!(server.get("/"), (200, "<h1>History</h1>".into()));
    let log = std::fs::read_to_string(server.dir.path().join("host.log")).unwrap();
    assert!(log.contains(&format!("http://{}/", server.addr)), "{log}");
}

#[test]
fn live_endpoints_report_offline_guest() {
    let server = Server::start(false);
    let connection = server.json("/api/connection");
    assert_eq!(connection["transport"], "VirtIO socket");
    assert_eq!(connection["target"], "CID 42:49152");
    assert_eq!(connection["connected"], false);
    assert_eq!(connection["ready"], false);
    assert!(connection["history"]["state"].is_string());
    let report = server.json("/api/system-info");
    assert_eq!(report["ok"], false);
    assert_eq!(report["request_id"], "web");
    assert_eq!(report["error"]["message"], "not_ready");
}

#[test]
fn history_pages_filters_and_details_over_http() {
    let server = Server::start(true);
    assert_eq!(server.json("/api/health"), json!({"status":"ok"}));
    assert_eq!(
        server.ids("?limit=2"),
        ["9007199254740994", "9007199254740995"]
    );
    assert_eq!(
        server.ids("?before=9007199254740995&limit=1"),
        ["9007199254740994"]
    );
    assert_eq!(
        server.ids("?after=9007199254740993&limit=1"),
        ["9007199254740994"]
    );
    assert_eq!(
        server.ids("?component=UmD"),
        ["9007199254740993", "9007199254740994"]
    );
    assert_eq!(server.ids("?level=error"), ["9007199254740994"]);
    assert_eq!(
        server.ids("?program=gAME.ExE"),
        ["9007199254740993", "9007199254740994"]
    );
    assert_eq!(
        server.ids("?program=42"),
        ["9007199254740993", "9007199254740994"]
    );
    assert_eq!(
        server.ids("?q=hELLo&component=UMD&level=error&program=42"),
        ["9007199254740994"]
    );
    assert_eq!(server.ids("?q=hELLo&component=KMD"), Vec::<String>::new());
    assert_eq!(
        server.ids("?from=2026-11-10T09:00:01%2B01:00&until=2026-11-10T08:00:02Z"),
        ["9007199254740994"]
    );
    let result = server.json("/api/events?component=UMD&limit=1");
    assert_eq!(result["oldest_id"], "9007199254740993");
    assert_eq!(result["latest_id"], "9007199254740995");
    let detail = server.json("/api/events/9007199254740994");
    assert_eq!(detail["id"], "9007199254740994");
    assert_eq!(detail["received_at"], "2026-11-10T09:00:01+01:00");
    assert_eq!(
        detail["raw_message"],
        r#"{"component":"umd","level":"ERROR","process":{"pid":42,"exe_path":"C:\\Game.exe"},"text":"中文 Hello","seq":18446744073709551615}"#
    );
    assert_eq!(detail["message"]["text"], "中文 Hello");
    let db = Connection::open(server.dir.path().join("history.db")).unwrap();
    db.execute("INSERT INTO events(id,received_at,message) VALUES(9007199254740996,'2026-11-10T08:00:03Z','{\"text\":\"arrival\"}')", []).unwrap();
    assert_eq!(server.ids("?after=9007199254740995"), ["9007199254740996"]);
}

#[test]
fn export_keeps_literal_numbers_and_static_routes_serve_assets() {
    let server = Server::start(true);
    let (status, body) = server.request("POST", "/api/events");
    assert_eq!(status, 405);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({"error":"Method not supported"})
    );
    let (status, body) = server.get("/api/export?component=UMD&level=error&program=game&q=HELLO&from=2026-11-10T08:00:01Z&until=2026-11-10T09:00:02%2B01:00");
    assert_eq!(status, 200);
    assert_eq!(body, "{\"received_at\":\"2026-11-10T09:00:01+01:00\",\"message\":{\"component\":\"umd\",\"level\":\"ERROR\",\"process\":{\"pid\":42,\"exe_path\":\"C:\\\\Game.exe\"},\"text\":\"中文 Hello\",\"seq\":18446744073709551615}}\n");
    assert_eq!(
        server.get("/app.js"),
        (200, "window.historyReady=true;".into())
    );
    assert_eq!(server.get("/history"), (200, "<h1>History</h1>".into()));
    for path in ["/api/unknown", "/api/events/1"] {
        let (status, body) = server.get(path);
        assert_eq!(status, 404);
        assert!(serde_json::from_str::<Value>(&body).unwrap()["error"].is_string());
    }
    for path in [
        "/api/events?limit=0",
        "/api/events?limit=1001",
        "/api/events?before=x",
        "/api/events?before=1&after=2",
        "/api/events?from=yesterday",
        "/api/export?from=2026-11-11T00:00:00Z&until=2026-11-10T00:00:00Z",
    ] {
        let (status, body) = server.get(path);
        assert_eq!(status, 400, "{path}: {body}");
        assert!(serde_json::from_str::<Value>(&body).unwrap()["error"].is_string());
    }
}

#[test]
fn fresh_history_is_available_after_health() {
    let server = Server::start(false);
    assert_eq!(
        server.json("/api/events"),
        json!({"events":[],"changes":[],"next_id":"0","oldest_id":null,"latest_id":null})
    );
    assert_eq!(server.get("/api/export"), (200, String::new()));
    assert_eq!(server.get("/api/events/1").0, 404);
}

#[test]
fn mixed_history_filters_projection_and_exports_rpc_notifications() {
    let server = Server::start(true);
    let db = Connection::open(server.dir.path().join("history.db")).unwrap();
    let raw = "{\n \"jsonrpc\": \"2.0\", \"method\": \"log\", \"params\": {\"stream_id\":\"stream\",\"seq\":\"18446744073709551615\",\"observed_at\":\"2026-11-10T08:00:01Z\",\"source\":\"driver\",\"component\":\"UMD\",\"level\":\"ERROR\",\"raw_level\":\"error\",\"counter\":18446744073709551615,\"text\":\"中文  🙂\\nnext\"} }";
    db.execute(
        "INSERT INTO events(id,received_at,message,raw_message) VALUES(9007199254740996,'2026-11-10T08:00:03Z',?1,?2)",
        params![
            r#"{"component":"UMD","level":"ERROR","process":{"pid":42},"text":"projection Hello"}"#,
            raw
        ],
    )
    .unwrap();
    let detail = server.json("/api/events/9007199254740996");
    assert_eq!(detail["raw_message"], raw);
    assert_eq!(detail["message"]["text"], "projection Hello");
    assert_eq!(server.ids("?q=projection"), ["9007199254740996"]);
    db.execute(
        "INSERT INTO events(id,received_at,message,raw_message,revision_target) VALUES(9007199254740997,'2026-11-10T08:00:04Z','{\"major\":1,\"type\":\"attribution_revision\"}','{\"type\":\"attribution_revision\"}','1')",
        [],
    )
    .unwrap();
    let (status, unfiltered) = server.get("/api/export");
    assert_eq!(status, 200);
    assert!(
        unfiltered
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .all(|row| row["message"]["type"] != "attribution_revision")
    );
    let (status, body) = server.get("/api/export?component=UMD&level=error&program=42&q=HELLO");
    assert_eq!(status, 200);
    let rows: Vec<Value> = body
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        rows,
        vec![
            json!({"received_at":"2026-11-10T09:00:01+01:00","message":{"component":"umd","level":"ERROR","process":{"pid":42,"exe_path":"C:\\Game.exe"},"text":"中文 Hello","seq":18446744073709551615u64}}),
            json!({"received_at":"2026-11-10T08:00:03Z","message":{"jsonrpc":"2.0","method":"log","params":{"stream_id":"stream","seq":"18446744073709551615","observed_at":"2026-11-10T08:00:01Z","source":"driver","component":"UMD","level":"ERROR","raw_level":"error","counter":18446744073709551615u64,"text":"中文  🙂\nnext"}}}),
        ]
    );
    assert!(body.contains("\"counter\":18446744073709551615"));
}
