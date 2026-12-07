#![forbid(unsafe_code)]
use crate::{hash::keccak256, json::*, wire::hex};
fn typed_field(name: &str, ty: &str) -> JsonVal {
    json_obj([("name", json_str(name)), ("type", json_str(ty))])
}

#[allow(clippy::too_many_arguments)]
pub fn build_atlas_set_instruction_key_bind_eip712_json(
    atlas_chain_id: u32,
    domain_chain_id: u64,
    authority: [u8; 20],
    owner_addr: [u8; 20],
    account_addr: [u8; 20],
    instruction_key: [u8; 20],
    gapless_nonce: u64,
    expires_at: u64,
    statements: &[(String, String)],
) -> JsonVal {
    let owner_hex = hex(&owner_addr);
    let account_hex = hex(&account_addr);
    let inst_hex = hex(&instruction_key);
    let salt_hex = hex(&keccak256(b"atlas"));

    let stmts_arr = JsonVal::Arr(
        statements
            .iter()
            .map(|(l, v)| json_obj([("label", json_str(l)), ("value", json_str(v))]))
            .collect(),
    );

    let types_obj = json_obj([
        (
            "AtlasTransaction",
            JsonVal::Arr(vec![
                typed_field("txType", "uint8"),
                typed_field("sigSuite", "bytes1"),
                typed_field("transaction", "Transaction_Gapless_Bind"),
            ]),
        ),
        (
            "BuilderFeeCap",
            JsonVal::Arr(vec![
                typed_field("perpBps", "int64"),
                typed_field("spotBps", "int64"),
            ]),
        ),
        (
            "EIP712Domain",
            JsonVal::Arr(vec![
                typed_field("name", "string"),
                typed_field("version", "string"),
                typed_field("chainId", "uint256"),
                typed_field("salt", "bytes32"),
            ]),
        ),
        (
            "KeyChange_Bind",
            JsonVal::Arr(vec![
                typed_field("Bind", "bool"),
                typed_field("scope", "uint8"),
                typed_field("builderFeeCap", "BuilderFeeCap"),
                typed_field("nonceMode", "uint8"),
                typed_field("statements", "Statement[]"),
            ]),
        ),
        (
            "Nonce_Gapless",
            JsonVal::Arr(vec![
                typed_field("Gapless", "bool"),
                typed_field("gapless_nonce", "uint64"),
                typed_field("expires_at", "uint64"),
            ]),
        ),
        (
            "SetInstructionKey_Bind",
            JsonVal::Arr(vec![
                typed_field("account", "address"),
                typed_field("instructionKey", "address"),
                typed_field("change", "KeyChange_Bind"),
            ]),
        ),
        (
            "Statement",
            JsonVal::Arr(vec![
                typed_field("label", "string"),
                typed_field("value", "string"),
            ]),
        ),
        (
            "Transaction_Gapless_Bind",
            JsonVal::Arr(vec![
                typed_field("chainId", "uint32"),
                typed_field("authority", "address"),
                typed_field("signer", "address"),
                typed_field("nonce", "Nonce_Gapless"),
                typed_field("selector", "bytes2"),
                typed_field("command", "SetInstructionKey_Bind"),
            ]),
        ),
    ]);

    let domain_obj = json_obj([
        ("chainId", json_u64(domain_chain_id)),
        ("name", json_str("atlas")),
        ("salt", json_str(&salt_hex)),
        ("version", json_str("1")),
    ]);

    let msg_obj = json_obj([
        ("sigSuite", json_str("0x11")),
        (
            "transaction",
            json_obj([
                ("authority", json_str(hex(&authority))),
                ("chainId", json_u64(atlas_chain_id as u64)),
                (
                    "command",
                    json_obj([
                        ("account", json_str(&account_hex)),
                        (
                            "change",
                            json_obj([
                                ("Bind", JsonVal::Bool(true)),
                                (
                                    "builderFeeCap",
                                    json_obj([
                                        ("perpBps", json_str("0")),
                                        ("spotBps", json_str("0")),
                                    ]),
                                ),
                                ("nonceMode", json_u64(1)),
                                ("scope", json_u64(3)),
                                ("statements", stmts_arr),
                            ]),
                        ),
                        ("instructionKey", json_str(&inst_hex)),
                    ]),
                ),
                (
                    "nonce",
                    json_obj([
                        ("Gapless", JsonVal::Bool(true)),
                        ("expires_at", json_str(expires_at.to_string())),
                        ("gapless_nonce", json_str(gapless_nonce.to_string())),
                    ]),
                ),
                ("selector", json_str(hex(&wire::SEL_SET_INSTRUCTION_KEY))),
                ("signer", json_str(&owner_hex)),
            ]),
        ),
        ("txType", json_u64(0)),
    ]);

    json_obj([
        ("domain", domain_obj),
        ("message", msg_obj),
        ("primaryType", json_str("AtlasTransaction")),
        ("types", types_obj),
    ])
}

