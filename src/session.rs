#![forbid(unsafe_code)]
use crate::{
    Client, Key, Result,
    client::{next_rpc_request, set},
    hash::keccak256,
    json::*,
    native::{self, Socket},
    store,
    wire::{self, addr, hex, typed, word, words},
};
use std::{
    io::{BufRead, BufReader, Read, Write},
    os::fd::AsRawFd,
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
pub fn socket_path(c: &Client, cancel: bool) -> PathBuf {
    c.home.join("sock").join(format!(
        "{}-{}.sock",
        if cancel { "c" } else { "s" },
        &hex(&keccak256(
            &[c.network.chain().to_be_bytes().as_slice(), &c.account].concat(),
        ))[2..18]
    ))
}
fn now_wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(u64::MAX, |d| {
            u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
        })
}
fn elapsed_ms(start: Instant, start_wall_ms: u64) -> u64 {
    u64::try_from(start.elapsed().as_millis())
        .unwrap_or(u64::MAX)
        .max(now_wall_ms().saturating_sub(start_wall_ms))
}
fn line(stream: &UnixStream) -> Result<J> {
    let mut data = Vec::new();
    BufReader::new(stream.take(65537))
        .read_until(b'\n', &mut data)
        .map_err(|e| e.to_string())?;
    if data.len() > 65536 || data.last() != Some(&b'\n') {
        return Err("invalid local session frame".into());
    }
    parse(std::str::from_utf8(&data).map_err(|_| "invalid session UTF-8")?)
}
pub(crate) fn connect(c: &Client, cancel: bool) -> Result<Option<UnixStream>> {
    let path = socket_path(c, cancel);
    if !path.try_exists().map_err(|e| e.to_string())? {
        return Ok(None);
    }
    match UnixStream::connect(path) {
        Ok(s) => Ok(Some(s)),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            Ok(None)
        }
        Err(e) => Err(e.to_string()),
    }
}
pub(crate) fn forward(mut s: UnixStream, r: &J) -> Result<J> {
    let intent = r.text("intentId")?;
    s.set_read_timeout(Some(Duration::from_secs(60)))
        .map_err(|e| e.to_string())?;
    s.set_write_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| e.to_string())?;
    let answer = writeln!(s, "{}", dump(r))
        .map_err(|e| e.to_string())
        .and_then(|_| line(&s));
    let j = match answer {
        Ok(j) => j,
        Err(reason) => {
            return Ok(obj([
                ("status", string("unresolved")),
                ("intentId", string(intent)),
                ("reason", string(reason)),
            ]));
        }
    };
    if let Some(e) = j.get_str("sessionError") {
        Err(e.into())
    } else {
        Ok(j)
    }
}
const PURPOSE: &str = "gateway-rest/ws/v2";
#[cfg(test)]
#[test]
fn official_signing_domains_and_handshake() {
    let account = wire::bytes("0xf39fd6e51aad88f6f4ce6ab8827279cfffb92266").unwrap();
    assert_eq!(
        hex(&wire::domain(33003, b"atlas")),
        "0xe0e97202f14bcda4ed7c24f5dded18d85650617ac46c68ce41061bd185143a47"
    );
    assert_eq!(
        hex(&wire::domain(33003, b"atlas/message")),
        "0x61127394f706a3eb01b1c79f18d9ae294317a81ef5fde3c10001ac64fae4c2f9"
    );
    assert_eq!(
        hex(&handshake(33003, account, 7, 1791210612345)),
        "0x7a7a014443a44143110c0c429b3947c75b478c1125314d10dfd4ba0158cd730f"
    );
}
pub(crate) fn handshake(chain: u32, account: wire::Address, nonce: u64, time: u64) -> [u8; 32] {
    let h = words(&[
        keccak256(
            b"RetailWsHandshake(string purpose,address accountAddress,uint64 nonce,uint64 tsMs)",
        ),
        keccak256(PURPOSE.as_bytes()),
        addr(account),
        word(nonce),
        word(time),
    ]);
    typed(chain.into(), b"atlas/message", h)
}
fn gateway(c: &Client, key: &Key) -> Result<Socket> {
    if !crate::client::valid_ws_url(c.ws_host()) {
        return Err("insecure ATLAS_WS_URL".into());
    }
    let time = c.clock()?;
    let n = u64::from_be_bytes(native::random()?);
    let sig = key.sign(&handshake(c.network.chain(), c.account, n, time))?;
    let socket = Socket::open(&format!("{}/seq/ws", c.ws_host()), c.api.as_deref())?;
    let frame = obj([
        ("purpose", string(PURPOSE)),
        ("account_address", string(hex(&c.account))),
        ("nonce", num(n)),
        ("ts_ms", num(time)),
        ("chain_id", string(c.network.chain().to_string())),
        (
            "signature",
            J::Arr(sig.iter().map(|b| num((*b).into())).collect()),
        ),
    ]);
    socket.send(&dump(&frame))?;
    Ok(socket)
}
pub(crate) fn timer(c: &Client, k: &Key, seconds: u32) -> Result<u64> {
    let signer = k.address()?;
    let nonce = c.next_nonce(signer, 1)?;
    let mut tag = vec![1];
    tag.extend(nonce.to_be_bytes());
    let mut cmd = wire::SEL_CANCEL_ALL_AFTER.to_vec();
    cmd.extend(c.account);
    cmd.extend(seconds.to_be_bytes());
    let tx = wire::transaction(c.network.chain(), c.account, signer, &tag, &cmd);
    let digest = wire::opaque(&tx);
    let r = c.read(
        "seq/tx",
        "atlas.sendRawTransaction",
        J::Arr(vec![string(wire::envelope(&tx, None, k.sign(&digest)?))]),
    )?;
    if r.text("type")? != "cancelAllOrdersAfterApplied" || r.text("txId")? != hex(&digest) {
        return Err("dead-man switch unconfirmed".into());
    }
    if seconds == 0 {
        return if r.get("deadlineNs").is_none_or(J::is_null) {
            Ok(0)
        } else {
            Err("venue still reports an armed deadline".into())
        };
    }
    r.number("deadlineNs")?
        .checked_sub(r.number("receivedAtNs")?)
        .map(|ns| ns / 1_000_000)
        .filter(|ms| *ms <= 60000)
        .ok_or("invalid dead-man deadline".into())
}
pub(crate) struct Writer<'a> {
    pub key: &'a Key,
    pub socket: Option<&'a mut Option<Socket>>,
    pub deadline: &'a AtomicU64,
    pub start: Instant,
    pub start_wall_ms: u64,
}
impl Writer<'_> {
    pub fn protected(&self) -> bool {
        self.deadline.load(Ordering::Acquire)
            > elapsed_ms(self.start, self.start_wall_ms).saturating_add(10000)
    }
}
struct Listener {
    socket: UnixListener,
    path: PathBuf,
}
impl Drop for Listener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}
fn listener(c: &Client, cancel: bool) -> Result<Listener> {
    let path = socket_path(c, cancel);
    store::dir(path.parent().ok_or("missing socket directory")?)?;
    if path.exists() {
        std::fs::remove_file(&path).map_err(|e| e.to_string())?;
    }
    let listener = UnixListener::bind(&path).map_err(|e| e.to_string())?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| e.to_string())?;
    Ok(Listener {
        socket: listener,
        path,
    })
}
fn accept(listener: &Listener) -> Result<Option<UnixStream>> {
    if !native::readable(listener.socket.as_raw_fd()).map_err(|e| format!("session poll: {e}"))? {
        return Ok(None);
    }
    let (stream, _) = listener
        .socket
        .accept()
        .map_err(|e| format!("session accept: {e}"))?;
    let timeout = Some(Duration::from_secs(3));
    if stream
        .set_read_timeout(timeout)
        .and_then(|()| stream.set_write_timeout(timeout))
        .is_err()
    {
        return Ok(None);
    }
    Ok(Some(stream))
}
fn answer(s: &mut UnixStream, result: Result<J>) {
    let j = result.unwrap_or_else(|e| obj([("sessionError", string(e))]));
    let _ = writeln!(s, "{}", dump(&j));
}
pub fn run(c: Client) -> Result<()> {
    run_until(c, false, || false)
}
pub fn run_cli(c: Client, manage: bool) -> Result<()> {
    native::cli_signals()?;
    run_until(c, manage, native::stopping)
}
pub fn run_until(c: Client, manage: bool, stop: impl Fn() -> bool) -> Result<()> {
    serve(c, manage, stop, Duration::from_secs(15))
}
pub(crate) fn serve(
    c: Client,
    manage: bool,
    stop: impl Fn() -> bool,
    refresh: Duration,
) -> Result<()> {
    native::check_websockets()?;
    c.access("session")?;
    c.verify_network()?;
    let key = c.key()?;
    if !c.binding(&key)? {
        return Err("zero-cap trading grant required".into());
    }
    let p = c.path().join("session");
    store::dir(&p)?;
    let lease = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(p.join("lease"))
        .map_err(|e| e.to_string())?;
    lease
        .try_lock()
        .map_err(|_| "an account session already holds the lease")?;
    let orders_dir = c.path().join("orders");
    if orders_dir.exists() {
        for item in std::fs::read_dir(&orders_dir).map_err(|e| e.to_string())? {
            let path = item.map_err(|e| e.to_string())?.path();
            if path.is_file()
                && let Ok(Some(entry)) = store::load(&path)
                && entry.get_str("status") == Some("unresolved")
                && let Some(id) = entry.get_str("intentId")
            {
                let _ = c.status(id);
            }
        }
    }
    let orders = listener(&c, false)?;
    let cancels = listener(&c, true)?;
    let start = Instant::now();
    let start_wall_ms = now_wall_ms();
    let deadline = AtomicU64::new(if manage { timer(&c, &key, 60)? } else { 0 });
    let running = AtomicBool::new(true);
    struct StopGuard<'a> {
        running: &'a AtomicBool,
        heartbeat: Option<std::thread::Thread>,
    }
    impl Drop for StopGuard<'_> {
        fn drop(&mut self) {
            self.running.store(false, Ordering::Release);
            if let Some(t) = &self.heartbeat {
                t.unpark();
            }
        }
    }
    let result = std::thread::scope(|s| {
        let heartbeat = manage.then(|| {
            s.spawn(|| {
                while running.load(Ordering::Acquire) {
                    std::thread::park_timeout(refresh);
                    if !running.load(Ordering::Acquire) {
                        break;
                    }
                    let sent = elapsed_ms(start, start_wall_ms);
                    match timer(&c, &key, 60) {
                        Ok(ttl) => deadline.store(sent.saturating_add(ttl), Ordering::Release),
                        Err(e) => {
                            deadline.store(0, Ordering::Release);
                            eprintln!("dead-man heartbeat: {e}");
                        }
                    }
                    let _ = c.market_book();
                    let _ = c.signing_time();
                }
            })
        });
        let _guard = StopGuard {
            running: &running,
            heartbeat: heartbeat.as_ref().map(|h| h.thread().clone()),
        };
        let cancel_worker = s.spawn(|| -> Result<()> {
            while running.load(Ordering::Acquire) {
                if let Some(mut stream) = accept(&cancels)? {
                    let result = line(&stream).and_then(|r| {
                        if r.get_str("action") != Some("cancel") {
                            return Err("expected cancel".into());
                        }
                        c.execute(
                            r,
                            Some(Writer {
                                key: &key,
                                socket: None,
                                deadline: &deadline,
                                start,
                                start_wall_ms,
                            }),
                        )
                    });
                    answer(&mut stream, result);
                }
            }
            Ok(())
        });
        let result = (|| -> Result<()> {
            let mut socket = None;
            while !stop() && !cancel_worker.is_finished() {
                let Some(mut stream) = accept(&orders)? else {
                    continue;
                };
                let result = line(&stream).and_then(|request| {
                    if !matches!(request.get_str("action"), Some("buy" | "sell")) {
                        return Err("expected buy or sell".into());
                    }
                    let resting = request.get_str("limit").is_some()
                        && request.get_str("tif").unwrap_or("gtc") == "gtc";
                    if resting && !manage {
                        return Err("resting orders require session --account-dead-man on a dedicated account".into());
                    }
                    if resting
                        && deadline.load(Ordering::Acquire)
                            <= elapsed_ms(start, start_wall_ms).saturating_add(10000)
                    {
                        return Err("session protection unavailable".into());
                    }
                    if socket.is_none() {
                        socket = Some(gateway(&c, &key)?);
                    }
                    c.execute(
                        request,
                        Some(Writer {
                            key: &key,
                            socket: Some(&mut socket),
                            deadline: &deadline,
                            start,
                            start_wall_ms,
                        }),
                    )
                });
                answer(&mut stream, result);
            }
            Ok(())
        })();
        running.store(false, Ordering::Release);
        if let Some(thread) = heartbeat {
            thread.thread().unpark();
            thread.join().map_err(|_| "heartbeat worker failed")?;
        }
        cancel_worker.join().map_err(|_| "cancel worker failed")??;
        result
    });
    if manage && result.is_ok() {
        timer(&c, &key, 0)
            .map_err(|e| format!("disarm unconfirmed; account timer may still expire: {e}"))?;
    }
    result
}
pub fn watch(c: &Client, mut out: impl Write) -> Result<()> {
    if !crate::client::valid_ws_url(c.ws_host()) {
        return Err("insecure ATLAS_WS_URL".into());
    }
    native::check_websockets()?;
    let p = c.path().join("watch");
    let _lease = store::lock(&p)?;
    let file = p.join("cursor.json");
    let mut cursors = store::load(&file)?.unwrap_or(obj([]));
    let mut delay = 1;
    loop {
        let run = (|| -> Result<()> {
            let ws = Socket::open(&format!("{}/account/ws", c.ws_host()), c.api.as_deref())?;
            for (i, kind) in ["orders", "account"].iter().enumerate() {
                let mut args = c.params();
                set(&mut args, "stream", string(*kind));
                if let Some(last) = cursors.get(kind) {
                    set(&mut args, "afterReportNo", last.clone())
                }
                let (_, mut r) = next_rpc_request("atlas.subscribe", args);
                set(&mut r, "id", num(i as u64 + 1));
                ws.send(&dump(&r))?
            }
            let mut seq = std::collections::BTreeMap::new();
            loop {
                let j = parse(&ws.recv()?)?;
                if j.get("error").is_some() || j.get_str("method") == Some("stream.closed") {
                    return Err(dump(&j));
                }
                let Some(kind) = j.get_str("method").and_then(|s| s.strip_prefix("stream.")) else {
                    continue;
                };
                if !matches!(kind, "account" | "orders") {
                    continue;
                }
                let params = j.field("params")?;
                let n = params.number("seq")?;
                if let Some(prev) = seq.insert(kind.to_string(), n)
                    && prev.checked_add(1) != Some(n)
                {
                    return Err("account stream sequence gap".into());
                }
                writeln!(out, "{}", dump(&j))
                    .and_then(|_| out.flush())
                    .map_err(|e| e.to_string())?;
                let data = params.field("data")?;
                if let Some(last) = data.get("reportNo").and_then(J::as_u64) {
                    set(&mut cursors, kind, string(last.to_string()));
                    store::write_json(&file, &cursors)?
                }
                delay = 1;
            }
        })();
        if let Err(e) = run {
            writeln!(
                out,
                "{}",
                dump(&obj([("status", string("stale")), ("reason", string(e))]))
            )
            .and_then(|_| out.flush())
            .map_err(|e| e.to_string())?
        }
        std::thread::sleep(Duration::from_secs(delay));
        delay = (delay * 2).min(16);
    }
}
