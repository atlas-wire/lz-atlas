#![forbid(unsafe_code)]
use crate::{
    Client, Key, Result, bind,
    client::set,
    hash::keccak256,
    json::*,
    native, rebates, store,
    wire::{self, Address, bytes, hex},
};
pub fn configured_builder(network: crate::Network) -> Option<String> {
    std::env::var("ATLAS_BUILDER_ID").ok().or_else(|| {
        match network {
            crate::Network::Mainnet => option_env!("LZ_ATLAS_MAINNET_BUILDER_ID"),
            crate::Network::Testnet => option_env!("LZ_ATLAS_TESTNET_BUILDER_ID"),
        }
        .map(str::to_owned)
    })
}
impl Client {
    pub fn init(&self, builder: Option<Address>) -> Result<J> {
        self.prepare_bind(builder, "enableTrading")
    }
    pub fn register_builder(&self) -> Result<J> {
        self.prepare_bind(None, "enableBuilder")
    }
    fn prepare_bind(&self, builder: Option<Address>, kind: &str) -> Result<J> {
        self.access(kind)?;
        self.verify_network()?;
        if builder == Some([0; 20]) || self.account == [0; 20] {
            return Err("account and builder must be nonzero".into());
        }
        let path = self.path();
        let _lock = store::lock(&path.join("setup"))?;
        let pw = native::password()?;
        let keyfile = path.join("instruction.key");
        let key = match store::read_secret(&keyfile)? {
            Some(data) => Key::open(&data, pw.as_bytes())?,
            None => {
                let mut k = Key::generate()?;
                store::save(&keyfile, &k.seal(pw.as_bytes())?)?;
                k
            }
        };
        let instruction = key.address()?;
        let state = self.request("account/rpc", "atlas.getKeys", self.params())?;
        let (authority, owner, nonce) = if let Some(k) = state.get("result") {
            let prior_plan = store::load(&path.join("setup.json"))?;
            let same_builder = builder.is_none()
                || prior_plan.as_ref().and_then(|p| p.get_str("builderId"))
                    == builder.map(|b| hex(&b)).as_deref();
            if kind == "enableTrading" && same_builder && self.binding(&key)? {
                let prior = store::load(&path.join("activation.json"))?;
                return Ok(obj([
                    ("status", string("bound")),
                    (
                        "rebatePolicy",
                        rebates::disclosed(&self.home, rebates::today()?)?,
                    ),
                    ("account", string(hex(&self.account))),
                    ("instructionKey", string(hex(&instruction))),
                    ("activation", prior.unwrap_or(J::Null)),
                ]));
            }
            (
                bytes(k.text("walletAddress")?)?,
                bytes(k.text("ownerAddress")?)?,
                k.number("ownerKeyNonce")?
                    .checked_add(1)
                    .ok_or("owner nonce overflow")?,
            )
        } else if state.field("error")?.get("code").and_then(J::as_i64) == Some(-12015) {
            (self.account, self.account, 1)
        } else {
            return Err(dump(state.field("error")?));
        };
        if instruction == owner {
            return Err("instruction key matches owner".into());
        }
        let builder_id = builder.map(|b| string(hex(&b))).unwrap_or(J::Null);
        let operator = std::env::var("ATLAS_OPERATOR_NAME")
            .ok()
            .or_else(|| option_env!("LZ_ATLAS_OPERATOR_NAME").map(str::to_owned))
            .map(string)
            .unwrap_or(J::Null);
        let now = self.clock()? / 1000;
        if let Some(old) = store::load(&path.join("setup.json"))? {
            if old.get("signedRaw").is_some() {
                let r = self.receipt(old.text("txId")?)?;
                if r.get_str("status") == Some("committed") {
                    return Err(
                        "previous signed onboarding already committed; repeat init-submit to reconcile"
                            .into(),
                    );
                }
                if !r.is_null() || (now < old.number("expiresAt")? && old.number("nonce")? >= nonce)
                {
                    return Err(
                        "previous signed onboarding is pending; repeat init-submit to reconcile"
                            .into(),
                    );
                }
            }
            if old.get_str("kind") == Some(kind)
                && old.number("expiresAt")? > now
                && old.number("nonce")? == nonce
                && old.field("builderId")? == &builder_id
                && old.get("operatorName") == Some(&operator)
                && old.text("owner")? == hex(&owner)
                && old.get("rebatePolicy")
                    == Some(&rebates::disclosed(&self.home, rebates::today()?)?)
            {
                return Ok(old);
            }
        }
        let sub = self.account != authority;
        if sub && (builder.is_some() || kind == "enableBuilder") {
            return Err(
                "stamp the wallet on Main; sub-account bindings inherit its attribution".into(),
            );
        }
        let mut statements = Vec::new();
        let mut terms_meta = J::Null;
        if !sub {
            let terms = self.read("account/rpc", "atlas.getTerms", obj([]))?;
            let [record] = terms.array()? else {
                return Err("expected one active ATLAS terms version".into());
            };
            let t = record.field("terms")?;
            let url = record.text("documentUrl")?;
            let secure = url.starts_with("https://")
                || (self.http_host().starts_with("http://127.0.0.1:")
                    && url == format!("{}/terms", self.http_host()));
            if !secure {
                return Err("insecure terms URL".into());
            }
            let (code, body) = native::http(url, None, None)?;
            if code != 200 || hex(&keccak256(&body)) != t.text("contentHash")? {
                return Err("terms content hash mismatch".into());
            }
            store::save(&path.join("terms.md"), &body)?;
            terms_meta = record.clone();
            statements.push((
                "Atlas Terms of Use".into(),
                format!(
                    "{}@{} {}",
                    t.text("id")?,
                    t.text("version")?,
                    t.text("contentHash")?
                ),
            ));
            if let Some(b) = builder {
                statements.push(("Builder".into(), hex(&b)))
            }
            statements.push(("Request".into(), kind.into()));
        }
        let chain = self.network.chain();
        let expiry = now + 900;
        let typed = bind::build_atlas_set_instruction_key_bind_eip712_json(
            chain,
            chain.into(),
            authority,
            owner,
            self.account,
            instruction,
            nonce,
            expiry,
            &statements,
        );
        store::write_json(&path.join("owner-typed-data.json"), &typed)?;
        let plan = obj([
            ("status", string("ownerSignatureRequired")),
            ("kind", string(kind)),
            ("account", string(hex(&self.account))),
            ("authority", string(hex(&authority))),
            ("owner", string(hex(&owner))),
            ("instructionKey", string(hex(&instruction))),
            ("builderId", builder_id),
            ("operatorName", operator),
            (
                "attribution",
                string(
                    "An accepted first Builder ID stamp is permanent. An existing stamp belongs to its original builder.",
                ),
            ),
            ("builderSurchargeBps", num(0)),
            (
                "rebatePolicy",
                rebates::disclosed(&self.home, rebates::today()?)?,
            ),
            ("terms", terms_meta),
            (
                "termsFile",
                string(path.join("terms.md").display().to_string()),
            ),
            (
                "typedDataFile",
                string(path.join("owner-typed-data.json").display().to_string()),
            ),
            ("txId", string(hex(&bind::digest(&typed)?))),
            ("expiresAt", num(expiry)),
            ("nonce", num(nonce)),
            ("typedData", typed),
        ]);
        store::write_json(&path.join("setup.json"), &plan)?;
        Ok(plan)
    }
    pub fn init_submit(&self, signature: Option<&str>) -> Result<J> {
        self.verify_network()?;
        let path = self.path();
        let _lock = store::lock(&path.join("setup"))?;
        let file = path.join("setup.json");
        let mut plan = store::load(&file)?.ok_or("run init first")?;
        let kind = plan.text("kind")?.to_owned();
        if !matches!(kind.as_str(), "enableTrading" | "enableBuilder") {
            return Err("invalid bind request".into());
        }
        self.access(&kind)?;
        let typed = plan.field("typedData")?;
        let digest = bind::digest(typed)?;
        let tx = typed.field("message")?.field("transaction")?;
        let cmd = tx.field("command")?;
        let account = bytes(cmd.text("account")?)?;
        let authority = bytes(tx.text("authority")?)?;
        let signer = bytes(tx.text("signer")?)?;
        if tx.number("chainId")? != u64::from(self.network.chain())
            || account != self.account
            || hex(&digest) != plan.text("txId")?
        {
            return Err("saved bind identity mismatch".into());
        }
        let statements = cmd.field("change")?.field("statements")?.clone();
        let mut nonce = vec![0];
        nonce.extend(tx.field("nonce")?.number("gapless_nonce")?.to_be_bytes());
        nonce.extend(tx.field("nonce")?.number("expires_at")?.to_be_bytes());
        let mut command = wire::SEL_SET_INSTRUCTION_KEY.to_vec();
        command.extend(account);
        command.extend(bytes::<20>(cmd.text("instructionKey")?)?);
        command.extend([0, 3]);
        command.extend([0; 16]);
        command.push(1);
        command.extend(bind::hash_value(
            "Statement[]",
            &statements,
            typed.field("types")?,
        )?);
        let raw = if let Some(raw) = plan.get_str("signedRaw") {
            raw.to_string()
        } else {
            if self.clock()? / 1000 >= plan.number("expiresAt")? {
                return Err("owner signature request expired; run init again".into());
            }
            let mut sig = bytes::<65>(signature.ok_or("owner signature hex required")?)?;
            if sig[64] == 27 || sig[64] == 28 {
                sig[64] -= 27
            }
            if native::recovered(&digest, &sig)? != signer {
                return Err("signature does not recover the wallet owner".into());
            }
            let raw = wire::envelope(
                &wire::transaction(self.network.chain(), authority, signer, &nonce, &command),
                Some(self.network.chain().into()),
                sig,
            );
            set(&mut plan, "signedRaw", string(&raw));
            store::write_json(&file, &plan)?;
            raw
        };
        let (method, params) = if authority == account {
            (
                "atlas.sendWalletReadyRequest",
                J::Arr(vec![string(&kind), string(raw), statements]),
            )
        } else {
            ("atlas.sendRawTransaction", J::Arr(vec![string(raw)]))
        };
        let reply = self.request("seq/tx", method, params)?;
        let Some(result) = reply.get("result") else {
            let err = reply.field("error")?;
            let code = err.get("code").and_then(J::as_i64);
            if crate::client::definite(code)
                || matches!(code, Some(-12023 | -20010 | -20011 | -20012 | -20013))
            {
                if let J::Obj(fields) = &mut plan {
                    fields.remove("signedRaw");
                }
                store::write_json(&file, &plan)?;
            }
            return Err(format!("onboarding requires reconciliation: {}", dump(err)));
        };
        if !matches!(
            result.get_str("type"),
            Some("enableTradingApplied" | "enableBuilderApplied" | "setInstructionKeyApplied")
        ) {
            return Err("unexpected onboarding result; retain original signed request".into());
        }
        store::write_json(&path.join("activation.json"), result)?;
        let key = self.key()?;
        let bound = self.binding(&key)?;
        let state = self.read("account/rpc", "atlas.getAccountState", self.params())?;
        if bound {
            set(&mut plan, "status", string("bound"));
            if let J::Obj(fields) = &mut plan {
                fields.remove("signedRaw");
            }
            store::write_json(&file, &plan)?
        }
        Ok(obj([
            ("bindingVerified", J::Bool(bound)),
            ("walletState", state.field("walletState")?.clone()),
            ("activation", result.clone()),
        ]))
    }
}
