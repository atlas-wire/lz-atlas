use crate::{
    hash::keccak256,
    json::*,
    wire::{bytes, hex},
    *,
};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    process::Command,
};
#[path = "session.rs"]
mod session_tests;
#[test]
fn signed_execution_recovery() {
    if let Ok(host) = std::env::var("ATLAS_SIGNAL_FIXTURE") {
        let mut c = Client::new(
            Network::Testnet,
            bytes(&std::env::var("ATLAS_SIGNAL_ACCOUNT").unwrap()).unwrap(),
            store::root().unwrap(),
        );
        assert!(host.starts_with("http://127.0.0.1:"));
        let ws = c.ws_host().to_owned();
        c.set_urls(&host, &ws).unwrap();
        session::run_cli(c, true).unwrap();
        return;
    }
    if std::env::var_os("ATLAS_FIXTURE_CHILD").is_none() {
        let p = std::path::Path::new("/tmp").join(hex(&native::random::<8>().unwrap()));
        store::dir(&p).unwrap();
        let pw = p.join("pass");
        store::save(&pw, b"ephemeral-test-only").unwrap();
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "scenarios::signed_execution_recovery",
                "--nocapture",
            ])
            .env_remove("ATLAS_SESSION")
            .env("ATLAS_ACCESS_CHECK", "/usr/bin/false")
            .env("ATLAS_CANCEL_ACCESS_CHECK", "/usr/bin/true")
            .env_remove("ATLAS_REBATE_POLICY_URL")
            .env("ATLAS_HOME", &p)
            .env("ATLAS_PASSWORD_FILE", pw)
            .env("ATLAS_FIXTURE_CHILD", "yes")
            .env("NO_PROXY", "127.0.0.1,localhost")
            .env("no_proxy", "127.0.0.1,localhost")
            .output()
            .unwrap();
        std::fs::remove_dir_all(p).unwrap();
        assert!(
            result.status.success(),
            "{} {}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        for line in String::from_utf8_lossy(&result.stderr)
            .lines()
            .filter(|s| s.starts_with("cold submit"))
        {
            eprintln!("{line}");
        }
        return;
    }
    let owner = Key::generate().unwrap();
    let account = owner.address().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    let mut c = Client::new(Network::Testnet, account, store::root().unwrap());
    let ws = c.ws_host().to_owned();
    c.set_urls(&host, &ws).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let expected = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let txid = expected.clone();
    let fixture_root = c.home.clone();
    std::thread::spawn(move || {
        let mut bound = None;
        let mut submissions = Vec::new();
        let mut committed = BTreeMap::new();
        let mut records = BTreeMap::new();
        let mut refused = BTreeMap::new();
        let mut lag = None;
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let (path, body) = request(&stream);
            if path == "/terms" {
                respond(&mut stream, b"test terms");
                continue;
            }
            if path == "/fixture/handshake" {
                let account_address = bytes(body.text("account_address").unwrap()).unwrap();
                assert_eq!(account_address, account);
                let digest = session::handshake(
                    43003,
                    account,
                    body.number("nonce").unwrap(),
                    body.number("ts_ms").unwrap(),
                );
                assert_eq!(body.text("purpose").unwrap(), "gateway-rest/ws/v2");
                assert_eq!(body.text("chain_id").unwrap(), "43003");
                let sig: Vec<u8> = body
                    .field("signature")
                    .unwrap()
                    .array()
                    .unwrap()
                    .iter()
                    .map(|b| u8::try_from(b.as_u64().unwrap()).unwrap())
                    .collect();
                assert_eq!(
                    hex(&native::recovered(&digest, &sig.try_into().unwrap()).unwrap()),
                    *bound.as_ref().unwrap()
                );
                respond(&mut stream, b"true");
                continue;
            }
            let p = body.field("params").unwrap();
            let mut error = None;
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
                "atlas.getBuilderPayouts" => obj([
                    (
                        "rows",
                        J::Arr(vec![obj([
                            ("payoutId", string("credited-1")),
                            ("creditedAccountAddress", string(hex(&account))),
                            ("asset", string("USDT")),
                            ("assetId", num(1)),
                            ("kind", string("builder_rebate")),
                            ("amount", string("30")),
                            ("periodStart", num(1578268800000)),
                            ("periodEnd", num(1578873600000)),
                            ("paidAt", num(1578873601000)),
                        ])]),
                    ),
                    ("nextCursor", J::Null),
                ]),
                "atlas.getBuilderUsers" => obj([
                    ("periodStart", num(1578268800000)),
                    ("periodEnd", num(1578873600000)),
                    (
                        "rows",
                        J::Arr(vec![
                            obj([
                                ("walletAddress", string(hex(&[2; 20]))),
                                ("builderRebate", string("20")),
                            ]),
                            obj([
                                ("walletAddress", string(hex(&[3; 20]))),
                                ("builderRebate", string("10")),
                            ]),
                        ]),
                    ),
                    ("nextCursor", J::Null),
                ]),
                "atlas.getAssets" => J::Arr(vec![obj([
                    ("assetId", num(1)),
                    ("symbol", string("USDT")),
                    ("decimals", num(8)),
                ])]),
                "atlas.getTime" => num(now),
                "atlas.getKeys" => {
                    if let Some(ref k) = bound {
                        obj([
                            ("walletAddress", string(hex(&account))),
                            ("ownerAddress", string(hex(&account))),
                            ("ownerKeyNonce", num(1)),
                            (
                                "keys",
                                J::Arr(vec![obj([
                                    ("instructionKey", string(k)),
                                    (
                                        "bindings",
                                        J::Arr(vec![obj([
                                            ("accountAddress", string(hex(&account))),
                                            ("scope", string("INSTRUCTION_KEY_SCOPE_FULL")),
                                            ("nonceMode", string("INCREASING")),
                                            (
                                                "builderFeeCap",
                                                obj([
                                                    ("spotBps", string("0")),
                                                    ("perpBps", string("0")),
                                                ]),
                                            ),
                                        ])]),
                                    ),
                                ])]),
                            ),
                        ])
                    } else {
                        error = Some(obj([("code", json_i64(-12015))]));
                        J::Null
                    }
                }
                "atlas.getTerms" => J::Arr(vec![obj([
                    ("documentUrl", string(format!("{host}/terms"))),
                    (
                        "terms",
                        obj([
                            ("id", string("terms")),
                            ("version", string("1")),
                            ("contentHash", string(hex(&keccak256(b"test terms")))),
                        ]),
                    ),
                ])]),
                "atlas.sendWalletReadyRequest" => {
                    let a = p.array().unwrap();
                    assert_eq!(a[0].as_str(), Some("enableTrading"));
                    let raw = decode(a[1].as_str().unwrap());
                    assert_eq!(raw[0..2], [0, 17]);
                    assert_eq!(raw[63..65], [0xef, 0x2b]);
                    assert_eq!(raw[105..108], [0, 3, 0]);
                    assert_eq!(raw[107..123], [0; 16]);
                    assert_eq!(raw[123], 1);
                    bound = Some(hex(&raw[85..105]));
                    assert_eq!(a[2].array().unwrap()[1].text("label").unwrap(), "Builder");
                    obj([
                        ("type", string("enableTradingApplied")),
                        ("committed", J::Bool(true)),
                        ("stamped", J::Bool(true)),
                        ("stampedAtMs", num(now - 12000)),
                    ])
                }
                "atlas.getAccountState" => obj([("walletState", string("active"))]),
                "atlas.getPositions" => J::Arr(vec![]),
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
                        ("marketId", num(2)),
                        ("baseAsset", string("ETH")),
                        ("symbol", string("ETHUSDT")),
                        ("kind", string("spot")),
                        ("tickSize", string("1")),
                        ("multiplier", string("0.5")),
                        ("lotSize", string("0.01")),
                        ("minOrderSize", string("0.01")),
                        ("maxOrderSize", string("100")),
                        ("minOrderNotional", string("10")),
                        ("maxOrderNotional", string("20")),
                    ]),
                ]),
                "atlas.sendRawTransaction" => {
                    let raw = decode(p.array().unwrap()[0].as_str().unwrap());
                    if raw[1] == 17 {
                        let digest = txid.lock().unwrap().clone();
                        let code = &raw[63..65];
                        assert_eq!(code, [0x6e, 0x61]);
                        let (nonce, amount) = if raw[85..105] == [2; 20] {
                            (2, 14000000000000i128)
                        } else {
                            assert_eq!(raw[85..105], [3; 20]);
                            (3, 7000000000000i128)
                        };
                        assert_eq!(u64::from_be_bytes(raw[47..55].try_into().unwrap()), nonce);
                        assert_eq!(
                            i128::from_be_bytes(raw[109..125].try_into().unwrap()),
                            amount
                        );
                        let signature = raw[raw.len() - 65..].try_into().unwrap();
                        assert_eq!(
                            native::recovered(&bytes(&digest).unwrap(), &signature).unwrap(),
                            account
                        );
                        assert!(committed.insert(digest, true).is_none());
                        continue;
                    }
                    let tx = &raw[2..raw.len() - 66];
                    let d = wire::opaque(tx);
                    let sig = raw[raw.len() - 65..].try_into().unwrap();
                    let signer = native::recovered(&d, &sig).unwrap();
                    assert_eq!(hex(&signer), *bound.as_ref().unwrap());
                    assert_eq!(tx[4..24], account);
                    assert_eq!(tx[44], 1);
                    let cmd = &tx[53..];
                    let digest = hex(&d);
                    if cmd[..2] == [0xb3, 1] {
                        assert_eq!(&cmd[2..22], &account);
                        assert_eq!(tx[52], 1);
                        let seconds = u32::from_be_bytes(cmd[22..].try_into().unwrap());
                        let mut reply = obj([
                            ("type", string("cancelAllOrdersAfterApplied")),
                            ("txId", string(digest)),
                            ("receivedAtNs", num(now * 1_000_000)),
                        ]);
                        if seconds == 0 {
                            std::fs::write(fixture_root.join("disarmed"), "").unwrap();
                        } else {
                            assert_eq!(seconds, 60);
                            std::fs::write(fixture_root.join("armed"), "").unwrap();
                            if fixture_root.join("fail-heartbeat").exists() {
                                std::fs::write(fixture_root.join("heartbeat-failed"), "").unwrap();
                                error = Some(obj([("code", json_i64(-10007))]));
                            }
                            client::set(&mut reply, "deadlineNs", num((now + 60000) * 1_000_000));
                        }
                        reply
                    } else {
                        let order = &cmd[..2] == [0x61, 0xcd].as_slice();
                        let action = if order {
                            "placeOrderAccepted"
                        } else {
                            "cancelApplied"
                        };
                        assert_eq!(tx[52], if order { 0 } else { 2 });
                        let reply = obj([
                            ("type", string(action)),
                            ("txId", string(&digest)),
                            ("filledSize", string("0.01")),
                            ("leavesQty", string("0")),
                        ]);
                        if order && cmd[52] == 0 {
                            assert_eq!(cmd[61..], [1, 1, 0, 0, 0]);
                        }
                        if order && i64::from_be_bytes(cmd[44..52].try_into().unwrap()) == 4000000 {
                            refused.insert(digest, obj([("code", num(62))]));
                            continue;
                        }
                        if order && i64::from_be_bytes(cmd[44..52].try_into().unwrap()) == 3000000 {
                            error = Some(obj([("code", num(62))]));
                        } else if !order && cmd.ends_with(&[255; 16]) {
                            error = Some(obj([("code", num(44))]));
                        } else if order && cmd[52] == 1 {
                            assert_eq!(cmd[22..27], [1, 0, 0, 0, 1]);
                            assert_eq!(cmd[52..], [1, 0, 0, 0, 0]);
                            if submissions.is_empty() {
                                submissions.push(digest);
                                continue;
                            }
                            if submissions.len() == 1 {
                                assert_eq!(&submissions[0], &digest);
                                submissions.push(digest.clone());
                                committed.insert(digest.clone(), true);
                                lag = Some(digest.clone());
                                records.insert(digest, reply);
                                continue;
                            }
                        }
                        if error.is_none() {
                            committed.insert(digest.clone(), true);
                            records.insert(digest, reply.clone());
                        }
                        reply
                    }
                }
                "atlas.getTransactionReceipt" => {
                    if committed.contains_key(p.text("txId").unwrap()) {
                        obj([
                            ("txId", p.field("txId").unwrap().clone()),
                            ("status", string("committed")),
                        ])
                    } else {
                        J::Null
                    }
                }
                "atlas.getTransactions" => {
                    let id = p.get_str("txId");
                    let row = if lag.is_some() && lag.as_deref() == id {
                        lag = None;
                        None
                    } else if let Some(e) = id.and_then(|id| refused.get(id)) {
                        Some(obj([
                            ("txId", string(id.unwrap())),
                            ("status", string("completed")),
                            ("result", J::Null),
                            ("error", e.clone()),
                        ]))
                    } else {
                        id.and_then(|id| records.get(id)).map(|r| {
                            obj([
                                ("txId", r.field("txId").unwrap().clone()),
                                ("status", string("completed")),
                                ("result", r.clone()),
                                ("error", J::Null),
                            ])
                        })
                    };
                    obj([("rows", J::Arr(row.into_iter().collect()))])
                }
                "atlas.getLedger" => obj([("coveredThrough", num(0))]),
                other => panic!("unexpected {other}"),
            };
            let response = obj([
                ("jsonrpc", string("2.0")),
                ("id", body.field("id").unwrap().clone()),
                if let Some(e) = error {
                    ("error", e)
                } else {
                    ("result", result)
                },
            ]);
            respond(&mut stream, dump(&response).as_bytes());
        }
    });
    let plan = c.init(Some([9; 20])).unwrap();
    assert_eq!(
        plan.field("rebatePolicy")
            .unwrap()
            .number("userBps")
            .unwrap(),
        7000
    );
    let sig = owner
        .sign(&bytes(plan.text("txId").unwrap()).unwrap())
        .unwrap();
    let active = c.init_submit(Some(&hex(&sig))).unwrap();
    assert_eq!(active.field("bindingVerified").unwrap(), &J::Bool(true));
    assert_eq!(
        c.init(Some([9; 20])).unwrap().text("status").unwrap(),
        "bound"
    );
    let path = c.path().join("instruction.key");
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(Key::open(&std::fs::read(path).unwrap(), b"incorrect").is_err());
    assert_eq!(session::timer(&c, &c.key().unwrap(), 60).unwrap(), 60000);
    let mut o = Order::market("BTC-PERP", "0.01");
    o.intent_id = Some("stable-id".into());
    let r = o.request("buy");
    let first = c.dispatch(&r).unwrap();
    assert_eq!(first.text("status").unwrap(), "unresolved");
    let second = c.dispatch(&r).unwrap();
    assert_eq!(second.text("txId"), first.text("txId"));
    let booked = c.status("stable-id").unwrap();
    assert_eq!(booked.text("status").unwrap(), "applied");
    assert_eq!(booked.get("result"), Some(&J::Null));
    let answer = c.status("stable-id").unwrap();
    assert_eq!(answer.text("status").unwrap(), "applied");
    assert_eq!(
        answer.field("result").unwrap().text("filledSize").unwrap(),
        "0.01"
    );
    assert!(
        c.dispatch(&{
            let mut other = r.clone();
            client::set(&mut other, "quantity", string("0.02"));
            other
        })
        .is_err()
    );
    let id = bytes(answer.text("clientOrderId").unwrap()).unwrap();
    let cancel = c.cancel("BTC-PERP", id, Some("cancel-request")).unwrap();
    assert_eq!(cancel.text("status").unwrap(), "applied");
    assert_ne!(cancel.text("clientOrderId").unwrap(), hex(&id));
    let direct = c.buy(Order::market("BTC-PERP", "0.01")).unwrap();
    assert_eq!(
        direct
            .field("result")
            .unwrap()
            .as_obj()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        answer
            .field("result")
            .unwrap()
            .as_obj()
            .unwrap()
            .keys()
            .collect::<Vec<_>>()
    );
    assert_eq!(
        direct.as_obj().unwrap().keys().collect::<Vec<_>>(),
        answer.as_obj().unwrap().keys().collect::<Vec<_>>()
    );
    for (reply, code) in [
        (c.buy(Order::market("BTC-PERP", "0.03")).unwrap(), 62),
        (c.cancel("BTC-PERP", [255; 16], None).unwrap(), 44),
    ] {
        assert_eq!(reply.text("status").unwrap(), "refused");
        assert_eq!(reply.field("error").unwrap().number("code").unwrap(), code);
    }
    let recorded = c.buy(Order::market("BTC-PERP", "0.04")).unwrap();
    assert_eq!(recorded.text("status").unwrap(), "refused");
    assert_eq!(recorded.field("error").unwrap().number("code").unwrap(), 62);
    session_tests::exercise(&c);
    let mut x = Order::market("BTC-PERP", "0.1");
    x.limit = Some("95000".into());
    x.margin = Some("isolated".into());
    x.post_only = true;
    let preview = c.preview(&x.request("sell")).unwrap();
    let raw = decode(preview.text("command").unwrap());
    assert_eq!(raw[43], 1);
    assert_eq!(raw[52], 0);
    assert_eq!(raw[61..], [1, 1, 1, 0, 0, 0]);
    let mut spot = Order::market("ETHUSDT", "1");
    spot.limit = Some("40".into());
    assert!(c.preview(&spot.clone().request("buy")).is_ok());
    spot.limit = Some("41".into());
    assert!(c.preview(&spot.clone().request("buy")).is_err());
    spot.limit = Some("19".into());
    assert!(c.preview(&spot.request("buy")).is_err());
    assert!(
        c.positions()
            .unwrap()
            .field("positions")
            .unwrap()
            .array()
            .unwrap()
            .is_empty()
    );
    let manifest = c.sync_rebates("2020-01-06", "fixture-token").unwrap();
    assert_eq!(manifest.text("operator").unwrap(), "9");
    let payment = c.prepare_payment("2020-01-06", "USDT", [2; 20]).unwrap();
    let id = payment.text("paymentId").unwrap();
    *expected.lock().unwrap() = payment.text("txId").unwrap().into();
    let interrupted = c.distribute("2020-01-06", "fixture-token", |typed| {
        let d = bind::digest(typed)?;
        if hex(&d) != payment.text("txId")? {
            return Err("signer unavailable".into());
        }
        Ok(hex(&owner.sign(&d)?))
    });
    assert_eq!(interrupted.unwrap_err(), "signer unavailable");
    let result = c
        .distribute("2020-01-06", "fixture-token", |typed| {
            let d = bind::digest(typed)?;
            assert_ne!(hex(&d), payment.text("txId")?);
            *expected.lock().unwrap() = hex(&d);
            Ok(hex(&owner.sign(&d)?))
        })
        .unwrap();
    let again = c
        .distribute("2020-01-06", "fixture-token", |_| {
            panic!("signed a paid allocation twice")
        })
        .unwrap();
    assert_eq!(result, again);
    assert_eq!(
        result.field("receipts").unwrap().array().unwrap()[1]
            .text("amount")
            .unwrap(),
        "7"
    );
    let paid = result.field("receipts").unwrap().array().unwrap()[0].clone();
    assert_eq!(paid.text("status").unwrap(), "paid");
    assert_eq!(paid.text("amount").unwrap(), "14");
    assert_eq!(c.submit_payment(id, None).unwrap(), paid);
    assert_eq!(
        c.prepare_payment("2020-01-06", "USDT", [2; 20]).unwrap(),
        paid
    );
    assert_eq!(
        c.prepare_payment("2020-01-06", "USDT", [0; 20])
            .unwrap_err(),
        "zero recipient address"
    );
}

