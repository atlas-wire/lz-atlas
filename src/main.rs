#![forbid(unsafe_code)]
use lz_atlas::{
    Client, Network, Order, Result,
    json::*,
    rebates, session, store,
    wire::{bytes, hex},
};
use std::{
    io::{self, BufRead, Read, Write},
    path::PathBuf,
};
const HELP: &str = "lz-atlas [--network mainnet|testnet] [--account 0x…] COMMAND

  init [--builder-id 0x… | --unattributed]
  init-builder | init-submit [OWNER_SIGNATURE]
  buy|sell QUANTITY MARKET [--limit PRICE] [--post-only] [--reduce-only]
       [--margin cross|isolated] [--tif ioc|gtc|fok] [--intent-id ID] [--dry-run]
  cancel MARKET --client-id 0x… [--intent-id ID] [--dry-run]
  positions | balances | markets | tiers | version | status INTENT
  session [--account-dead-man] [--lease-stdin] | watch | json | mcp
  rebates policy [YYYY-MM-DD] | rebates export-policy
  rebates quote AMOUNT DECIMALS [YYYY-MM-DD]
  rebates schedule --effective YYYY-MM-DD --operator-percent PERCENT
  rebates settle < finalized-payout.json
  rebates sync YYYY-MM-DD | rebates distribute YYYY-MM-DD
  rebates prepare-payment YYYY-MM-DD ASSET WALLET
  rebates pay PAYMENT_ID [OWNER_SIGNATURE]

