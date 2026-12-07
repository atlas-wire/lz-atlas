#![forbid(unsafe_code)]
use crate::{Client, Result, json::*, wire};
fn schema(t: &str) -> J {
    obj([("type", string(t))])
}
fn tool(name: &str, desc: &str, fields: &[(&str, &str)], required: &[&str]) -> J {
    let properties = J::Obj(
        fields
            .iter()
            .map(|(k, t)| (k.to_string(), schema(t)))
            .collect(),
    );
    obj([
        ("name", string(name)),
        ("description", string(desc)),
        (
            "inputSchema",
            obj([
                ("type", string("object")),
                ("properties", properties),
                ("additionalProperties", J::Bool(false)),
                (
                    "required",
                    J::Arr(required.iter().map(|s| string(*s)).collect()),
                ),
            ]),
        ),
    ])
}
fn tools() -> J {
    let order = [
        ("quantity", "string"),
        ("market", "string"),
        ("limit", "string"),
        ("margin", "string"),
        ("tif", "string"),
        ("intentId", "string"),
        ("postOnly", "boolean"),
        ("reduceOnly", "boolean"),
        ("dryRun", "boolean"),
    ];
    J::Arr(vec![
        tool(
            "buy",
            "Buy on ATLAS. Market IOC by default.",
            &order,
            &["quantity", "market"],
        ),
        tool(
            "sell",
            "Sell on ATLAS. Market IOC by default.",
            &order,
            &["quantity", "market"],
        ),
        tool(
            "cancel",
            "Cancel an order by client order ID.",
            &[
                ("target", "string"),
                ("market", "string"),
                ("intentId", "string"),
                ("dryRun", "boolean"),
            ],
            &["target", "market"],
        ),
        tool("positions", "Read current positions.", &[], &[]),
        tool(
            "status",
            "Recover the original trade by intent ID.",
            &[("intentId", "string")],
            &["intentId"],
        ),
    ])
}
fn guard_mcp(c: &Client, name: &str, args: &J) -> Result<()> {
    let dry = match args.get("dryRun") {
        None | Some(J::Null) => false,
        Some(J::Bool(b)) => *b,
        _ => return Err("invalid dryRun".into()),
    };
    if !dry
        && matches!(name, "buy" | "sell" | "cancel")
        && std::env::var("ATLAS_MCP_READ_ONLY").as_deref() == Ok("1")
    {
        return Err("MCP server is in read-only mode".into());
    }
    if !dry
        && matches!(name, "buy" | "sell")
        && let Ok(cap_str) = std::env::var("ATLAS_MCP_MAX_NOTIONAL")
    {
        let cap = wire::units(&cap_str, 18)?;
        let Some(limit) = crate::client::optional_text(args, "limit")? else {
            return Err(
                "live market orders require limit when ATLAS_MCP_MAX_NOTIONAL is set".into(),
            );
        };
        let m = c.symbol(args.text("market")?)?;
        let qty = u128::try_from(wire::amount(args.text("quantity")?, 8)?)
            .map_err(|_| "invalid quantity")?;
        let px = u128::try_from(wire::amount(limit, 10)?).map_err(|_| "invalid limit")?;
        let mult = u128::try_from(wire::amount(m.text("multiplier")?, 8)?)
            .map_err(|_| "invalid multiplier")?;
        let product = qty
            .checked_mul(px)
            .ok_or("order notional exceeds supported range")?;
        let fraction = (product % 100_000_000)
            .checked_mul(mult)
            .ok_or("order notional exceeds supported range")?;
        let notional = (product / 100_000_000)
            .checked_mul(mult)
            .and_then(|w| w.checked_add(fraction / 100_000_000))
            .ok_or("order notional exceeds supported range")?;
        if (notional, fraction % 100_000_000) > (cap, 0) {
            return Err("order notional exceeds ATLAS_MCP_MAX_NOTIONAL".into());
        }
    }
    Ok(())
}
pub fn reply(c: &Client, line: &str) -> Option<J> {
    let j = parse(line);
    let id = j.as_ref().ok().and_then(|j| j.get("id")).cloned();
    let answer = (|| -> std::result::Result<J, (i64, String)> {
        let j = j.map_err(|e| (-32700, e))?;
        match j.get_str("method") {
            Some("initialize") => Ok(obj([
                ("protocolVersion", string("2025-03-26")),
                ("capabilities", obj([("tools", obj([]))])),
                (
                    "serverInfo",
                    obj([
                        ("name", string("lz-atlas")),
                        ("version", string(env!("CARGO_PKG_VERSION"))),
                    ]),
                ),
            ])),
            Some("tools/list") => Ok(obj([("tools", tools())])),
            Some("ping") => Ok(obj([])),
            Some("tools/call") => {
                let p = j.field("params").map_err(|e| (-32602, e))?;
                let name = p.text("name").map_err(|e| (-32602, e))?;
                let mut args = p.get("arguments").cloned().unwrap_or(obj([]));
                if !matches!(args, J::Obj(_)) {
                    return Err((-32602, "invalid arguments".into()));
                }
                crate::client::set(&mut args, "action", string(name));
                let r = guard_mcp(c, name, &args).and_then(|()| c.dispatch(&args));
                let failed = r.is_err()
                    || r.as_ref().is_ok_and(|j| {
                        matches!(j.get_str("status"), Some("refused" | "unresolved"))
                    });
                Ok(obj([
                    ("isError", J::Bool(failed)),
                    (
                        "content",
                        J::Arr(vec![obj([
                            ("type", string("text")),
                            ("text", string(r.map(|j| dump(&j)).unwrap_or_else(|e| e))),
                        ])]),
                    ),
                ]))
            }
            _ => Err((-32601, "unknown MCP method".into())),
        }
    })();
    let Some(id) = id else {
        if let Err((code, msg)) = answer
            && code == -32700
        {
            return Some(obj([
                ("jsonrpc", string("2.0")),
                ("id", J::Null),
                (
                    "error",
                    obj([("code", json_i64(code)), ("message", string(msg))]),
                ),
            ]));
        }
        return None;
    };
    let field = match answer {
        Ok(r) => ("result", r),
        Err((code, msg)) => (
            "error",
            obj([("code", json_i64(code)), ("message", string(msg))]),
        ),
    };
    Some(obj([("jsonrpc", string("2.0")), ("id", id), field]))
}
