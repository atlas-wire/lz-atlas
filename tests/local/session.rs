use crate::{Client, Network, Order, client, json::*, session, store};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for(mut ready: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(8);
    while !ready() {
        assert!(Instant::now() < until, "fixture timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}
struct Reports(Vec<u8>);
impl Write for Reports {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if self.0.ends_with(b"\n")
            && String::from_utf8_lossy(&self.0).lines().any(|l| {
                parse(l).ok().is_some_and(|v| {
                    v.get("params")
                        .and_then(|p| p.get("data"))
                        .and_then(|d| d.get_str("reportNo"))
                        == Some("9")
                })
            })
        {
            return Err(std::io::Error::other("observed resumed stream"));
        }
        self.0.extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(super) fn exercise(original: &Client) {
    let mut c = original.clone();
    let mut server = Server(
        Command::new("python3")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/local/websocket.py"))
            .arg(c.http_host())
            .arg(&c.home)
            .env("NO_PROXY", "127.0.0.1,localhost")
            .env("no_proxy", "127.0.0.1,localhost")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut port = String::new();
    BufReader::new(server.0.stdout.take().unwrap())
        .read_line(&mut port)
        .unwrap();
    let (ws, http) = port.trim().split_once(' ').unwrap();
    let original_http = c.http_host().to_owned();
    c.set_urls(&original_http, &format!("ws://127.0.0.1:{ws}"))
        .unwrap();
    let mut cold = Client::new(c.network, c.account, c.home.clone());
    let cold_ws = cold.ws_host().to_owned();
    cold.set_urls(&format!("http://127.0.0.1:{http}"), &cold_ws)
        .unwrap();
    let start = Instant::now();
    assert_eq!(
        cold.buy(Order::market("BTC-PERP", "0.01"))
            .unwrap()
            .text("status")
            .unwrap(),
        "applied"
    );
    let elapsed = start.elapsed();
    let stats = store::load(&c.home.join("cold.json")).unwrap().unwrap();
    assert_eq!(stats.number("requests").unwrap(), 5);
    assert_eq!(stats.number("overlap").unwrap(), 4);
    assert_eq!(stats.number("connections").unwrap(), 4);
    eprintln!(
        "cold submit with 320 ms fixture delay per request: {} ms, 4 concurrent reads, 1 write on a reused connection",
        elapsed.as_millis()
    );
    let mut o = Order::market("BTC-PERP", "0.01");
    o.limit = Some("95000".into());
    o.post_only = true;
    o.intent_id = Some("resting".into());
    let r = o.request("buy");
    for manage in [false, true] {
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                session::serve(
                    c.clone(),
                    manage,
                    || stop.load(Ordering::Acquire),
                    Duration::from_millis(100),
                )
            });
            struct Stop<'a>(&'a AtomicBool);
            impl Drop for Stop<'_> {
                fn drop(&mut self) {
                    self.0.store(true, Ordering::Release);
                }
            }
            let _stop = Stop(&stop);
            wait_for(|| session::connect(&c, false).ok().flatten().is_some());
            if !manage {
                assert!(c.dispatch(&r).unwrap_err().contains("--account-dead-man"));
                assert!(!c.home.join("disarmed").exists());
            } else {
                fs::write(c.home.join("drop-ws-reply"), "").unwrap();
                let mut lost = r.clone();
                client::set(&mut lost, "intentId", string("lost-ws-reply"));
                let recovered = c.dispatch(&lost).unwrap();
                assert_eq!(
                    recovered.field("result").unwrap().text("type").unwrap(),
                    "placeOrderAccepted"
                );
                fs::write(c.home.join("pause-order"), "").unwrap();
                let pending = scope.spawn(|| c.dispatch(&r));
                wait_for(|| c.home.join("order-in-flight").exists());
                fs::write(c.home.join("fail-heartbeat"), "").unwrap();
                wait_for(|| c.home.join("heartbeat-failed").exists());
                let cancel = obj([
                    ("action", string("cancel")),
                    ("intentId", string("exit-now")),
                    ("market", string("BTC-PERP")),
                    ("target", string(crate::wire::hex(&[255; 16]))),
                ]);
                assert_eq!(
                    c.dispatch(&cancel).unwrap().text("status").unwrap(),
                    "refused"
                );
                assert!(!pending.is_finished());
                fs::remove_file(c.home.join("pause-order")).unwrap();
                assert_eq!(
                    pending.join().unwrap().unwrap().text("status").unwrap(),
                    "applied"
                );
                let mut new = r.clone();
                client::set(&mut new, "intentId", string("after-lost-heartbeat"));
                assert!(
                    c.dispatch(&new)
                        .unwrap_err()
                        .contains("protection unavailable")
                );
                let mut immediate = Order::market("BTC-PERP", "0.01");
                immediate.intent_id = Some("ioc-while-degraded".into());
                assert_eq!(c.buy(immediate).unwrap().text("status").unwrap(), "applied");
            }
            stop.store(true, Ordering::Release);
            worker.join().unwrap().unwrap();
        });
        assert_eq!(c.home.join("disarmed").exists(), manage);
    }
    fs::remove_file(c.home.join("fail-heartbeat")).unwrap();
    for graceful in [true, false] {
        let _ = fs::remove_file(c.home.join("armed"));
        let _ = fs::remove_file(c.home.join("disarmed"));
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "scenarios::signed_execution_recovery"])
            .env("ATLAS_SIGNAL_FIXTURE", c.http_host())
            .env("ATLAS_SIGNAL_ACCOUNT", crate::wire::hex(&c.account))
            .env("NO_PROXY", "127.0.0.1,localhost")
            .env("no_proxy", "127.0.0.1,localhost")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        wait_for(|| c.home.join("armed").exists());
        if graceful {
            assert!(
                Command::new("kill")
                    .args(["-TERM", &child.id().to_string()])
                    .status()
                    .unwrap()
                    .success()
            );
        } else {
            child.kill().unwrap();
        }
        assert_eq!(child.wait().unwrap().success(), graceful);
        assert_eq!(c.home.join("disarmed").exists(), graceful);
    }
    let mut out = Reports(Vec::new());
    assert!(
        session::watch(&c, &mut out)
            .unwrap_err()
            .contains("observed resumed stream")
    );
    let text = String::from_utf8(out.0).unwrap();
    assert!(text.contains("account stream sequence gap"));
    assert!(!text.contains("\"reportNo\":\"10\""));
    let path = c.path().join("watch/cursor.json");
    let cursor = store::load(&path).unwrap().unwrap();
    assert_eq!(cursor.text("orders").unwrap(), "9");
    assert_eq!(cursor.text("account").unwrap(), "2");
    let main = Client::new(Network::Mainnet, c.account, c.home.clone());
    assert!(main.access("buy").is_err());
    assert!(main.access("cancel").is_ok());
}
