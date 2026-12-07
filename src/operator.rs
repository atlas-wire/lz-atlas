#![forbid(unsafe_code)]
use crate::{
    Client, Result, bind,
    client::{next_rpc_request, set, validate_reply},
    hash::keccak256,
    json::*,
    native, rebates, store,
    wire::{self, bytes, hex},
};
use std::{collections::BTreeSet, path::PathBuf};
impl Client {
    fn private_page(&self, token: &str, method: &str, p: J) -> Result<J> {
        if !crate::client::valid_http_url(self.http_host()) {
            return Err("insecure ATLAS_API_URL".into());
        }
        let (id, body) = next_rpc_request(method, p);
        let (code, b) = native::http_auth(
            &format!("{}/account/rpc", self.http_host()),
            self.api.as_deref(),
            Some(&dump(&body)),
            Some(token),
        )?;
        if code != 200 {
            return Err(format!("builder read HTTP {code}"));
        }
        let j = parse(std::str::from_utf8(&b).map_err(|_| "invalid builder read")?)?;
        validate_reply(&j, id)?;
        if let Some(e) = j.get("error") {
            return Err(dump(e));
        }
        Ok(j.field("result")?.clone())
    }
    pub fn sync_rebates(&self, period: &str, token: &str) -> Result<J> {
        let day = rebates::monday(period)?;
        if day + 7 > rebates::today()? {
            return Err("payout week is still open".into());
        }
        let public = rebates::disclosed(&self.home, day)?;
        if public.number("operatorBps")?
            != u64::from(rebates::policy(&self.home, day)?.operator_bps())
        {
            return Err("published and local rebate shares differ for this earning week".into());
        }
        let start = day as u64 * 86400000;
        let end = start + 604800000;
        let mut credits = Vec::new();
        let mut wallets = Vec::new();
        for method in ["atlas.getBuilderPayouts", "atlas.getBuilderUsers"] {
            let users = method == "atlas.getBuilderUsers";
            let mut p = self.params();
            set(&mut p, "limit", num(500));
            if users {
                set(&mut p, "periodStart", num(start))
            }
            let mut seen = BTreeSet::new();
            loop {
                let page = self.private_page(token, method, p.clone())?;
                if users
                    && (page.number("periodStart")? != start || page.number("periodEnd")? != end)
                {
                    return Err("unexpected wallet attribution period".into());
                }
                for row in page.field("rows")?.array()? {
                    if users {
                        wallets.push(row.clone())
                    } else if row.number("periodStart")? == start
                        && row.text("kind")? == "builder_rebate"
                    {
                        credits.push(row.clone())
                    }
                }
                match page.field("nextCursor")? {
                    J::Null => break,
                    J::Str(cur) if seen.insert(cur.clone()) => set(&mut p, "cursor", string(cur)),
                    _ => return Err("invalid builder pagination cursor".into()),
                }
            }
            if credits.is_empty() {
                return Err("no credited builder rebate for this week".into());
            }
        }
        let asset = credits[0].text("asset")?.to_owned();
        let id = credits[0].number("assetId")?;
        if credits.iter().any(|r| {
            r.get_str("asset") != Some(&asset) || r.get("assetId").and_then(J::as_u64) != Some(id)
        }) {
            return Err("multi-asset payout needs asset-specific wallet attribution".into());
        }
        let assets = self.read("market/rpc", "atlas.getAssets", obj([]))?;
        let decimals = assets
            .array()?
            .iter()
            .find(|a| {
                a.get_str("symbol") == Some(&asset)
                    && a.get("assetId").and_then(J::as_u64) == Some(id)
            })
            .ok_or("unknown credited asset")?
            .number("decimals")?;
        let batch = obj([
            ("period", string(period)),
            ("chainId", num(self.network.chain().into())),
            ("builderMain", string(hex(&self.account))),
            ("asset", string(&asset)),
            ("assetId", num(id)),
            ("decimals", num(decimals)),
            ("credits", J::Arr(credits)),
            ("wallets", J::Arr(wallets)),
        ]);
        let manifest = rebates::settle(&self.home, &batch)?;
        let dir = self.path().join("verified");
        let _lock = store::lock(&dir)?;
        store::write_json(&dir.join(allocation_name(period, &asset)), &manifest)?;
        Ok(manifest)
    }
    fn payments(&self) -> PathBuf {
        self.path().join("payments")
    }
    pub fn distribute(
        &self,
        period: &str,
        token: &str,
        mut sign: impl FnMut(&J) -> Result<String>,
    ) -> Result<J> {
        let manifest = self.sync_rebates(period, token)?;
        let asset = manifest.text("asset")?;
        let mut receipts = Vec::new();
        for row in manifest.field("wallets")?.array()? {
            let recipient = bytes(row.text("walletAddress")?)?;
            if recipient == self.account || row.text("user")? == "0" {
                continue;
            }
            let plan = self.prepare_payment(period, asset, recipient)?;
            let receipt = if plan.get_str("status") == Some("paid") {
                plan
            } else {
                let signature = if plan.get("signedRaw").is_none() {
                    Some(sign(plan.field("typedData")?)?)
                } else {
                    None
                };
                self.submit_payment(plan.text("paymentId")?, signature.as_deref())?
            };
            if receipt.get_str("status") != Some("paid") {
                return Ok(receipt);
            }
            receipts.push(receipt);
        }
        Ok(obj([
            ("status", string("distributed")),
            ("period", string(period)),
            ("asset", string(asset)),
            ("receipts", J::Arr(receipts)),
        ]))
    }
    pub fn prepare_payment(
        &self,
        period: &str,
        asset: &str,
        recipient: wire::Address,
    ) -> Result<J> {
        if recipient == [0; 20] {
            return Err("zero recipient address".into());
        }
        rebates::monday(period)?;
        self.access("rebate-payout")?;
        self.verify_network()?;
        let file = self
            .path()
            .join("verified")
            .join(allocation_name(period, asset));
        let m = store::load(&file)?.ok_or("sync the finalized builder payout first")?;
        let to = hex(&recipient);
        let address = hex(&self.account);
        let row = m
            .field("wallets")?
            .array()?
            .iter()
            .find(|r| r.get_str("walletAddress") == Some(&to))
            .ok_or("wallet has no allocation")?;
        let amount = row.text("user")?;
        let scaled =
            i128::try_from(wire::units(amount, 12)?).map_err(|_| "transfer exceeds wire width")?;
        if scaled == 0 || recipient == self.account {
            return Err("no external payment due".into());
        }
        let asset_id: u32 = m
            .number("assetId")?
            .try_into()
            .map_err(|_| "invalid asset ID")?;
        let id = hex(&keccak256(
            dump(&J::Arr(vec![
                num(self.network.chain().into()),
                string(&address),
                string(period),
                string(asset),
                string(&to),
            ]))
            .as_bytes(),
        ));
        let p = self.payments();
        let _lock = store::lock(&p)?;
        if let Some(paid) = store::load(&p.join(&id))? {
            return Ok(paid);
        }
        let now = self.clock()? / 1000;
        let mut loaded_keys = None;
        if let Some(active) = store::load(&p.join("active.json"))?.filter(|v| !v.is_null())
            && store::load(&p.join(active.text("paymentId")?))?.is_none()
        {
            let replaceable = if active.number("expiresAt")? <= now
                && self.expired_unapplied(&active)?
            {
                let keys = self.read("account/rpc", "atlas.getKeys", self.params())?;
                if keys.text("walletAddress")? != address {
                    return Err("payouts require builder Main".into());
                }
                let ok = active
                    .get("typedData")
                    .and_then(|t| t.get("message"))
                    .and_then(|m| m.get("transaction"))
                    .and_then(|tx| tx.get("nonce"))
                    .and_then(|n| n.number("gapless_nonce").ok())
                    .is_some_and(|n| keys.number("ownerKeyNonce").ok().is_some_and(|cur| cur < n));
                loaded_keys = Some(keys);
                ok
            } else {
                false
            };
            if !replaceable {
                if active.text("paymentId")? == id {
                    return Ok(active);
                }
                return Err(format!(
                    "resolve owner payment {} before preparing another wallet",
                    active.text("paymentId")?
                ));
            }
        }
        let keys = match loaded_keys {
            Some(k) => k,
            None => {
                let k = self.read("account/rpc", "atlas.getKeys", self.params())?;
                if k.text("walletAddress")? != address {
                    return Err("payouts require builder Main".into());
                }
                k
            }
        };
        let owner = keys.text("ownerAddress")?;
        let last = store::load(&p.join("nonces").join(hex(&bytes::<20>(owner)?)))?
            .map(|v| v.as_u64().ok_or("invalid saved owner nonce"))
            .transpose()?
            .unwrap_or(0);
        let nonce = keys
            .number("ownerKeyNonce")?
            .max(last)
            .checked_add(1)
            .ok_or("owner nonce overflow")?;
        let expires = now + 900;
        let mut memo = [0; 64];
        memo[..32].copy_from_slice(&bytes::<32>(&id)?);
        let transfer = obj([
            ("account", string(&address)),
            ("toAccount", string(to)),
            ("asset", num(asset_id.into())),
            ("amount", string(scaled.to_string())),
            ("memo", string(hex(&memo))),
        ]);
        let typed = transfer_typed(
            self.network.chain(),
            &address,
            owner,
            nonce,
            expires,
            transfer,
        );
        let digest = bind::digest(&typed)?;
        let mut n = vec![0];
        n.extend(nonce.to_be_bytes());
        n.extend(expires.to_be_bytes());
        let mut cmd = wire::SEL_TRANSFER.to_vec();
        cmd.extend(self.account);
        cmd.extend(recipient);
        cmd.extend(asset_id.to_be_bytes());
        cmd.extend(scaled.to_be_bytes());
        cmd.extend(memo);
        let tx = wire::transaction(self.network.chain(), self.account, bytes(owner)?, &n, &cmd);
        let plan = obj([
            ("paymentId", string(id)),
            ("status", string("ownerSignatureRequired")),
            ("asset", string(asset)),
            ("amount", string(amount)),
            ("owner", string(owner)),
            ("recipient", string(hex(&recipient))),
            ("expiresAt", num(expires)),
            ("txId", string(hex(&digest))),
            ("txBytes", string(hex(&tx))),
            ("typedData", typed),
        ]);
        store::write_json(&p.join("active.json"), &plan)?;
        Ok(plan)
    }
    pub fn submit_payment(&self, id: &str, signature: Option<&str>) -> Result<J> {
        bytes::<32>(id)?;
        self.access("rebate-payout")?;
        self.verify_network()?;
        let p = self.payments();
        let _lock = store::lock(&p)?;
        if let Some(paid) = store::load(&p.join(id))? {
            return Ok(paid);
        }
        let file = p.join("active.json");
        let mut plan = store::load(&file)?.ok_or("prepare payout first")?;
        if plan.text("paymentId")? != id {
            return Err("payment ID does not match pending owner transfer".into());
        }
        let txid = plan.text("txId")?.to_owned();
        let receipt = |c: &Client| -> Result<Option<J>> {
            let r = c.read(
                "account/rpc",
                "atlas.getTransactionReceipt",
                obj([("txId", string(&txid))]),
            )?;
            Ok(
                (r.get_str("txId") == Some(&txid) && r.get_str("status") == Some("committed"))
                    .then_some(r),
            )
        };
        let prior = receipt(self)?;
        let evidence = if let Some(booked) = prior {
            Some(booked)
        } else {
            if self.clock()? / 1000 >= plan.number("expiresAt")? {
                return Err(
                    "payment expired; reconcile venue history before replacing this payment".into(),
                );
            }
            let raw = if let Some(s) = plan.get_str("signedRaw") {
                s.to_owned()
            } else {
                let mut sig = bytes::<65>(signature.ok_or("owner signature required")?)?;
                if matches!(sig[64], 27 | 28) {
                    sig[64] -= 27
                }
                let digest = bind::digest(plan.field("typedData")?)?;
                if hex(&digest) != txid
                    || hex(&native::recovered(&digest, &sig)?) != plan.text("owner")?
                {
                    return Err("invalid payout owner signature".into());
                }
                let tx = bytes::<{ 4 + 20 + 20 + 17 + 2 + 20 + 20 + 4 + 16 + 64 }>(
                    plan.text("txBytes")?,
                )?;
                let raw = wire::envelope(&tx, Some(self.network.chain().into()), sig);
                set(&mut plan, "signedRaw", string(&raw));
                set(&mut plan, "status", string("unresolved"));
                store::write_json(&file, &plan)?;
                raw
            };
            let r = self.request(
                "seq/tx",
                "atlas.sendRawTransaction",
                J::Arr(vec![string(raw)]),
            );
            match r.ok().and_then(|j| j.get("result").cloned()) {
                Some(v)
                    if v.get_str("transferId") == Some(&txid)
                        && v.get_str("status") == Some("ok") =>
                {
                    Some(v)
                }
                _ => receipt(self)?,
            }
        };
        if let Some(v) = evidence {
            let nonce = plan
                .field("typedData")?
                .field("message")?
                .field("transaction")?
                .field("nonce")?
                .number("gapless_nonce")?;
            store::write_json(
                &p.join("nonces")
                    .join(hex(&bytes::<20>(plan.text("owner")?)?)),
                &num(nonce),
            )?;
            let paid = obj([
                ("status", string("paid")),
                ("paymentId", string(id)),
                ("txId", string(txid)),
                ("recipient", plan.field("recipient")?.clone()),
                ("asset", plan.field("asset")?.clone()),
                ("amount", plan.field("amount")?.clone()),
                ("receipt", v),
            ]);
            store::write_json(&p.join(id), &paid)?;
            store::write_json(&file, &J::Null)?;
            Ok(paid)
        } else {
            Ok(obj([
                ("status", string("unresolved")),
                ("paymentId", string(id)),
                ("txId", string(txid)),
            ]))
        }
    }
}
fn allocation_name(period: &str, asset: &str) -> String {
    format!("{}-{}.json", period, hex(&keccak256(asset.as_bytes())))
}
fn transfer_typed(chain: u32, authority: &str, owner: &str, n: u64, expires: u64, cmd: J) -> J {
    fn fields(pairs: &[(&str, &str)]) -> J {
        J::Arr(
            pairs
                .iter()
                .map(|(n, t)| obj([("name", string(*n)), ("type", string(*t))]))
                .collect(),
        )
    }
    let types = obj([
        (
            "EIP712Domain",
            fields(&[
                ("name", "string"),
                ("version", "string"),
                ("chainId", "uint256"),
                ("salt", "bytes32"),
            ]),
        ),
        (
            "AtlasTransaction",
            fields(&[
                ("txType", "uint8"),
                ("sigSuite", "bytes1"),
                ("transaction", "Transaction_Gapless"),
            ]),
        ),
        (
            "Transaction_Gapless",
            fields(&[
                ("chainId", "uint32"),
                ("authority", "address"),
                ("signer", "address"),
                ("nonce", "Nonce_Gapless"),
                ("selector", "bytes2"),
                ("command", "Transfer"),
            ]),
        ),
        (
            "Nonce_Gapless",
            fields(&[
                ("Gapless", "bool"),
                ("gapless_nonce", "uint64"),
                ("expires_at", "uint64"),
            ]),
        ),
        (
            "Transfer",
            fields(&[
                ("account", "address"),
                ("toAccount", "address"),
                ("asset", "uint32"),
                ("amount", "int128"),
                ("memo", "bytes"),
            ]),
        ),
    ]);
    let tx = obj([
        ("chainId", num(chain.into())),
        ("authority", string(authority)),
        ("signer", string(owner)),
        (
            "nonce",
            obj([
                ("Gapless", J::Bool(true)),
                ("gapless_nonce", string(n.to_string())),
                ("expires_at", string(expires.to_string())),
            ]),
        ),
        ("selector", string(hex(&wire::SEL_TRANSFER))),
        ("command", cmd),
    ]);
    obj([
        ("types", types),
        ("primaryType", string("AtlasTransaction")),
        (
            "domain",
            obj([
                ("chainId", num(chain.into())),
                ("name", string("atlas")),
                ("version", string("1")),
                ("salt", string(hex(&keccak256(b"atlas")))),
            ]),
        ),
        (
            "message",
            obj([
                ("txType", num(0)),
                ("sigSuite", string("0x11")),
                ("transaction", tx),
            ]),
        ),
    ])
}
#[cfg(test)]
mod vector {
    use super::*;
    #[test]
    fn atlas_transfer_digest_and_owner_signature() {
        let owner = "0xf39fd6e51aad88f6f4ce6ab8827279cfffb92266";
        let mut memo = [0; 64];
        memo[..6].copy_from_slice(b"ord-42");
        let t = transfer_typed(
            33003,
            owner,
            owner,
            1,
            1800000000,
            obj([
                ("account", string(owner)),
                (
                    "toAccount",
                    string("0x71d4b8e2a5c9f3b6d0e7a1c4f8b2d5e9a3c6f0b4"),
                ),
                ("asset", num(1)),
                ("amount", string("50000000000000")),
                ("memo", string(hex(&memo))),
            ]),
        );
        let d = bind::digest(&t).unwrap();
        assert_eq!(
            hex(&d),
            "0x9536c8683d4a1e4ca1151d102100693d06697915acf9e6aae652bc0bdba6d62e"
        );
        let sig=bytes("0xc305a9f6ca3869eecc68651440647398ed38201aa7fdd0fc53430ff46ce2f7d71d165d747da37431fab5c900323c81b0aea1d3483c26f3fe3e1711bcc53f920b01").unwrap();
        assert_eq!(hex(&native::recovered(&d, &sig).unwrap()), owner)
    }
}