#[test]
fn architecture_and_spec_sync() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let lock = std::fs::read_to_string(root.join("Cargo.lock")).unwrap();
    let pkg_count = lock.lines().filter(|l| *l == "[[package]]").count();
    assert_eq!(pkg_count, 1);
    assert!(lock.contains("name = \"lz-atlas\""));

    let forbid_files = [
        "main.rs",
        "agent.rs",
        "bind.rs",
        "client.rs",
        "hash.rs",
        "json.rs",
        "onboarding.rs",
        "operator.rs",
        "rebates.rs",
        "session.rs",
        "store.rs",
        "wire.rs",
    ];
    for name in forbid_files {
        let src = std::fs::read_to_string(root.join("src").join(name)).unwrap();
        assert_eq!(
            src.lines().next(),
            Some("#![forbid(unsafe_code)]"),
            "missing #![forbid(unsafe_code)] at line 1 of src/{name}"
        );
    }
    let lib_src = std::fs::read_to_string(root.join("src/lib.rs")).unwrap();
    assert_eq!(lib_src.lines().next(), Some("#![deny(unsafe_code)]"));
    assert_eq!(lib_src.matches("#[allow(unsafe_code)]").count(), 2);
    assert!(lib_src.contains("#[allow(unsafe_code)]\nmod native;"));
    assert!(lib_src.contains("#[cfg(test)]\n#[allow(unsafe_code)]\n#[path = \"../tests/local/allocations.rs\"]\nmod allocations;"));

    let cargo_toml = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
    assert!(!cargo_toml.contains("[dependencies]"));
    assert!(cargo_toml.contains("overflow-checks = true"));

    for entry in std::fs::read_dir(root.join("src")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|s| s.to_str()) != Some("rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        for tok in text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
            assert!(
                tok != "f32" && tok != "f64",
                "float token {tok} in {}",
                path.display()
            );
        }
        assert_no_runtime_comments(&path, &text);
    }

    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if name == "target" || name == ".git" {
                continue;
            }
            if path.is_dir() {
                dirs.push(path);
            } else if let Ok(text) = std::fs::read_to_string(&path) {
                assert!(
                    !text.contains('\u{2014}'),
                    "Unicode em dash found in {}",
                    path.display()
                );
            }
        }
    }

    let lean = std::fs::read_to_string(root.join("proofs/Execution.lean")).unwrap();
    for forbidden in ["sorry", "admit", "axiom"] {
        assert!(
            !lean
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .any(|t| t == forbidden),
            "forbidden Lean token {forbidden} in Execution.lean"
        );
    }
    let theorems = lean.lines().filter(|l| l.starts_with("theorem ")).count();
    assert!(
        theorems >= 18,
        "expected >= 18 Lean theorems, got {theorems}"
    );
    assert!(lean.contains(&format!(
        "CHAIN_MAINNET : Nat := {}",
        Network::Mainnet.chain()
    )));
    assert!(lean.contains(&format!(
        "CHAIN_TESTNET : Nat := {}",
        Network::Testnet.chain()
    )));
    assert!(lean.contains("SCALE_QTY : Nat := 8"));
    assert!(lean.contains("SCALE_PRICE : Nat := 10"));
    assert!(lean.contains("SCALE_CASH : Nat := 12"));
    assert!(lean.contains("SCALE_FEE_BPS : Nat := 8"));
    assert!(lean.contains(&format!(
        "DEFAULT_OPERATOR_BPS : Nat := {}",
        crate::rebates::Split::default().operator_bps()
    )));
    for (name, sel) in [
        ("SEL_PLACE_ORDER", wire::SEL_PLACE_ORDER),
        ("SEL_CANCEL_ORDER", wire::SEL_CANCEL_ORDER),
        ("SEL_CANCEL_ALL_AFTER", wire::SEL_CANCEL_ALL_AFTER),
        ("SEL_TRANSFER", wire::SEL_TRANSFER),
        ("SEL_SET_INSTRUCTION_KEY", wire::SEL_SET_INSTRUCTION_KEY),
    ] {
        let val = u16::from_be_bytes(sel);
        assert!(lean.contains(&format!("{name} : Nat := 0x{val:04x}")));
    }
    let lean_refusals = extract_lean_refusals(&lean);
    assert_eq!(lean_refusals, crate::client::REFUSALS);
    assert_eq!(lean_refusals.len(), 103);
}

