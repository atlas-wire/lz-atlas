use lz_atlas::{
    Key, Network,
    hash::keccak256,
    json::*,
    store,
    wire::{self, hex},
};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::{fs::PermissionsExt, net::UnixListener},
    process::{Command, Stdio},
};

fn read_http(s: &TcpStream) -> J {
    let mut r = BufReader::new(s);
    let mut line = String::new();
    r.read_line(&mut line).unwrap();
    let mut n = 0;
    loop {
        line.clear();
        r.read_line(&mut line).unwrap();
        if line == "\r\n" {
            break;
        }
        if let Some(len) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            n = len.trim().parse().unwrap();
        }
    }
    let mut v = vec![0; n];
    r.read_exact(&mut v).unwrap();
    parse(std::str::from_utf8(&v).unwrap()).unwrap()
}

fn write_http(s: &mut TcpStream, b: &[u8]) {
    write!(
        s,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        b.len()
    )
    .unwrap();
    s.write_all(b).unwrap();
}

fn spawn_symbol_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let body = read_http(&stream);
            let result = match body.text("method").unwrap() {
                "atlas.getSymbols" => J::Arr(vec![
                    obj([
                        ("marketId", num(4294967297)),
                        ("baseAsset", string("BTC")),
                        ("symbol", string("BTCUSDT-PERP")),
                        ("kind", string("perp")),
                        ("tickSize", string("1")),
                        ("multiplier", string("1")),
                        ("lotSize", string("0.00001")),
                        ("maxOrderSize", string("100")),
                        ("minOrderSize", string("0.00001")),
                        ("marginModePolicy", string("cross_and_isolated")),
                    ]),
                    obj([
                        ("marketId", num(4294967298)),
                        ("baseAsset", string("PEPE")),
                        ("symbol", string("1000PEPEUSDT-PERP")),
                        ("kind", string("perp")),
                        ("tickSize", string("0.01")),
                        ("multiplier", string("1000")),
                        ("lotSize", string("1")),
                        ("maxOrderSize", string("1000000")),
                        ("minOrderSize", string("1")),
                        ("marginModePolicy", string("cross_and_isolated")),
                    ]),
                ]),
                other => panic!("unexpected {other}"),
            };
            let reply = obj([
                ("jsonrpc", string("2.0")),
                ("id", body.field("id").unwrap().clone()),
                ("result", result),
            ]);
            write_http(&mut stream, dump(&reply).as_bytes());
        }
    });
    host
}

