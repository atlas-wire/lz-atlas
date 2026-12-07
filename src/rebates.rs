#![forbid(unsafe_code)]
use crate::{
    Result,
    hash::keccak256,
    json::*,
    store,
    wire::{bytes, decimal, hex, units},
};
use std::{
    collections::BTreeSet,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
const BASIS: u128 = 10000;
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Split {
    operator: u16,
}
impl Default for Split {
    fn default() -> Self {
        Self { operator: 3000 }
    }
}
impl Split {
    pub fn new(operator_bps: u16) -> Result<Self> {
        if operator_bps > 10000 {
            Err("operator share exceeds 100%".into())
        } else {
            Ok(Self {
                operator: operator_bps,
            })
        }
    }
    pub fn operator_bps(self) -> u16 {
        self.operator
    }
    pub fn user_bps(self) -> u16 {
        10000 - self.operator
    }
    pub fn allocate(self, credited: u128) -> (u128, u128) {
        let share = u128::from(self.user_bps());
        let user = credited / BASIS * share + (credited % BASIS) * share / BASIS;
        (credited - user, user)
    }
    fn transferable(self, credited: u128, scale: u32) -> (u128, u128) {
        let (_, user) = self.allocate(credited);
        let quantum = 10u128.pow(scale.saturating_sub(12));
        let user = user - user % quantum;
        (credited - user, user)
    }
    pub fn json(self) -> J {
        obj([
            ("operatorBps", num(self.operator.into())),
            ("userBps", num(self.user_bps().into())),
        ])
    }
}
pub fn today() -> Result<i64> {
    Ok((SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs()
        / 86400) as i64)
}
pub fn monday(s: &str) -> Result<i64> {
    let bad = "expected a UTC Monday as YYYY-MM-DD";
    if s.len() != 10
        || !s.is_ascii()
        || &s[4..5] != "-"
        || &s[7..8] != "-"
        || ![&s[..4], &s[5..7], &s[8..]]
            .iter()
            .all(|v| v.bytes().all(|c| c.is_ascii_digit()))
    {
        return Err(bad.into());
    }
    let y: i64 = s[..4].parse().unwrap();
    let m: i64 = s[5..7].parse().unwrap();
    let d: i64 = s[8..].parse().unwrap();
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    if y < 1970
        || !(1..=12).contains(&m)
        || d < 1
        || d > [
            31,
            28 + i64::from(leap),
            31,
            30,
            31,
            30,
            31,
            31,
            30,
            31,
            30,
            31,
        ][(m - 1) as usize]
    {
        return Err(bad.into());
    }
    let y = y - i64::from(m <= 2);
    let era = y / 400;
    let yr = y % 400;
    let mo = if m > 2 { m - 3 } else { m + 9 };
    let day = era * 146097 + yr * 365 + yr / 4 - yr / 100 + (153 * mo + 2) / 5 + d - 1 - 719468;
    if (day + 3) % 7 != 0 {
        return Err(bad.into());
    }
    Ok(day)
}
fn entries(root: &Path) -> Result<Vec<J>> {
    let j = store::load(&root.join("rebate-policy.json"))?.unwrap_or(J::Arr(vec![]));
    validate_rows(&j)
}
fn validate_rows(j: &J) -> Result<Vec<J>> {
    let rows = j.array()?;
    let mut last = -1;
    for row in rows {
        let day = monday(row.text("effective")?)?;
        if day <= last {
            return Err("policy dates out of order".into());
        }
        split_row(row)?;
        last = day;
    }
    Ok(rows.to_vec())
}
fn split_row(j: &J) -> Result<Split> {
    Split::new(
        j.number("operatorBps")?
            .try_into()
            .map_err(|_| "invalid operator share")?,
    )
}
pub fn policy(root: &Path, day: i64) -> Result<Split> {
    select(&entries(root)?, day)
}
fn select(rows: &[J], day: i64) -> Result<Split> {
    let mut split = Split::default();
    for row in rows {
        if monday(row.text("effective")?)? > day {
            break;
        }
        split = split_row(row)?
    }
    Ok(split)
}
pub fn schedule(root: &Path, date: &str, operator_percent: &str) -> Result<J> {
    let day = monday(date)?;
    let split = Split::new(
        units(operator_percent, 2)?
            .try_into()
            .map_err(|_| "invalid percentage")?,
    )?;
    let _lock = store::lock(root)?;
    let mut all = entries(root)?;
    let row = obj([
        ("effective", string(date)),
        ("operatorBps", num(split.operator.into())),
    ]);
    if all.last() == Some(&row) {
        return Ok(row);
    }
    if day <= today()?
        || all
            .last()
            .is_some_and(|x| x.get_str("effective") >= Some(date))
    {
        return Err("changes must start on a future Monday after the last scheduled change".into());
    }
    all.push(row.clone());
    store::write_json(&root.join("rebate-policy.json"), &J::Arr(all))?;
    Ok(row)
}
pub fn quote(root: &Path, day: i64, value: &str, scale: u32) -> Result<J> {
    let share = disclosed(root, day)?;
    let split = split_row(&share)?;
    let (op, user) = split.transferable(units(value, scale)?, scale);
    Ok(obj([
        ("policy", split.json()),
        ("operator", string(decimal(op, scale)?)),
        ("user", string(decimal(user, scale)?)),
    ]))
}
pub fn settle(root: &Path, j: &J) -> Result<J> {
    let date = j.text("period")?;
    let start = monday(date)?;
    if start + 7 > today()? {
        return Err("payout period is still open".into());
    }
    let asset = j.text("asset")?;
    if asset.is_empty()
        || asset.len() > 32
        || !asset
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
    {
        return Err("invalid asset".into());
    }
    let scale: u32 = j
        .number("decimals")?
        .try_into()
        .map_err(|_| "invalid precision")?;
    let _lock = store::lock(root)?;
    let split = policy(root, start)?;
    let chain = j.number("chainId")?;
    let builder = hex(&bytes::<20>(j.text("builderMain")?)?);
    let asset_id = j.number("assetId")?;
    if !matches!(chain, 33003 | 43003) || asset_id > u32::MAX as u64 || scale > 38 {
        return Err("invalid settlement network, asset or precision".into());
    }
    let mut ids = BTreeSet::new();
    let mut credited = 0u128;
    let now = UNIX_EPOCH.elapsed().map_err(|e| e.to_string())?.as_millis();
    for credit in j.field("credits")?.array()? {
        let id = credit.text("payoutId")?;
        if credit.text("creditedAccountAddress")? != builder
            || credit.number("assetId")? != asset_id
            || credit.text("kind")? != "builder_rebate"
            || credit.text("asset")? != asset
            || credit.number("periodStart")? != start as u64 * 86400000
            || credit.number("periodEnd")? != (start + 7) as u64 * 86400000
            || credit.number("paidAt")? < (start + 7) as u64 * 86400000
            || u128::from(credit.number("paidAt")?) > now
            || id.is_empty()
            || !ids.insert(id)
        {
            return Err("duplicate or mismatched payout credit".into());
        }
        credited = credited
            .checked_add(units(credit.text("amount")?, scale)?)
            .ok_or("credit overflow")?;
    }
    if ids.is_empty() {
        return Err("missing credited payout".into());
    }
    let mut rows = std::collections::BTreeMap::new();
    let (mut total, mut user_total) = (0u128, 0u128);
    for w in j.field("wallets")?.array()? {
        let address = hex(&bytes::<20>(w.text("walletAddress")?)?);
        let n = units(w.text("builderRebate")?, scale)?;
        let (op, user) = split.transferable(n, scale);
        let row = obj([
            ("walletAddress", string(&address)),
            ("credited", string(decimal(n, scale)?)),
            ("operator", string(decimal(op, scale)?)),
            ("user", string(decimal(user, scale)?)),
        ]);
        if rows.insert(address, row).is_some() {
            return Err("duplicate wallet".into());
        }
        total = total.checked_add(n).ok_or("wallet total overflow")?;
        user_total = user_total.checked_add(user).ok_or("allocation overflow")?;
    }
    if total != credited {
        return Err("wallet rows do not reconcile to credited payouts".into());
    }
    let manifest = obj([
        ("status", string("allocated")),
        ("builderMain", string(&builder)),
        ("chainId", num(chain)),
        ("assetId", num(asset_id)),
        ("period", string(date)),
        ("asset", string(asset)),
        ("decimals", num(scale.into())),
        ("policy", split.json()),
        ("payoutIds", J::Arr(ids.into_iter().map(string).collect())),
        ("credited", string(decimal(total, scale)?)),
        ("operator", string(decimal(total - user_total, scale)?)),
        ("user", string(decimal(user_total, scale)?)),
        ("wallets", J::Arr(rows.into_values().collect())),
    ]);
    let path = root
        .join("allocations")
        .join(chain.to_string())
        .join(&builder)
        .join(format!("{date}-{}.json", hex(&keccak256(asset.as_bytes()))));
    if let Some(old) = store::load(&path)? {
        if old != manifest {
            return Err("conflicting allocation for this closed period and asset".into());
        }
        return Ok(old);
    }
    store::write_json(&path, &manifest)?;
    Ok(manifest)
}

pub fn published(root: &Path) -> Result<J> {
    Ok(obj([
        ("version", num(1)),
        (
            "defaultOperatorBps",
            num(Split::default().operator_bps().into()),
        ),
        ("changes", J::Arr(entries(root)?)),
    ]))
}
pub fn disclosed(root: &Path, day: i64) -> Result<J> {
    let url = std::env::var("ATLAS_REBATE_POLICY_URL")
        .ok()
        .or_else(|| option_env!("LZ_ATLAS_REBATE_POLICY_URL").map(str::to_owned));
    let (policy, source) = if let Some(url) = url {
        if !url.starts_with("https://") {
            return Err("public policy requires HTTPS".into());
        }
        let (code, body) = crate::native::http(&url, None, None)?;
        if code != 200 {
            return Err(format!("public rebate policy returned HTTP {code}"));
        }
        (
            parse(std::str::from_utf8(&body).map_err(|_| "invalid public policy")?)?,
            url,
        )
    } else {
        (published(root)?, "local operator policy".into())
    };
    if policy.number("version")? != 1
        || policy.number("defaultOperatorBps")? != u64::from(Split::default().operator_bps())
    {
        return Err("invalid published rebate policy".into());
    }
    let changes = validate_rows(policy.field("changes")?)?;
    let active = select(&changes, day)?;
    Ok(obj([
        ("operatorBps", num(active.operator_bps().into())),
        ("userBps", num(active.user_bps().into())),
        ("changes", J::Arr(changes)),
        ("source", string(source)),
    ]))
}