fn extract_lean_refusals(lean: &str) -> Vec<i64> {
    let start = lean.find("def REFUSALS : List Int := [").unwrap();
    let rest = &lean[start..];
    let open = rest.find('[').unwrap() + 1;
    let close = rest[open..].find(']').unwrap() + open;
    rest[open..close]
        .split(',')
        .map(|s| s.trim().parse::<i64>().unwrap())
        .collect()
}

fn assert_no_runtime_comments(path: &std::path::Path, text: &str) {
    let b = text.as_bytes();
    let mut i = 0;
    let mut skip_cfg_test = false;
    let mut skip_depth = 0usize;
    let mut brace_depth = 0usize;
    let mut line = 1usize;
    while i < b.len() {
        if !skip_cfg_test && b[i..].starts_with(b"#[cfg(test)]") {
            skip_cfg_test = true;
            skip_depth = brace_depth;
            i += 12;
            continue;
        }
        if b[i] == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        if b[i] == b'"' {
            i += 1;
            while i < b.len() {
                if b[i] == b'\n' {
                    line += 1;
                }
                if b[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if b[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if b[i..].starts_with(b"r#\"") {
            i += 3;
            while i + 1 < b.len() && &b[i..i + 2] != b"\"#" {
                if b[i] == b'\n' {
                    line += 1;
                }
                i += 1;
            }
            i += 2;
            continue;
        }
        if b[i] == b'\'' {
            if b.get(i + 1) == Some(&b'\\') {
                i += 2;
                while i < b.len() && b[i] != b'\'' {
                    i += 1;
                }
                i += 1;
                continue;
            } else if b.get(i + 2) == Some(&b'\'') {
                i += 3;
                continue;
            }
        }
        if b[i..].starts_with(b"//") {
            assert!(
                skip_cfg_test,
                "runtime // comment in {}:{line}",
                path.display()
            );
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b[i..].starts_with(b"/*") {
            assert!(
                skip_cfg_test,
                "runtime /* comment in {}:{line}",
                path.display()
            );
            i += 2;
            while i + 1 < b.len() && &b[i..i + 2] != b"*/" {
                if b[i] == b'\n' {
                    line += 1;
                }
                i += 1;
            }
            i += 2;
            continue;
        }
        if b[i] == b'{' {
            brace_depth += 1;
        } else if b[i] == b'}' {
            brace_depth = brace_depth.saturating_sub(1);
            if skip_cfg_test && brace_depth == skip_depth {
                skip_cfg_test = false;
            }
        } else if b[i] == b';' && skip_cfg_test && brace_depth == skip_depth {
            skip_cfg_test = false;
        }
        i += 1;
    }
}

#[test]
fn command_layouts_and_pinned_vectors() {
    if std::env::var_os("ATLAS_LAYOUT_CHILD").is_none() {
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "scenarios::command_layouts_and_pinned_vectors"])
            .env("ATLAS_LAYOUT_CHILD", "1")
            .env("NO_PROXY", "127.0.0.1,localhost")
            .env("no_proxy", "127.0.0.1,localhost")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    let home = std::env::temp_dir().join(format!("atlas-layouts-{}", std::process::id()));
    store::dir(&home).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let (_, body) = request(&stream);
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
                        ("marketId", num(2)),
                        ("baseAsset", string("ETH")),
                        ("symbol", string("ETHUSDT")),
                        ("kind", string("spot")),
                        ("tickSize", string("1")),
                        ("multiplier", string("1")),
                        ("lotSize", string("0.01")),
                        ("minOrderSize", string("0.01")),
                        ("maxOrderSize", string("100")),
                    ]),
                ]),
                other => panic!("unexpected {other}"),
            };
            let reply = obj([
                ("jsonrpc", string("2.0")),
                ("id", body.field("id").unwrap().clone()),
                ("result", result),
            ]);
            respond(&mut stream, dump(&reply).as_bytes());
        }
    });
    let account = [0x11; 20];
    let mut c = Client::new(Network::Testnet, account, home.clone());
    c.set_urls(&host, "ws://127.0.0.1:1").unwrap();

    let mut limit_cross = Order::market("BTC-PERP", "0.01");
    limit_cross.limit = Some("95000".into());
    limit_cross.post_only = true;
    let p_limit = decode(
        c.preview(&limit_cross.request("buy"))
            .unwrap()
            .text("command")
            .unwrap(),
    );
    assert_eq!(&p_limit[0..2], &wire::SEL_PLACE_ORDER);
    assert_eq!(&p_limit[2..22], &account);
    assert_eq!(&p_limit[22..27], &[1, 0, 0, 0, 1]);
    assert_eq!(p_limit[43], 0);
    assert_eq!(&p_limit[44..52], &1_000_000i64.to_be_bytes());
    assert_eq!(p_limit[52], 0);
    assert_eq!(&p_limit[53..61], &950_000_000_000_000i64.to_be_bytes());
    assert_eq!(&p_limit[61..], &[1, 1, 0, 0, 0]);

    let p_mkt = decode(
        c.preview(&Order::market("ETHUSDT", "1").request("sell"))
            .unwrap()
            .text("command")
            .unwrap(),
    );
    assert_eq!(&p_mkt[0..2], &wire::SEL_PLACE_ORDER);
    assert_eq!(&p_mkt[22..27], &[0, 0, 0, 0, 2]);
    assert_eq!(p_mkt[43], 1);
    assert_eq!(&p_mkt[52..], &[1, 0, 0, 0, 0]);

    let mut iso = Order::market("BTC-PERP", "0.02");
    iso.limit = Some("90000".into());
    iso.margin = Some("isolated".into());
    iso.reduce_only = true;
    let p_iso = decode(
        c.preview(&iso.request("sell"))
            .unwrap()
            .text("command")
            .unwrap(),
    );
    assert_eq!(&p_iso[0..2], &wire::SEL_PLACE_ORDER);
    assert_eq!(&p_iso[61..], &[0, 1, 1, 0, 1, 0]);

    let p_cancel = decode(
        c.preview(&obj([
            ("action", string("cancel")),
            ("market", string("BTC-PERP")),
            ("target", string(hex(&[0xaa; 16]))),
        ]))
        .unwrap()
        .text("command")
        .unwrap(),
    );
    assert_eq!(p_cancel.len(), 60);
    assert_eq!(&p_cancel[0..2], &wire::SEL_CANCEL_ORDER);
    assert_eq!(&p_cancel[2..22], &account);
    assert_eq!(&p_cancel[38..43], &[1, 0, 0, 0, 1]);
    assert_eq!(p_cancel[43], 1);
    assert_eq!(&p_cancel[44..60], &[0xaa; 16]);

    let mut daa = wire::SEL_CANCEL_ALL_AFTER.to_vec();
    daa.extend(account);
    daa.extend(60u32.to_be_bytes());
    assert_eq!(daa.len(), 26);
    assert_eq!(&daa[0..2], &wire::SEL_CANCEL_ALL_AFTER);

    let mut sik = wire::SEL_SET_INSTRUCTION_KEY.to_vec();
    sik.extend(account);
    sik.extend([0x22; 20]);
    sik.extend([0, 3]);
    sik.extend([0; 16]);
    sik.push(1);
    sik.extend([0x33; 32]);
    assert_eq!(sik.len(), 93);
    assert_eq!(&sik[0..2], &wire::SEL_SET_INSTRUCTION_KEY);

    let mut xfer = wire::SEL_TRANSFER.to_vec();
    xfer.extend(account);
    xfer.extend([0x44; 20]);
    xfer.extend(1u32.to_be_bytes());
    xfer.extend(500i128.to_be_bytes());
    xfer.extend([0; 64]);
    assert_eq!(xfer.len(), 126);
    assert_eq!(&xfer[0..2], &wire::SEL_TRANSFER);

    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn nonce_code_21_and_quiet_ledger_and_init_unblock() {
    if std::env::var_os("ATLAS_BOUNDARY_CHILD").is_none() {
        let p = std::env::temp_dir().join(format!(
            "atlas-bnd-{}",
            hex(&native::random::<8>().unwrap())
        ));
        store::dir(&p).unwrap();
        let pw = p.join("pass");
        store::save(&pw, b"ephemeral-test-only").unwrap();
        let out = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "scenarios::nonce_code_21_and_quiet_ledger_and_init_unblock",
            ])
            .env("ATLAS_HOME", &p)
            .env("ATLAS_PASSWORD_FILE", &pw)
            .env("ATLAS_BOUNDARY_CHILD", "1")
            .env("NO_PROXY", "127.0.0.1,localhost")
            .env("no_proxy", "127.0.0.1,localhost")
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(p);
        assert!(
            out.status.success(),
            "{} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }

    let owner = Key::generate().unwrap();
    let account = owner.address().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    let mut c = Client::new(Network::Testnet, account, store::root().unwrap());
    c.set_urls(&host, "ws://127.0.0.1:1").unwrap();

    let clock_ms = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64,
    ));
    let ledger_through = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let init_err = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let send_mode = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0));

    let cm = clock_ms.clone();
    let lt = ledger_through.clone();
    let ie = init_err.clone();
    let sm = send_mode.clone();

    std::thread::spawn(move || {
        let mut bound: Option<String> = None;
        let mut committed = BTreeMap::new();
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let (path, body) = request(&stream);
            if path == "/terms" {
                respond(&mut stream, b"test terms");
                continue;
            }
            let p = body.field("params").unwrap();
            let mut error = None;
            let now = cm.load(std::sync::atomic::Ordering::Acquire);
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
                "atlas.getTerms" => J::Arr(vec![obj([
                    ("documentUrl", string(format!("{host}/terms"))),
                    (
                        "terms",
                        obj([
                            ("id", string("terms")),
                            ("version", string("1")),
                            ("contentHash", string(hex(&keccak256(b"test terms")))),
                        ]),
                    ),
                ])]),
                "atlas.getKeys" => {
                    if let Some(ref k) = bound {
                        obj([
                            ("walletAddress", string(hex(&account))),
                            ("ownerAddress", string(hex(&account))),
                            ("ownerKeyNonce", num(1)),
                            (
                                "keys",
                                J::Arr(vec![obj([
                                    ("instructionKey", string(k)),
                                    (
                                        "bindings",
                                        J::Arr(vec![obj([
                                            ("accountAddress", string(hex(&account))),
                                            ("scope", string("INSTRUCTION_KEY_SCOPE_FULL")),
                                            ("nonceMode", string("INCREASING")),
                                            (
                                                "builderFeeCap",
                                                obj([
                                                    ("spotBps", string("0")),
                                                    ("perpBps", string("0")),
                                                ]),
                                            ),
                                        ])]),
                                    ),
                                ])]),
                            ),
                        ])
                    } else {
                        error = Some(obj([("code", json_i64(-12015))]));
                        J::Null
                    }
                }
                "atlas.sendWalletReadyRequest" => {
                    if ie.load(std::sync::atomic::Ordering::Acquire) {
                        error = Some(obj([("code", json_i64(-12023))]));
                        J::Null
                    } else {
                        let a = p.array().unwrap();
                        let raw = decode(a[1].as_str().unwrap());
                        bound = Some(hex(&raw[85..105]));
                        obj([
                            ("type", string("enableTradingApplied")),
                            ("committed", J::Bool(true)),
                            ("stamped", J::Bool(true)),
                            ("stampedAtMs", num(now - 12000)),
                        ])
                    }
                }
                "atlas.getAccountState" => obj([("walletState", string("active"))]),
                "atlas.getSymbols" => J::Arr(vec![obj([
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
                ])]),
                "atlas.sendRawTransaction" => {
                    let raw = decode(p.array().unwrap()[0].as_str().unwrap());
                    let tx = &raw[2..raw.len() - 66];
                    let digest = hex(&wire::opaque(tx));
                    if sm.load(std::sync::atomic::Ordering::Acquire) == 1 {
                        committed.insert(digest, true);
                        error = Some(obj([("code", json_i64(21))]));
                        J::Null
                    } else {
                        error = Some(obj([("code", json_i64(-10010))]));
                        J::Null
                    }
                }
                "atlas.getTransactionReceipt" => {
                    let tx = p.text("txId").unwrap();
                    if committed.contains_key(tx) {
                        obj([("txId", string(tx)), ("status", string("committed"))])
                    } else {
                        J::Null
                    }
                }
                "atlas.getTransactions" => obj([("rows", J::Arr(vec![]))]),
                "atlas.getLedger" => obj([(
                    "coveredThrough",
                    num(lt.load(std::sync::atomic::Ordering::Acquire)),
                )]),
                other => panic!("unexpected {other}"),
            };
            let response = obj([
                ("jsonrpc", string("2.0")),
                ("id", body.field("id").unwrap().clone()),
                if let Some(e) = error {
                    ("error", e)
                } else {
                    ("result", result)
                },
            ]);
            respond(&mut stream, dump(&response).as_bytes());
        }
    });

    let plan1 = c.init(Some([9; 20])).unwrap();
    let sig1 = owner
        .sign(&bytes(plan1.text("txId").unwrap()).unwrap())
        .unwrap();
    assert!(c.init_submit(Some(&hex(&sig1))).is_err());
    let saved_after_definite = store::load(&c.path().join("setup.json")).unwrap().unwrap();
    assert!(saved_after_definite.get("signedRaw").is_none());

    init_err.store(false, std::sync::atomic::Ordering::Release);
    let plan2 = c.init(Some([9; 20])).unwrap();
    let sig2 = owner
        .sign(&bytes(plan2.text("txId").unwrap()).unwrap())
        .unwrap();
    let mut plan_with_signed = plan2.clone();
    client::set(&mut plan_with_signed, "signedRaw", string("0x00"));
    store::write_json(&c.path().join("setup.json"), &plan_with_signed).unwrap();
    assert!(c.init(Some([9; 20])).is_err());
    clock_ms.fetch_add(1_000_000, std::sync::atomic::Ordering::AcqRel);
    let plan3 = c.init(Some([9; 20])).unwrap();
    let sig3 = owner
        .sign(&bytes(plan3.text("txId").unwrap()).unwrap())
        .unwrap();
    assert_eq!(
        c.init_submit(Some(&hex(&sig3)))
            .unwrap()
            .field("bindingVerified")
            .unwrap(),
        &J::Bool(true)
    );
    let _ = sig2;

    send_mode.store(1, std::sync::atomic::Ordering::Release);
    let mut o21 = Order::market("BTC-PERP", "0.01");
    o21.intent_id = Some("code-21".into());
    let r21 = c.buy(o21).unwrap();
    assert_eq!(r21.text("status").unwrap(), "applied");

    send_mode.store(2, std::sync::atomic::Ordering::Release);
    let mut oq = Order::market("BTC-PERP", "0.01");
    oq.intent_id = Some("quiet-ledger".into());
    let rq = c.buy(oq).unwrap();
    assert_eq!(rq.text("status").unwrap(), "unresolved");

    let saved = store::load(
        &c.path()
            .join("orders")
            .join(hex(&keccak256(b"quiet-ledger"))),
    )
    .unwrap()
    .unwrap();
    let exp = saved.number("expiresAtMs").unwrap();
    clock_ms.store(exp + 1000, std::sync::atomic::Ordering::Release);
    ledger_through.store(exp, std::sync::atomic::Ordering::Release);
    let mut c2 = Client::new(Network::Testnet, account, c.home.clone());
    c2.set_urls(c.http_host(), "ws://127.0.0.1:1").unwrap();
    let resolved = c2.status("quiet-ledger").unwrap();
    assert_eq!(resolved.text("status").unwrap(), "refused");
    assert_eq!(resolved.text("reason").unwrap(), "expiredWithoutCommit");
}
fn request(s: &TcpStream) -> (String, J) {
    let mut r = BufReader::new(s);
    let mut line = String::new();
    r.read_line(&mut line).unwrap();
    let path = line.split_whitespace().nth(1).unwrap().to_string();
    let mut n = 0;
    loop {
        line.clear();
        r.read_line(&mut line).unwrap();
        if line == "\r\n" {
            break;
        }
        if let Some(len) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            n = len.trim().parse().unwrap()
        }
    }
    let mut v = vec![0; n];
    r.read_exact(&mut v).unwrap();
    (
        path,
        if v.is_empty() {
            J::Null
        } else {
            parse(std::str::from_utf8(&v).unwrap()).unwrap()
        },
    )
}
fn respond(s: &mut TcpStream, b: &[u8]) {
    write!(
        s,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        b.len()
    )
    .unwrap();
    s.write_all(b).unwrap()
}
fn decode(s: &str) -> Vec<u8> {
    s.as_bytes()[2..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}