All command results are JSON. Rebate policy dates are UTC Mondays.";
struct Args(Vec<String>);
impl Args {
    fn flag(&mut self, k: &str) -> bool {
        if let Some(i) = self.0.iter().position(|s| s == k) {
            self.0.remove(i);
            true
        } else {
            false
        }
    }
    fn option(&mut self, k: &str) -> Result<Option<String>> {
        if let Some(i) = self.0.iter().position(|s| s == k) {
            self.0.remove(i);
            if i == self.0.len() || self.0[i].starts_with("--") {
                return Err(format!("value required for {k}"));
            }
            Ok(Some(self.0.remove(i)))
        } else {
            Ok(None)
        }
    }
    fn take(&mut self) -> Result<String> {
        if self.0.is_empty() {
            Err("missing argument".into())
        } else {
            Ok(self.0.remove(0))
        }
    }
    fn done(&self) -> Result<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(format!("unexpected arguments: {:?}", self.0))
        }
    }
}
fn stdin_json() -> Result<J> {
    let mut s = String::new();
    io::stdin()
        .take(16777217)
        .read_to_string(&mut s)
        .map_err(|e| e.to_string())?;
    if s.len() > 16777216 {
        return Err("input too large".into());
    }
    parse(&s)
}
fn payout_signature(typed: &J) -> Result<String> {
    use std::process::{Command, Stdio};
    let signer = std::env::var_os("ATLAS_PAYOUT_SIGNER")
        .ok_or("set ATLAS_PAYOUT_SIGNER to the operator's external signing program")?;
    let mut child = Command::new(signer)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .env_remove("ATLAS_PASSWORD_FILE")
        .env_remove("ATLAS_BUILDER_READ_TOKEN")
        .env_remove("ATLAS_TESTNET_API_KEY")
        .env_remove("ATLAS_PAYOUT_SIGNER")
        .spawn()
        .map_err(|e| e.to_string())?;
    {
        let mut stdin = child.stdin.take().ok_or("missing signer input")?;
        writeln!(stdin, "{}", dump(typed)).map_err(|e| e.to_string())?;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) => break status,
            None if std::time::Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("external payout signer timed out".into());
            }
            None => std::thread::sleep(std::time::Duration::from_millis(10)),
        }
    };
    if !status.success() {
        return Err("external payout signer declined".into());
    }
    let mut stdout = Vec::new();
    if let Some(out) = child.stdout.take() {
        out.take(4096)
            .read_to_end(&mut stdout)
            .map_err(|e| e.to_string())?;
    }
    let signature = std::str::from_utf8(&stdout)
        .map_err(|_| "invalid signer output")?
        .trim();
    bytes::<65>(signature)?;
    Ok(signature.to_owned())
}
fn rebate(a: &mut Args, root: PathBuf) -> Result<J> {
    let cmd = a.take()?;
    match cmd.as_str() {
        "policy" | "quote" => {
            let args = if cmd == "quote" {
                Some((
                    a.take()?,
                    a.take()?
                        .parse::<u32>()
                        .map_err(|_| "invalid asset decimals")?,
                ))
            } else {
                None
            };
            let day = if a.0.is_empty() {
                rebates::today()?
            } else {
                rebates::monday(&a.take()?)?
            };
            a.done()?;
            if let Some((v, d)) = args {
                rebates::quote(&root, day, &v, d)
            } else {
                rebates::disclosed(&root, day)
            }
        }
        "schedule" => {
            let date = a.option("--effective")?.ok_or("missing --effective")?;
            let share = a
                .option("--operator-percent")?
                .ok_or("missing --operator-percent")?;
            a.done()?;
            rebates::schedule(&root, &date, &share)
        }
        "export-policy" => {
            a.done()?;
            rebates::published(&root)
        }
        "settle" => {
            a.done()?;
            rebates::settle(&root, &stdin_json()?)
        }
        _ => Err("unknown rebates command".into()),
    }
}
fn command() -> Result<Option<J>> {
    let mut a = Args(std::env::args().skip(1).collect());
    if a.0.is_empty() || a.flag("--help") || a.flag("-h") {
        println!("{HELP}");
        return Ok(None);
    }
    a.flag("--json");
    let network = a
        .option("--network")?
        .or_else(|| std::env::var("ATLAS_NETWORK").ok())
        .unwrap_or_else(|| "mainnet".into());
    let network = match network.as_str() {
        "mainnet" => Network::Mainnet,
        "testnet" => Network::Testnet,
        _ => return Err("unknown network".into()),
    };
    let account = a
        .option("--account")?
        .or_else(|| std::env::var("ATLAS_ACCOUNT").ok());
    let cmd = a.take()?;
    let home = store::root()?;
    if cmd == "rebates"
        && !a.0.first().is_some_and(|s| {
            matches!(
                s.as_str(),
                "sync" | "distribute" | "prepare-payment" | "pay"
            )
        })
    {
        return rebate(&mut a, home).map(Some);
    }
    if account.is_none() && !matches!(cmd.as_str(), "markets" | "version" | "tiers") {
        return Err("set ATLAS_ACCOUNT or pass --account".into());
    }
    let c = Client::new(
        network,
        account.map(|s| bytes(&s)).transpose()?.unwrap_or([0; 20]),
        home,
    );
    let r = match cmd.as_str() {
        "buy" | "sell" | "cancel" => {
            let dry = a.flag("--dry-run");
            let id = a.option("--intent-id")?;
            let mut r = if cmd == "cancel" {
                let target = a.option("--client-id")?.ok_or("missing --client-id")?;
                let market = a.take()?;
                obj([
                    ("action", string("cancel")),
                    ("market", string(market)),
                    ("target", string(hex(&bytes::<16>(&target)?))),
                    ("intentId", id.map(string).unwrap_or(J::Null)),
                ])
            } else {
                let qty = a.take()?;
                let market = a.take()?;
                let mut o = Order::market(market, qty);
                o.limit = a.option("--limit")?;
                o.margin = a.option("--margin")?;
                o.tif = a.option("--tif")?;
                o.intent_id = id;
                o.post_only = a.flag("--post-only");
                o.reduce_only = a.flag("--reduce-only");
                o.request(&cmd)
            };
            a.done()?;
            if dry && let J::Obj(m) = &mut r {
                m.insert("dryRun".into(), J::Bool(true));
            }
            c.dispatch(&r)?
        }
        "rebates" => {
            let sub = a.take()?;
            match sub.as_str() {
                "sync" | "distribute" => {
                    let day = a.take()?;
                    a.done()?;
                    let token = std::env::var("ATLAS_BUILDER_READ_TOKEN")
                        .map_err(|_| "set a builder Main read token")?;
                    if sub == "distribute" {
                        c.distribute(&day, &token, payout_signature)?
                    } else {
                        c.sync_rebates(&day, &token)?
                    }
                }
                "prepare-payment" => {
                    let day = a.take()?;
                    let asset = a.take()?;
                    let wallet = bytes(&a.take()?)?;
                    a.done()?;
                    c.prepare_payment(&day, &asset, wallet)?
                }
                "pay" => {
                    let id = a.take()?;
                    let sig = if a.0.is_empty() {
                        None
                    } else {
                        Some(a.take()?)
                    };
                    a.done()?;
                    c.submit_payment(&id, sig.as_deref())?
                }
                _ => return Err("unknown operator command".into()),
            }
        }
        "init" => {
            let direct = a.flag("--unattributed");
            let b = a.option("--builder-id")?.or_else(|| {
                if direct {
                    None
                } else {
                    lz_atlas::onboarding::configured_builder(network)
                }
            });
            a.done()?;
            if direct == b.is_some() {
                return Err("choose --builder-id or --unattributed".into());
            }
            let plan = c.init(b.map(|v| bytes(&v)).transpose()?)?;
            if std::io::IsTerminal::is_terminal(&io::stderr())
                && plan.get("terms").is_some_and(|t| !t.is_null())
            {
                let terms: String = std::fs::read_to_string(plan.text("termsFile")?)
                    .map_err(|e| e.to_string())?
                    .chars()
                    .filter(|&c| {
                        (c >= ' ' || c == '\n' || c == '\t') && !('\x7f'..='\u{009f}').contains(&c)
                    })
                    .collect();
                eprintln!("{terms}");
            }
            plan
        }
        "init-builder" => {
            a.done()?;
            c.register_builder()?
        }
        "init-submit" => {
            let sig = if a.0.is_empty() {
                None
            } else {
                Some(a.take()?)
            };
            a.done()?;
            c.init_submit(sig.as_deref())?
        }
        "positions" => {
            a.done()?;
            c.positions()?
        }
        "balances" => {
            a.done()?;
            c.read("account/rpc", "atlas.getBalances", c.params())?
        }
        "markets" => {
            a.done()?;
            c.symbols()?
        }
        "tiers" => {
            a.done()?;
            c.read("account/rpc", "atlas.getBuilderTiers", obj([]))?
        }
        "version" => {
            a.done()?;
            c.version()?
        }
        "status" => {
            let id = a.take()?;
            a.done()?;
            c.status(&id)?
        }
        "session" => {
            let lease = a.flag("--lease-stdin");
            let manage = a.flag("--account-dead-man");
            a.done()?;
            if lease {
                std::thread::spawn(|| {
                    let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
                    std::process::exit(0)
                });
            }

            session::run_cli(c, manage)?;
            return Ok(None);
        }
        "watch" => {
            a.done()?;
            session::watch(&c, io::stdout().lock())?;
            return Ok(None);
        }
        "json" => {
            a.done()?;
            let input = stdin_json()?;
            if input.number("version")? != 1 {
                return Err("unsupported input version".into());
            }
            c.dispatch(input.field("request")?)?
        }
        "mcp" => {
            a.done()?;
            let stdin = io::stdin();
            let mut reader = io::BufReader::new(stdin.lock());
            let mut buf = Vec::new();
            loop {
                buf.clear();
                let n = (&mut reader)
                    .take(16_777_217)
                    .read_until(b'\n', &mut buf)
                    .map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                if buf.len() > 16_777_216 {
                    return Err("MCP input line too large".into());
                }
                while matches!(buf.last(), Some(b'\n' | b'\r')) {
                    buf.pop();
                }
                let line = std::str::from_utf8(&buf).map_err(|_| "invalid UTF-8 on MCP stdin")?;
                if let Some(j) = lz_atlas::agent::reply(&c, line) {
                    let mut out = io::stdout().lock();
                    writeln!(out, "{}", dump(&j))
                        .and_then(|_| out.flush())
                        .map_err(|e| e.to_string())?;
                }
            }
            return Ok(None);
        }
        _ => return Err(format!("unknown command {cmd}")),
    };
    Ok(Some(r))
}
fn main() {
    match command() {
        Ok(Some(j)) => {
            println!("{}", dump(&j));
            match j.get_str("status") {
                Some("unresolved") => std::process::exit(3),
                Some("refused") => std::process::exit(2),
                _ => {}
            }
        }
        Ok(None) => (),
        Err(e) => {
            eprintln!("{}", dump(&obj([("error", string(e))])));
            std::process::exit(1)
        }
    }
}
