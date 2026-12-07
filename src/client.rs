#![forbid(unsafe_code)]
use crate::{
    Key, Result,
    hash::keccak256,
    json::*,
    native, session, store,
    wire::{self, Address, bytes, hex},
};
use std::{
    path::PathBuf,
    process::Command,
    sync::{
        Arc, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
#[derive(Default)]
struct Cache {
    symbols: Option<(Instant, Arc<J>)>,
    clock: Option<(Instant, u64, u64)>,
}
static RPC_ID: AtomicU64 = AtomicU64::new(1);
pub(crate) fn valid_http_url(u: &str) -> bool {
    u.starts_with("https://") || u.starts_with("http://127.0.0.1:")
}
pub(crate) fn valid_ws_url(u: &str) -> bool {
    u.starts_with("wss://") || u.starts_with("ws://127.0.0.1:")
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Network {
    Mainnet,
    Testnet,
}
impl Network {
    pub fn chain(self) -> u32 {
        match self {
            Self::Mainnet => 33003,
            Self::Testnet => 43003,
        }
    }
    pub(crate) fn http(self) -> &'static str {
        match self {
            Self::Mainnet => "https://api.atlas.layerzero.network",
            Self::Testnet => "https://testnet.atlas.layerzero.network",
        }
    }
    pub(crate) fn ws(self) -> &'static str {
        match self {
            Self::Mainnet => "wss://ws.atlas.layerzero.network",
            Self::Testnet => "wss://testnet.atlas.layerzero.network",
        }
    }
}
#[derive(Clone)]
pub struct Client {
    pub network: Network,
    pub account: Address,
    pub home: PathBuf,
    cache: Arc<RwLock<Cache>>,
    pub(crate) api: Option<String>,
    http_url: String,
    ws_url: String,
}
impl Client {
    pub fn new(network: Network, account: Address, home: PathBuf) -> Self {
        let http_url = std::env::var("ATLAS_API_URL")
            .ok()
            .filter(|u| !u.is_empty())
            .map(|u| u.trim_end_matches('/').to_owned())
            .unwrap_or_else(|| network.http().to_owned());
        let ws_url = std::env::var("ATLAS_WS_URL")
            .ok()
            .filter(|u| !u.is_empty())
            .map(|u| u.trim_end_matches('/').to_owned())
            .unwrap_or_else(|| network.ws().to_owned());
        Self {
            network,
            account,
            home,
            cache: Arc::default(),
            api: if network == Network::Testnet {
                std::env::var("ATLAS_TESTNET_API_KEY").ok()
            } else {
                None
            },
            http_url,
            ws_url,
        }
    }
    pub fn set_urls(&mut self, http: &str, ws: &str) -> Result<()> {
        let http = http.trim_end_matches('/');
        let ws = ws.trim_end_matches('/');
        if !valid_http_url(http) || !valid_ws_url(ws) {
            return Err("invalid ATLAS URL".into());
        }
        self.http_url = http.to_owned();
        self.ws_url = ws.to_owned();
        Ok(())
    }
    pub fn path(&self) -> PathBuf {
        self.home
            .join(self.network.chain().to_string())
            .join(hex(&self.account))
    }
    pub fn http_host(&self) -> &str {
        &self.http_url
    }
    pub fn ws_host(&self) -> &str {
        &self.ws_url
    }
    pub(crate) fn request(&self, path: &str, method: &str, params: J) -> Result<J> {
        let host = self.http_host();
        if !valid_http_url(host) {
            return Err("insecure ATLAS_API_URL".into());
        }
        let (id, body) = next_rpc_request(method, params);
        let (code, v) = native::http(
            &format!("{host}/{path}"),
            self.api.as_deref(),
            Some(&dump(&body)),
        )?;
        let j = parse(std::str::from_utf8(&v).map_err(|_| "invalid gateway response")?)
            .map_err(|_| format!("invalid RPC response (HTTP {code})"))?;
        validate_reply(&j, id)?;
        Ok(j)
    }
    pub fn read(&self, path: &str, method: &str, params: J) -> Result<J> {
        let j = self.request(path, method, params)?;
        if let Some(e) = j.get("error") {
            return Err(dump(e));
        }
        Ok(j.field("result")?.clone())
    }
    pub fn params(&self) -> J {
        obj([("accountAddress", string(hex(&self.account)))])
    }
    pub fn version(&self) -> Result<J> {
        self.read("seq/rpc", "atlas.getVersion", obj([]))
    }
    pub fn verify_network(&self) -> Result<()> {
        let version = self.version()?;
        let s = version.field("signing")?;
        let d = s.field("transactionDomain")?;
        if s.number("chainId")? != self.network.chain() as u64
            || d.text("name")? != "atlas"
            || d.text("version")? != "1"
            || d.text("salt")? != hex(&keccak256(b"atlas"))
        {
            return Err("unexpected ATLAS signing deployment".into());
        }
        Ok(())
    }
    pub fn clock(&self) -> Result<u64> {
        self.read("seq/rpc", "atlas.getTime", obj([]))?
            .as_u64()
            .ok_or("invalid venue clock".into())
    }
    pub(crate) fn signing_time(&self) -> Result<u64> {
        if let Some((at, wall, ms)) = self
            .cache
            .read()
            .map_err(|_| "clock cache unavailable")?
            .clock
        {
            let mono_elapsed = at.elapsed();
            if mono_elapsed < Duration::from_secs(20) {
                let now_wall = u64::try_from(
                    std::time::UNIX_EPOCH
                        .elapsed()
                        .map_err(|e| e.to_string())?
                        .as_millis(),
                )
                .map_err(|_| "local time exceeds u64")?;
                let mono_ms = u64::try_from(mono_elapsed.as_millis()).unwrap_or(u64::MAX);
                let wall_elapsed = now_wall.saturating_sub(wall);
                if now_wall >= wall && mono_ms.abs_diff(wall_elapsed) <= 500 {
                    return Ok(ms + mono_ms);
                }
            }
        }
        let start = Instant::now();
        let ms = self.clock()?;
        let rtt = start.elapsed();
        if rtt >= Duration::from_secs(4) {
            return Err("server clock sample too slow".into());
        }
        let at = start + rtt / 2;
        let wall = u64::try_from(
            std::time::UNIX_EPOCH
                .elapsed()
                .map_err(|e| e.to_string())?
                .as_millis(),
        )
        .map_err(|_| "local time exceeds u64")?;
        self.cache
            .write()
            .map_err(|_| "clock cache unavailable")?
            .clock = Some((at, wall, ms));
        Ok(ms + at.elapsed().as_millis() as u64)
    }
    pub fn positions(&self) -> Result<J> {
        let positions = self.read("account/rpc", "atlas.getPositions", self.params())?;
        positions.array()?;
        Ok(obj([
            ("accountAddress", string(hex(&self.account))),
            (
                "receivedAtMs",
                num(std::time::UNIX_EPOCH
                    .elapsed()
                    .map_err(|e| e.to_string())?
                    .as_millis()
                    .try_into()
                    .map_err(|_| "local time exceeds u64")?),
            ),
            ("positions", positions),
        ]))
    }
    pub fn symbols(&self) -> Result<J> {
        self.read("market/rpc", "atlas.getSymbols", obj([]))
    }
    pub fn symbol(&self, name: &str) -> Result<J> {
        Self::find_symbol(self.market_book()?.as_ref(), name).cloned()
    }
    pub(crate) fn market_book(&self) -> Result<Arc<J>> {
        let cached = self
            .cache
            .read()
            .map_err(|_| "market cache unavailable")?
            .symbols
            .as_ref()
            .filter(|(t, _)| t.elapsed() < Duration::from_secs(30))
            .map(|(_, v)| v.clone());
        let symbols = match cached {
            Some(value) => value,
            None => {
                let value = Arc::new(self.symbols()?);
                self.cache
                    .write()
                    .map_err(|_| "market cache unavailable")?
                    .symbols = Some((Instant::now(), value.clone()));
                value
            }
        };
        Ok(symbols)
    }
    fn find_symbol<'a>(symbols: &'a J, name: &str) -> Result<&'a J> {
        let mut found: Option<&J> = None;
        let mut ambiguous = Vec::new();
        let id = name.parse::<u64>().ok();
        let perp = name
            .rsplit_once('-')
            .filter(|(_, kind)| kind.eq_ignore_ascii_case("PERP"))
            .map(|(base, _)| base);
        for m in symbols.array()? {
            if m.text("symbol")?.eq_ignore_ascii_case(name)
                || id == Some(m.number("marketId")?)
                || (m.get_str("kind") == Some("perp")
                    && perp.is_some_and(|base| {
                        m.get_str("baseAsset")
                            .is_some_and(|s| s.eq_ignore_ascii_case(base))
                    }))
            {
                if let Some(first) = found {
                    if ambiguous.is_empty() {
                        ambiguous.push(first.number("marketId")?);
                    }
                    ambiguous.push(m.number("marketId")?);
                } else {
                    found = Some(m);
                }
            }
        }
        if !ambiguous.is_empty() {
            return Err(format!("ambiguous market {name}: {ambiguous:?}"));
        }
        found.ok_or_else(|| format!("unknown market {name}"))
    }
    pub(crate) fn access(&self, action: &str) -> Result<()> {
        if self.network == Network::Mainnet {
            let hook = (action == "cancel")
                .then(|| std::env::var_os("ATLAS_CANCEL_ACCESS_CHECK"))
                .flatten()
                .or_else(|| std::env::var_os("ATLAS_ACCESS_CHECK"))
                .ok_or("mainnet execution requires the operator's configured access check")?;
            let mut child = Command::new(hook)
                .args([action, &hex(&self.account)])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .env_remove("ATLAS_PASSWORD_FILE")
                .env_remove("ATLAS_BUILDER_READ_TOKEN")
                .env_remove("ATLAS_TESTNET_API_KEY")
                .env_remove("ATLAS_PAYOUT_SIGNER")
                .spawn()
                .map_err(|e| e.to_string())?;
            let deadline = Instant::now() + Duration::from_secs(15);
            let status = loop {
                match child.try_wait().map_err(|e| e.to_string())? {
                    Some(status) => break status,
                    None if Instant::now() >= deadline => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err("operator access check timed out".into());
                    }
                    None => std::thread::sleep(Duration::from_millis(10)),
                }
            };
            if !status.success() {
                return Err("operator access check declined".into());
            }
        }
        Ok(())
    }
    pub fn key(&self) -> Result<Key> {
        let p = self.path().join("instruction.key");
        let blob = store::read_secret(&p)?.ok_or("run init to create an instruction key")?;
        Key::open(&blob, native::password()?.as_bytes())
    }
    pub fn binding(&self, key: &Key) -> Result<bool> {
        let j = self.read("account/rpc", "atlas.getKeys", self.params())?;
        self.binding_matches(&j, key)
    }
    fn binding_matches(&self, j: &J, key: &Key) -> Result<bool> {
        let address = hex(&key.address()?);
        if j.get_str("ownerAddress") == Some(&address) || self.account == key.address()? {
            return Err("owner key cannot be the trading key".into());
        }
        for k in j.field("keys")?.array()? {
            if k.text("instructionKey")? != address {
                continue;
            }
            for b in k.field("bindings")?.array()? {
                let cap = b.field("builderFeeCap")?;
                if b.text("accountAddress")? == hex(&self.account)
                    && b.text("scope")? == "INSTRUCTION_KEY_SCOPE_FULL"
                    && b.text("nonceMode")? == "INCREASING"
                    && wire::units(cap.text("perpBps")?, 8)? == 0
                    && wire::units(cap.text("spotBps")?, 8)? == 0
                {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
    pub fn buy(&self, order: Order) -> Result<J> {
        self.order("buy", order)
    }
    pub fn sell(&self, order: Order) -> Result<J> {
        self.order("sell", order)
    }
    fn order(&self, side: &str, order: Order) -> Result<J> {
        self.dispatch(&order.request(side))
    }
    pub fn cancel(&self, market: &str, target: [u8; 16], intent: Option<&str>) -> Result<J> {
        self.execute(
            obj([
                ("action", string("cancel")),
                ("market", string(market)),
                ("target", string(hex(&target))),
                ("intentId", intent.map(string).unwrap_or(J::Null)),
            ]),
            None,
        )
    }
    pub fn preview(&self, request: &J) -> Result<J> {
        let id = [0; 16];
        let plan = self.prepare(request, id)?;
        Ok(obj([
            ("status", string("preview")),
            ("marketId", num(plan.market)),
            ("command", string(hex(&plan.bytes))),
            ("restingPossible", J::Bool(plan.resting)),
            ("builderFeeBps", num(0)),
        ]))
    }
    pub(crate) fn execute(
        &self,
        mut request: J,
        session: Option<session::Writer<'_>>,
    ) -> Result<J> {
        let action = request.text("action")?;
        let cancel = action == "cancel";
        let channel = if cancel { 2 } else { 0 };
        let intent = match request.get("intentId") {
            None | Some(J::Null) => hex(&native::random::<16>()?),
            Some(J::Str(s)) if !s.is_empty() && s.len() <= 256 => s.clone(),
            _ => return Err("invalid intent ID".into()),
        };
        set(&mut request, "intentId", string(&intent));
        let path = self.path();
        let hash = hex(&keccak256(intent.as_bytes()));
        let _lock = store::lock_file(&path.join("intent-writers").join(&hash))?;
        let journal = path.join("orders").join(hash);
        if let Some(prior) = store::load(&journal)? {
            if prior.field("request")? != &request {
                return Err("intent ID was used for a different request".into());
            }
            self.access(request.text("action")?)?;
            return self.reconcile(prior, &journal, true);
        }
        let resting =
            request.get_str("limit").is_some() && request.get_str("tif").unwrap_or("gtc") == "gtc";
        let routing = std::env::var("ATLAS_SESSION").ok();
        if session.is_none() && (resting || routing.as_deref() != Some("0")) {
            if let Some(socket) = session::connect(self, cancel)? {
                drop(_lock);
                return session::forward(socket, &request);
            }
            if resting || (!cancel && routing.as_deref() == Some("1")) {
                return Err("start lz-atlas session for routed orders; resting orders require --account-dead-man".into());
            }
        }
        self.access(request.text("action")?)?;
        let id = native::random::<16>()?;
        let local;
        let (key, plan) = if let Some(writer) = &session {
            (writer.key, self.prepare(&request, id)?)
        } else {
            let (key, plan) = std::thread::scope(|s| -> Result<_> {
                let version = s.spawn(|| self.verify_network());
                let clock = s.spawn(|| self.signing_time());
                let bindings = s.spawn(|| self.read("account/rpc", "atlas.getKeys", self.params()));
                let unlock = s.spawn(|| self.key());
                let plan = self.prepare(&request, id)?;
                version.join().map_err(|_| "network check failed")??;
                clock.join().map_err(|_| "clock check failed")??;
                let key = unlock.join().map_err(|_| "key unlock failed")??;
                if !self
                    .binding_matches(&bindings.join().map_err(|_| "binding check failed")??, &key)?
                {
                    return Err("instruction key binding or zero fee caps unverified".into());
                }
                Ok((key, plan))
            })?;
            local = key;
            (&local, plan)
        };
        if plan.resting && !session.as_ref().is_some_and(|w| w.protected()) {
            return Err("session protection unavailable".into());
        }
        let signer = key.address()?;
        let lane = store::lock(&path.join("writers").join(channel.to_string()))?;
        let nonce = self.next_nonce(signer, channel)?;
        let (digest, envelope) =
            plan.sign(self.network.chain(), self.account, signer, nonce, key)?;
        let raw = hex(&envelope);
        let mut entry = obj([
            ("intentId", string(&intent)),
            ("clientOrderId", string(hex(&id))),
            ("txId", string(hex(&digest))),
            ("request", request),
            ("raw", string(&raw)),
            ("expiresAtMs", num((nonce >> 18) + 60000)),
            ("resting", J::Bool(plan.resting)),
            ("status", string("unresolved")),
        ]);
        store::write_json(&journal, &entry)?;
        let params = J::Arr(vec![string(raw)]);
        let reply = if let Some(connection) = session.and_then(|writer| writer.socket) {
            let ws = connection.as_ref().ok_or("missing session connection")?;
            let (rpc_id, req) = next_rpc_request("atlas.sendRawTransaction", params);
            let reply = ws
                .send(&dump(&req))
                .and_then(|_| parse(&ws.recv()?))
                .and_then(|j| {
                    validate_reply(&j, rpc_id)?;
                    Ok(j)
                });
            if reply.is_err() {
                *connection = None;
            }
            reply
        } else {
            self.request("seq/tx", "atlas.sendRawTransaction", params)
        };
        drop(lane);
        if let Ok(reply) = reply {
            apply_reply(&mut entry, &reply, &hex(&digest), false);
        }
        if let Err(e) = store::write_json(&journal, &entry) {
            set(&mut entry, "status", string("unresolved"));
            set(&mut entry, "reason", string(e));
            return Ok(scrub_entry(entry));
        }
        match self.reconcile(entry.clone(), &journal, false) {
            Ok(j) => Ok(j),
            Err(e) => {
                set(&mut entry, "status", string("unresolved"));
                set(&mut entry, "reason", string(e));
                Ok(scrub_entry(entry))
            }
        }
    }
    pub fn status(&self, intent: &str) -> Result<J> {
        let path = self.path().join("orders");
        let hash = hex(&keccak256(intent.as_bytes()));
        let _lock = store::lock_file(&self.path().join("intent-writers").join(&hash))?;
        let file = path.join(hash);
        self.reconcile(
            store::load(&file)?.ok_or("unknown intent ID")?,
            &file,
            false,
        )
    }
    pub(crate) fn expired_unapplied(&self, plan: &J) -> Result<bool> {
        let expiry = plan
            .number("expiresAt")?
            .checked_mul(1000)
            .ok_or("invalid expiry")?;
        Ok(self.clock()? >= expiry
            && self.indexed_past(expiry)?
            && self.receipt(plan.text("txId")?)?.is_null())
    }
    pub(crate) fn indexed_past(&self, ms: u64) -> Result<bool> {
        let mut p = self.params();
        set(&mut p, "from", num(ms));
        set(&mut p, "limit", num(1));
        let j = self.read("account/rpc", "atlas.getTransactions", p)?;
        if j.field("rows")?.array()?.iter().any(|v| {
            v.get("createdAt")
                .and_then(J::as_u64)
                .is_some_and(|t| t >= ms)
        }) {
            return Ok(true);
        }
        let mut lp = self.params();
        set(&mut lp, "limit", num(1));
        if let Ok(j) = self.read("account/rpc", "atlas.getLedger", lp)
            && j.get("coveredThrough")
                .and_then(J::as_u64)
                .is_some_and(|t| t >= ms)
        {
            return Ok(true);
        }
        Ok(false)
    }
    pub(crate) fn receipt(&self, tx: &str) -> Result<J> {
        self.read(
            "account/rpc",
            "atlas.getTransactionReceipt",
            obj([("txId", string(tx))]),
        )
    }
    fn reconcile(&self, mut entry: J, file: &std::path::Path, retry: bool) -> Result<J> {
        let unresolved = entry.text("status")? == "unresolved";
        if unresolved
            || (entry.text("status")? == "applied"
                && entry.get_str("txId").is_some()
                && !entry.get("result").is_some_and(|v| !v.is_null()))
        {
            let tx = entry.text("txId")?.to_owned();
            let expiry = entry.number("expiresAtMs")?;
            let mut p = self.params();
            set(&mut p, "txId", string(&tx));
            let history = self.read("account/rpc", "atlas.getTransactions", p);
            let row = history.as_ref().ok().and_then(|j| {
                j.get("rows")?.as_arr()?.iter().find(|r| {
                    r.get_str("txId") == Some(&tx) && r.get_str("status") == Some("completed")
                })
            });
            if let Some(result) = row
                .and_then(|r| r.get("result"))
                .filter(|r| confirmed_result(&entry, r, &tx))
            {
                set(&mut entry, "status", string("applied"));
                set(&mut entry, "result", result.clone());
            } else if unresolved {
                let now = self.signing_time().ok();
                let indexed =
                    now.is_some_and(|t| t >= expiry) && self.indexed_past(expiry).unwrap_or(false);
                if let Ok(receipt) = self.receipt(&tx) {
                    if receipt.get_str("status") == Some("committed")
                        && receipt.get_str("txId") == Some(&tx)
                    {
                        set(&mut entry, "status", string("applied"));
                    } else if receipt.is_null() {
                        if let Some(error) = row
                            .and_then(|v| v.get("error"))
                            .filter(|v| definite(v.get("code").and_then(J::as_i64)))
                        {
                            set(&mut entry, "status", string("refused"));
                            set(&mut entry, "error", error.clone());
                        } else if indexed {
                            set(&mut entry, "status", string("refused"));
                            set(&mut entry, "reason", string("expiredWithoutCommit"));
                        } else if retry
                            && history.is_ok()
                            && entry.field("resting")?.as_bool() == Some(false)
                            && now.is_some_and(|t| t < expiry)
                        {
                            let reply = self.request(
                                "seq/tx",
                                "atlas.sendRawTransaction",
                                J::Arr(vec![entry.field("raw")?.clone()]),
                            );
                            if let Ok(reply) = reply {
                                apply_reply(&mut entry, &reply, &tx, true)
                            }
                        }
                    }
                }
            }
            if let Err(e) = store::write_json(file, &entry) {
                set(&mut entry, "status", string("unresolved"));
                set(&mut entry, "reason", string(e));
                return Ok(scrub_entry(entry));
            }
        }
        Ok(scrub_entry(entry))
    }
    pub(crate) fn next_nonce(&self, signer: Address, channel: u8) -> Result<u64> {
        let path = self
            .path()
            .join("nonces")
            .join(hex(&signer))
            .join(channel.to_string());
        let _lock = store::lock(&path)?;
        let file = path.join("last");
        let last = match store::load(&file)? {
            Some(n) => n.as_u64().ok_or("corrupt nonce file")?,
            None => 0,
        };
        let now = self.signing_time()?;
        if let Some(bind) = store::load(&self.path().join("activation.json"))?
            && let Some(ts) = bind.get("stampedAtMs").and_then(J::as_u64)
            && now < ts.saturating_add(10000)
        {
            return Err("instruction key is inside the 10-second fresh-bind window".into());
        }
        let next = wire::nonce(now, last, channel)?;
        store::write_json(&file, &string(next.to_string()))?;
        Ok(next)
    }
    fn prepare(&self, r: &J, id: [u8; 16]) -> Result<Plan> {
        let symbols = self.market_book()?;
        let m = Self::find_symbol(&symbols, r.text("market")?)?;
        let market = m.number("marketId")?;
        let tag = wire::market(market)?;
        let action = r.text("action")?;
        let mut b = wire::Frame::new();
        if action == "cancel" {
            b.extend(wire::SEL_CANCEL_ORDER);
            b.extend(self.account);
            b.extend(id);
            b.extend(tag);
            b.push(1);
            b.extend(bytes::<16>(r.text("target")?)?);
            return Ok(Plan {
                bytes: b,
                market,
                resting: false,
            });
        }
        if !matches!(action, "buy" | "sell") {
            return Err("unsupported action".into());
        }
        let post = flag(r, "postOnly")?;
        let reduce = flag(r, "reduceOnly")?;
        let price = optional_text(r, "limit")?
            .map(|v| wire::amount(v, 10))
            .transpose()?;
        let tif = optional_text(r, "tif")?.unwrap_or(if price.is_some() { "gtc" } else { "ioc" });
        let tif = match tif {
            "ioc" => 0,
            "gtc" if price.is_some() => 1,
            "fok" if !reduce => 2,
            _ => return Err("invalid time in force for order".into()),
        };
        if post && (price.is_none() || tif != 1) {
            return Err("post-only requires a GTC limit".into());
        }
        let qty = wire::amount(r.text("quantity")?, 8)?;
        if qty % wire::amount(m.text("lotSize")?, 8)? != 0
            || qty > wire::amount(m.text("maxOrderSize")?, 8)?
            || (!reduce && qty < wire::amount(m.text("minOrderSize")?, 8)?)
        {
            return Err("quantity outside market lot or bounds".into());
        }
        let policy = if tag[0] == 0 {
            "cross_only"
        } else {
            m.text("marginModePolicy")?
        };
        let positions;
        let mut mode = optional_text(r, "margin")?.unwrap_or(if policy == "isolated_only" {
            "isolated"
        } else {
            "cross"
        });
        if reduce {
            if tag[0] == 0 {
                return Err("reduce-only requires a perp".into());
            }
            if optional_text(r, "margin")?.is_none() {
                positions = self.positions()?;
                let mut rows = positions
                    .field("positions")?
                    .array()?
                    .iter()
                    .filter(|p| p.get("marketId").and_then(J::as_u64) == Some(market));
                mode = rows
                    .next()
                    .ok_or("no position to reduce")?
                    .text("marginMode")?;
                if rows.next().is_some() {
                    return Err("choose cross or isolated position".into());
                }
            }
        }
        if !matches!(mode, "cross" | "isolated")
            || mode == "cross" && policy == "isolated_only"
            || mode == "isolated" && (tag[0] == 0 || policy == "cross_only")
        {
            return Err("unsupported margin mode".into());
        }
        b.extend(wire::SEL_PLACE_ORDER);
        b.extend(self.account);
        b.extend(tag);
        b.extend(id);
        b.push(u8::from(action == "sell"));
        b.extend(qty.to_be_bytes());
        if let Some(px) = price {
            if px % wire::amount(m.text("tickSize")?, 10)? != 0 {
                return Err("price is off tick".into());
            }
            let product = qty as u128 * px as u128;
            let multiplier = wire::amount(m.text("multiplier")?, 8)? as u128;
            let fraction = product % 100_000_000 * multiplier;
            let n = (product / 100_000_000)
                .checked_mul(multiplier)
                .and_then(|whole| whole.checked_add(fraction / 100_000_000))
                .ok_or("order notional exceeds supported range")?;
            if let Some(v) = m.get_str("minOrderNotional")
                && !reduce
                && n < wire::units(v, 18)?
            {
                return Err("below minimum order notional".into());
            }
            if let Some(v) = m.get_str("maxOrderNotional")
                && (n, fraction % 100_000_000) > (wire::units(v, 18)?, 0)
            {
                return Err("above maximum order notional".into());
            }
            b.push(0);
            b.extend(px.to_be_bytes());
            b.push(u8::from(post));
        } else {
            b.push(1)
        }
        b.push(tif);
        if mode == "isolated" {
            b.extend([1, 0])
        } else {
            b.push(0)
        }
        b.extend([u8::from(reduce), 0]);
        Ok(Plan {
            bytes: b,
            market,
            resting: tif == 1,
        })
    }
}
pub(crate) fn optional_text<'a>(r: &'a J, k: &str) -> Result<Option<&'a str>> {
    match r.get(k) {
        None | Some(J::Null) => Ok(None),
        Some(J::Str(s)) => Ok(Some(s)),
        _ => Err(format!("invalid {k}")),
    }
}
fn flag(r: &J, k: &str) -> Result<bool> {
    match r.get(k) {
        None => Ok(false),
        Some(J::Bool(b)) => Ok(*b),
        _ => Err(format!("invalid {k}")),
    }
}
struct Plan {
    bytes: wire::Frame<96>,
    market: u64,
    resting: bool,
}
impl Plan {
    fn sign(
        &self,
        chain: u32,
        account: Address,
        signer: Address,
        nonce: u64,
        key: &Key,
    ) -> Result<([u8; 32], wire::Frame<217>)> {
        let mut frame = wire::Frame::new();
        frame.extend([0, 1]);
        frame.extend(chain.to_be_bytes());
        frame.extend(account);
        frame.extend(signer);
        frame.push(1);
        frame.extend(nonce.to_be_bytes());
        frame.extend(&*self.bytes);
        let digest = wire::opaque(&frame[2..]);
        frame.push(65);
        frame.extend(key.sign(&digest)?);
        Ok((digest, frame))
    }
}
#[cfg(test)]
#[test]
#[ignore = "local release-build timing"]
fn warm_order_latency() {
    let samples = warm_samples(10000);
    eprintln!(
        "warm limit validation, encoding and signing (10000 samples, 0 Rust allocations/sample, ns): p50={} p95={} p99={}",
        samples[4999], samples[9499], samples[9899]
    );
}
#[cfg(test)]
#[test]
fn warm_limit_signing_allocates_nothing() {
    warm_samples(4);
}
#[cfg(test)]
fn warm_samples(count: u64) -> Vec<u128> {
    let key = Key::generate().unwrap();
    let signer = key.address().unwrap();
    let client = Client::new(Network::Mainnet, [1; 20], PathBuf::new());
    let book = Arc::new(J::Arr(vec![obj([
        ("kind", string("perp")),
        ("symbol", string("BTCUSDT-PERP")),
        ("baseAsset", string("BTC")),
        ("marketId", num(4294967297)),
        ("tickSize", string("1")),
        ("lotSize", string("0.00001")),
        ("multiplier", string("1")),
        ("marginModePolicy", string("cross_and_isolated")),
        ("minOrderSize", string("0.00001")),
        ("maxOrderSize", string("100")),
        ("minOrderNotional", string("10")),
        ("maxOrderNotional", string("10000000")),
    ])]));
    let mut order = Order::market("BTC-PERP", "0.01");
    order.limit = Some("95000".into());
    let request = order.request("buy");
    let mut samples = Vec::with_capacity(count as usize);
    for i in 0..count + 100 {
        if i % 100 == 0 {
            client.cache.write().unwrap().symbols = Some((Instant::now(), book.clone()));
        }
        crate::allocations::begin();
        let start = Instant::now();
        let plan = client
            .prepare(&request, u128::from(i).to_be_bytes())
            .unwrap();
        let nonce = (1791210612345u64 << 18) + 256 * i;
        std::hint::black_box(
            plan.sign(33003, client.account, signer, nonce, &key)
                .unwrap(),
        );
        let elapsed = start.elapsed().as_nanos();
        assert_eq!(crate::allocations::finish(), 0);
        if i >= 100 {
            samples.push(elapsed);
        }
    }
    samples.sort_unstable();
    samples
}
#[derive(Debug, Clone)]
pub struct Order {
    pub market: String,
    pub quantity: String,
    pub limit: Option<String>,
    pub post_only: bool,
    pub reduce_only: bool,
    pub margin: Option<String>,
    pub tif: Option<String>,
    pub intent_id: Option<String>,
}
impl Order {
    pub fn market(market: impl Into<String>, quantity: impl Into<String>) -> Self {
        Self {
            market: market.into(),
            quantity: quantity.into(),
            limit: None,
            post_only: false,
            reduce_only: false,
            margin: None,
            tif: None,
            intent_id: None,
        }
    }
    pub fn request(self, side: &str) -> J {
        let opt = |s: Option<String>| s.map(string).unwrap_or(J::Null);
        obj([
            ("action", string(side)),
            ("market", string(self.market)),
            ("quantity", string(self.quantity)),
            ("limit", opt(self.limit)),
            ("postOnly", J::Bool(self.post_only)),
            ("reduceOnly", J::Bool(self.reduce_only)),
            ("margin", opt(self.margin)),
            ("tif", opt(self.tif)),
            ("intentId", opt(self.intent_id)),
        ])
    }
}
fn scrub_entry(mut entry: J) -> J {
    if let J::Obj(fields) = &mut entry {
        fields.remove("raw");
        fields.remove("receipt");
        fields.remove("order");
        if fields.get("status").and_then(J::as_str) == Some("applied") {
            fields.remove("error");
        }
        fields.entry("result".into()).or_insert(J::Null);
        fields.entry("error".into()).or_insert(J::Null);
    }
    entry
}
pub(crate) const REFUSALS: &[i64] = &[
    -32700, -32602, -32601, -32600, -20015, -20009, -20001, -11195, -11114, -11111, -11095, -11049,
    -11031, -11030, -11018, -10022, -10015, -10013, -10008, -10007, -10006, -10003, 1, 3, 9, 12,
    16, 17, 18, 20, 22, 23, 24, 27, 28, 30, 32, 33, 34, 38, 40, 42, 43, 44, 45, 46, 47, 48, 49, 50,
    51, 53, 54, 55, 59, 60, 61, 62, 65, 69, 91, 93, 98, 99, 100, 101, 102, 103, 115, 132, 135, 137,
    141, 157, 158, 160, 176, 180, 202, 203, 205, 206, 218, 219, 227, 246, 256, 262, 264, 288, 302,
    303, 305, 318, 326, 328, 329, 330, 331, 332, 333, 334, 342,
];
pub(crate) fn definite(code: Option<i64>) -> bool {
    code.is_some_and(|n| REFUSALS.binary_search(&n).is_ok())
}
pub(crate) fn set(j: &mut J, k: &str, v: J) {
    if let J::Obj(m) = j {
        m.insert(k.into(), v);
    }
}
pub(crate) fn next_rpc_request(method: &str, p: J) -> (u64, J) {
    let id = RPC_ID.fetch_add(1, Ordering::Relaxed);
    (
        id,
        obj([
            ("jsonrpc", string("2.0")),
            ("id", num(id)),
            ("method", string(method)),
            ("params", p),
        ]),
    )
}
pub(crate) fn validate_reply(j: &J, expected_id: u64) -> Result<()> {
    if j.get_str("jsonrpc") != Some("2.0")
        || j.get("id") != Some(&num(expected_id))
        || j.get("result").is_some() == j.get("error").is_some()
    {
        return Err("invalid JSON-RPC reply".into());
    }
    Ok(())
}
impl Client {
    pub fn dispatch(&self, r: &J) -> Result<J> {
        let action = r.text("action")?;
        let allowed: &[&str] = match action {
            "buy" | "sell" => &[
                "action",
                "market",
                "quantity",
                "limit",
                "margin",
                "tif",
                "intentId",
                "postOnly",
                "reduceOnly",
                "dryRun",
            ],
            "cancel" => &["action", "market", "target", "intentId", "dryRun"],
            "positions" => &["action"],
            "status" => &["action", "intentId"],
            _ => return Err("unsupported action".into()),
        };
        for k in r.as_obj().ok_or("request must be an object")?.keys() {
            if !allowed.contains(&k.as_str()) {
                return Err(format!("unknown request field {k}"));
            }
        }
        let dry = flag(r, "dryRun")?;
        let mut canonical = match action {
            "positions" => return self.positions(),
            "status" => return self.status(r.text("intentId")?),
            "cancel" => obj([
                ("action", string(action)),
                ("market", string(r.text("market")?)),
                ("target", string(hex(&bytes::<16>(r.text("target")?)?))),
                (
                    "intentId",
                    optional_text(r, "intentId")?.map(string).unwrap_or(J::Null),
                ),
            ]),
            _ => {
                let mut o = Order::market(r.text("market")?, r.text("quantity")?);
                o.limit = optional_text(r, "limit")?.map(str::to_owned);
                o.margin = optional_text(r, "margin")?.map(str::to_owned);
                o.tif = optional_text(r, "tif")?.map(str::to_owned);
                o.intent_id = optional_text(r, "intentId")?.map(str::to_owned);
                o.post_only = flag(r, "postOnly")?;
                o.reduce_only = flag(r, "reduceOnly")?;
                o.request(action)
            }
        };
        if dry {
            self.preview(&canonical)
        } else {
            if canonical.get("intentId") == Some(&J::Null) {
                set(
                    &mut canonical,
                    "intentId",
                    string(hex(&native::random::<16>()?)),
                )
            }
            self.execute(canonical, None)
        }
    }
}

fn confirmed_result(entry: &J, result: &J, tx: &str) -> bool {
    let action = entry.get("request").and_then(|r| r.get_str("action"));
    let expected = match action {
        Some("cancel") => "cancelApplied",
        Some("buy" | "sell") => "placeOrderAccepted",
        _ => return false,
    };
    result.get_str("txId") == Some(tx) && result.get_str("type") == Some(expected)
}
fn apply_reply(entry: &mut J, reply: &J, txid: &str, replayed: bool) {
    if let Some(r) = reply.get("result")
        && confirmed_result(entry, r, txid)
    {
        set(entry, "status", string("applied"));
        set(entry, "result", r.clone());
    }
    if let Some(e) = reply.get("error") {
        if !replayed && definite(e.get("code").and_then(J::as_i64)) {
            set(entry, "status", string("refused"))
        }
        set(entry, "error", e.clone());
    }
}

#[cfg(test)]
#[test]
fn unknown_outcomes_and_replay_refusals_stay_open() {
    for (code, replayed, expected) in [
        (44, false, "refused"),
        (62, false, "refused"),
        (65, false, "refused"),
        (-10007, false, "refused"),
        (-10010, false, "unresolved"),
        (-10011, false, "unresolved"),
        (-32603, false, "unresolved"),
        (-20003, false, "unresolved"),
        (999, false, "unresolved"),
        (21, false, "unresolved"),
        (290, false, "unresolved"),
        (21, true, "unresolved"),
        (44, true, "unresolved"),
    ] {
        let mut entry = obj([("status", string("unresolved"))]);
        let reply = obj([("error", obj([("code", json_i64(code))]))]);
        apply_reply(&mut entry, &reply, "transaction", replayed);
        assert_eq!(entry.text("status").unwrap(), expected);
    }
}