use crate::{Result, wire};
use std::collections::BTreeSet;
fn describe(t: &str, types: &J) -> Result<String> {
    let mut fields = Vec::new();
    for f in types.field(t)?.array()? {
        fields.push(format!("{} {}", f.text("type")?, f.text("name")?))
    }
    Ok(format!("{t}({})", fields.join(",")))
}
fn deps<'a>(t: &'a str, types: &'a J, out: &mut BTreeSet<&'a str>) -> Result<()> {
    for f in types.field(t)?.array()? {
        let s = f.text("type")?.trim_end_matches("[]");
        if types.get(s).is_some() && out.insert(s) {
            deps(s, types, out)?
        }
    }
    Ok(())
}
pub(crate) fn hash_value(t: &str, v: &J, types: &J) -> Result<[u8; 32]> {
    if let Some(inner) = t.strip_suffix("[]") {
        let mut h = crate::hash::Keccak256::new();
        for e in v.array()? {
            h.update(&hash_value(inner, e, types)?)
        }
        return Ok(h.finalize());
    }
    if types.get(t).is_some() {
        let mut d = BTreeSet::new();
        deps(t, types, &mut d)?;
        let mut name = describe(t, types)?;
        for s in d {
            name += &describe(s, types)?
        }
        let mut h = crate::hash::Keccak256::new();
        h.update(&keccak256(name.as_bytes()));
        for f in types.field(t)?.array()? {
            h.update(&hash_value(
                f.text("type")?,
                v.field(f.text("name")?)?,
                types,
            )?)
        }
        return Ok(h.finalize());
    }
    let s = v.as_str().unwrap_or("");
    Ok(match t {
        "string" => keccak256(s.as_bytes()),
        "address" => wire::addr(wire::bytes(s)?),
        "bytes32" => wire::bytes(s)?,
        "bytes" => keccak256(&wire::bytes::<64>(s)?),
        "int128" => {
            let n: i128 = s.parse().map_err(|_| "invalid int128")?;
            let mut w = if n < 0 { [255; 32] } else { [0; 32] };
            w[16..].copy_from_slice(&n.to_be_bytes());
            w
        }
        "bool" => wire::word(u64::from(v.as_bool().ok_or("invalid typed boolean")?)),
        "bytes1" | "bytes2" => {
            let mut w = [0; 32];
            if t == "bytes1" {
                w[0] = wire::bytes::<1>(s)?[0]
            } else {
                w[..2].copy_from_slice(&wire::bytes::<2>(s)?)
            }
            w
        }
        "uint8" | "uint32" | "uint64" | "uint256" | "int64" => {
            wire::word(v.as_u64().ok_or("invalid typed number")?)
        }
        _ => return Err(format!("unsupported typed field {t}")),
    })
}
pub(crate) fn digest(data: &J) -> Result<[u8; 32]> {
    let t = data.field("types")?;
    let mut h = crate::hash::Keccak256::new();
    h.update(&[25, 1]);
    h.update(&hash_value("EIP712Domain", data.field("domain")?, t)?);
    h.update(&hash_value(
        data.text("primaryType")?,
        data.field("message")?,
        t,
    )?);
    Ok(h.finalize())
}