#[test]
fn cli_reports_refused_or_unknown_on_the_correct_lane() {
    let home = std::env::temp_dir().join(format!("atlas-cli-{}", std::process::id()));
    store::dir(&home).unwrap();
    let account = "1111111111111111111111111111111111111111";
    for (action, code, status, exit) in [
        ("buy", 62, "refused", 2),
        ("cancel", 44, "refused", 2),
        ("sell", -10010, "unresolved", 3),
    ] {
        let client = lz_atlas::Client::new(
            Network::Testnet,
            wire::bytes(&format!("0x{account}")).unwrap(),
            home.clone(),
        );
        let path = lz_atlas::session::socket_path(&client, action == "cancel");
        store::dir(path.parent().unwrap()).unwrap();
        let listener = UnixListener::bind(&path).unwrap();
        let worker = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&conn).read_line(&mut line).unwrap();
            assert_eq!(parse(&line).unwrap().text("action").unwrap(), action);
            let reply = obj([
                ("status", string(status)),
                ("error", obj([("code", json_i64(code))])),
                ("result", J::Null),
            ]);
            writeln!(conn, "{}", dump(&reply)).unwrap();
        });
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_lz-atlas"));
        cmd.env("ATLAS_HOME", &home)
            .env_remove("ATLAS_SESSION")
            .env("ATLAS_ACCOUNT", format!("0x{account}"))
            .env("ATLAS_NETWORK", "testnet")
            .env("NO_PROXY", "127.0.0.1,localhost")
            .env("no_proxy", "127.0.0.1,localhost")
            .arg(action);
        if action == "cancel" {
            cmd.args([
                "BTC-PERP",
                "--client-id",
                "0x11111111111111111111111111111111",
            ]);
        } else {
            cmd.args(["0.01", "BTC-PERP"]);
        }
        let output = cmd.output().unwrap();
        worker.join().unwrap();
        assert_eq!(output.status.code(), Some(exit));
        let reply = parse(std::str::from_utf8(&output.stdout).unwrap()).unwrap();
        assert_eq!(
            reply
                .field("error")
                .unwrap()
                .field("code")
                .unwrap()
                .as_i64(),
            Some(code)
        );
        std::fs::remove_file(path).unwrap();
    }
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn mcp_protocol_and_guards() {
    let host = spawn_symbol_server();
    let home = std::env::temp_dir().join(format!("atlas-mcp-{}", std::process::id()));
    store::dir(&home).unwrap();
    let run_mcp = |envs: &[(&str, &str)], inputs: &[&str]| -> Vec<J> {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_lz-atlas"));
        cmd.arg("mcp")
            .env("ATLAS_HOME", &home)
            .env(
                "ATLAS_ACCOUNT",
                "0x1111111111111111111111111111111111111111",
            )
            .env("ATLAS_NETWORK", "testnet")
            .env("ATLAS_API_URL", &host)
            .env("ATLAS_WS_URL", "ws://127.0.0.1:1")
            .env("NO_PROXY", "127.0.0.1,localhost")
            .env("no_proxy", "127.0.0.1,localhost")
            .env_remove("ATLAS_MCP_READ_ONLY")
            .env_remove("ATLAS_MCP_MAX_NOTIONAL")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        for (k, v) in envs {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().unwrap();
        {
            let mut stdin = child.stdin.take().unwrap();
            for line in inputs {
                writeln!(stdin, "{line}").unwrap();
            }
        }
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(|l| parse(l).unwrap())
            .collect()
    };

    let replies = run_mcp(
        &[],
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"buy","arguments":{"market":"BTC-PERP","quantity":"0.01","dryRun":true}}}"#,
        ],
    );
    assert_eq!(replies.len(), 4);
    assert_eq!(
        replies[0]
            .field("result")
            .unwrap()
            .text("protocolVersion")
            .unwrap(),
        "2025-03-26"
    );
    assert_eq!(replies[1].field("id").unwrap(), &J::Null);
    assert_eq!(replies[2].field("id").unwrap(), &num(2));
    assert_eq!(
        replies[2]
            .field("result")
            .unwrap()
            .field("tools")
            .unwrap()
            .array()
            .unwrap()
            .len(),
        5
    );
    assert_eq!(
        replies[3]
            .field("result")
            .unwrap()
            .field("isError")
            .unwrap(),
        &J::Bool(false)
    );
    let preview = parse(
        replies[3]
            .field("result")
            .unwrap()
            .field("content")
            .unwrap()
            .array()
            .unwrap()[0]
            .text("text")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(preview.text("status").unwrap(), "preview");
    assert_eq!(preview.number("builderFeeBps").unwrap(), 0);

    let ro = run_mcp(
        &[("ATLAS_MCP_READ_ONLY", "1")],
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"buy","arguments":{"market":"BTC-PERP","quantity":"0.01"}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"buy","arguments":{"market":"BTC-PERP","quantity":"0.01","dryRun":true}}}"#,
        ],
    );
    assert_eq!(
        ro[0].field("result").unwrap().field("isError").unwrap(),
        &J::Bool(true)
    );
    assert_eq!(
        ro[1].field("result").unwrap().field("isError").unwrap(),
        &J::Bool(false)
    );

    let cap = run_mcp(
        &[("ATLAS_MCP_MAX_NOTIONAL", "500")],
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"buy","arguments":{"market":"BTC-PERP","quantity":"0.01"}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"buy","arguments":{"market":"BTC-PERP","quantity":"0.01","limit":"95000"}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"buy","arguments":{"market":"BTC-PERP","quantity":"0.005","limit":"95000","dryRun":true}}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"buy","arguments":{"market":"1000PEPEUSDT-PERP","quantity":"10","limit":"0.1"}}}"#,
        ],
    );
    assert_eq!(
        cap[0].field("result").unwrap().field("isError").unwrap(),
        &J::Bool(true)
    );
    assert_eq!(
        cap[1].field("result").unwrap().field("isError").unwrap(),
        &J::Bool(true)
    );
    assert_eq!(
        cap[2].field("result").unwrap().field("isError").unwrap(),
        &J::Bool(false)
    );
    assert_eq!(
        cap[3].field("result").unwrap().field("isError").unwrap(),
        &J::Bool(true)
    );

    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn json_cli_mode_executes_and_previews() {
    let host = spawn_symbol_server();
    let home = std::env::temp_dir().join(format!("atlas-json-{}", std::process::id()));
    store::dir(&home).unwrap();

    let run_json = |payload: &str| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_lz-atlas"))
            .arg("json")
            .env("ATLAS_HOME", &home)
            .env(
                "ATLAS_ACCOUNT",
                "0x1111111111111111111111111111111111111111",
            )
            .env("ATLAS_NETWORK", "testnet")
            .env("ATLAS_API_URL", &host)
            .env("ATLAS_WS_URL", "ws://127.0.0.1:1")
            .env("NO_PROXY", "127.0.0.1,localhost")
            .env("no_proxy", "127.0.0.1,localhost")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };

    let ok = run_json(
        r#"{"version":1,"request":{"action":"buy","market":"BTC-PERP","quantity":"0.01","dryRun":true}}"#,
    );
    assert!(ok.status.success());
    let j = parse(std::str::from_utf8(&ok.stdout).unwrap()).unwrap();
    assert_eq!(j.text("status").unwrap(), "preview");
    assert_eq!(j.number("builderFeeBps").unwrap(), 0);

    let bad = run_json(r#"{"version":2,"request":{"action":"positions"}}"#);
    assert_eq!(bad.status.code(), Some(1));

    let insecure = Command::new(env!("CARGO_BIN_EXE_lz-atlas"))
        .arg("version")
        .env("ATLAS_HOME", &home)
        .env("ATLAS_API_URL", "http://example.com")
        .output()
        .unwrap();
    assert_eq!(insecure.status.code(), Some(1));

    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn post_send_disk_write_failure_exits_3() {
    let home = std::env::temp_dir().join(format!("atlas-diskfail-{}", std::process::id()));
    store::dir(&home).unwrap();
    let pw = home.join("pass");
    store::save(&pw, b"ephemeral-test-only").unwrap();
    let mut key = Key::generate().unwrap();
    let inst = key.address().unwrap();
    let account = [0x22; 20];
    let acct_dir = home.join("43003").join(hex(&account));
    store::save(
        &acct_dir.join("instruction.key"),
        &key.seal(b"ephemeral-test-only").unwrap(),
    )
    .unwrap();
    let orders_dir = acct_dir.join("orders");
    store::dir(&orders_dir).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let od = orders_dir.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let body = read_http(&stream);
            let result = match body.text("method").unwrap() {
                "atlas.getVersion" => obj([(
                    "signing",
                    obj([
                        ("chainId", num(43003)),
                        (
                            "transactionDomain",
                            obj([
                                ("name", string("atlas")),
                                ("version", string("1")),
                                ("salt", string(hex(&keccak256(b"atlas")))),
                            ]),
                        ),
                    ]),
                )]),
                "atlas.getTime" => num(now),
                "atlas.getKeys" => obj([
                    ("walletAddress", string(hex(&account))),
                    ("ownerAddress", string(hex(&account))),
                    ("ownerKeyNonce", num(1)),
                    (
                        "keys",
                        J::Arr(vec![obj([
                            ("instructionKey", string(hex(&inst))),
                            (
                                "bindings",
                                J::Arr(vec![obj([
                                    ("accountAddress", string(hex(&account))),
                                    ("scope", string("INSTRUCTION_KEY_SCOPE_FULL")),
                                    ("nonceMode", string("INCREASING")),
                                    (
                                        "builderFeeCap",
                                        obj([("spotBps", string("0")), ("perpBps", string("0"))]),
                                    ),
                                ])]),
                            ),
                        ])]),
                    ),
                ]),
                "atlas.getSymbols" => J::Arr(vec![
                    obj([
                        ("marketId", num(4294967297)),
                        ("baseAsset", string("BTC")),
                        ("symbol", string("BTCUSDT-PERP")),
                        ("kind", string("perp")),
                        ("tickSize", string("1")),
                        ("multiplier", string("1")),
                        ("lotSize", string("0.00001")),
                        ("maxOrderSize", string("100")),
                        ("minOrderSize", string("0.00001")),
                        ("marginModePolicy", string("cross_and_isolated")),
                    ]),
                    obj([
                        ("marketId", num(4294967298)),
                        ("baseAsset", string("PEPE")),
                        ("symbol", string("1000PEPEUSDT-PERP")),
                        ("kind", string("perp")),
                        ("tickSize", string("0.01")),
                        ("multiplier", string("1000")),
                        ("lotSize", string("1")),
                        ("maxOrderSize", string("1000000")),
                        ("minOrderSize", string("1")),
                        ("marginModePolicy", string("cross_and_isolated")),
                    ]),
                ]),
                "atlas.sendRawTransaction" => {
                    std::fs::set_permissions(&od, std::fs::Permissions::from_mode(0o500)).unwrap();
                    let raw_hex = body.field("params").unwrap().array().unwrap()[0]
                        .as_str()
                        .unwrap();
                    let raw = wire_decode(raw_hex);
                    let tx = &raw[2..raw.len() - 66];
                    obj([
                        ("type", string("placeOrderAccepted")),
                        ("txId", string(hex(&wire::opaque(tx)))),
                        ("filledSize", string("0.01")),
                        ("leavesQty", string("0")),
                    ])
                }
                "atlas.getTransactions" => obj([("rows", J::Arr(vec![]))]),
                "atlas.getTransactionReceipt" => J::Null,
                other => panic!("unexpected {other}"),
            };
            let reply = obj([
                ("jsonrpc", string("2.0")),
                ("id", body.field("id").unwrap().clone()),
                ("result", result),
            ]);
            write_http(&mut stream, dump(&reply).as_bytes());
        }
    });

    let output = Command::new(env!("CARGO_BIN_EXE_lz-atlas"))
        .args(["buy", "0.01", "BTC-PERP"])
        .env("ATLAS_HOME", &home)
        .env("ATLAS_PASSWORD_FILE", &pw)
        .env("ATLAS_ACCOUNT", hex(&account))
        .env("ATLAS_NETWORK", "testnet")
        .env("ATLAS_SESSION", "0")
        .env("ATLAS_API_URL", &host)
        .env("ATLAS_WS_URL", "ws://127.0.0.1:1")
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env("no_proxy", "127.0.0.1,localhost")
        .output()
        .unwrap();

    let _ = std::fs::set_permissions(&orders_dir, std::fs::Permissions::from_mode(0o700));
    let _ = std::fs::remove_dir_all(&home);

    assert_eq!(
        output.status.code(),
        Some(3),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let reply = parse(std::str::from_utf8(&output.stdout).unwrap()).unwrap();
    assert_eq!(reply.text("status").unwrap(), "unresolved");
}

fn wire_decode(s: &str) -> Vec<u8> {
    s.as_bytes()[2..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}
