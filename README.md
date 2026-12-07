# lz-atlas

A native command-line client and Rust SDK for ATLAS. Traders and bots can buy, sell, cancel and read positions directly. `lz-atlas` ships unbranded with zero builder surcharge and includes optional operator tooling for verifiable builder-rebate accounting and scheduled user distributions (70% user / 30% operator default policy when an operator configures an issued Builder ID, operator name, and access check).

## Build

Use Rust 1.89 or newer, a C compiler, pkg-config, libsodium, libsecp256k1 and a libcurl build with WebSocket support. The Cargo package has no external Rust dependencies.

| Platform | Native prerequisites |
| --- | --- |
| macOS with Homebrew | `brew install pkg-config secp256k1 libsodium curl` |
| Debian trixie | `apt-get install build-essential pkg-config libsecp256k1-dev libsodium-dev libcurl4-openssl-dev` |

On Ubuntu 24.04, the stock libcurl 8.5 package omits WebSockets. Install a libcurl built with TLS and WebSocket support. For a build installed under `/opt/curl`, run the following in the build and runtime environment. The protocol list must include `WSS`. [libcurl WebSocket support](https://curl.se/libcurl/c/libcurl-ws.html)

```sh
export PKG_CONFIG_PATH="/opt/curl/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
export LD_LIBRARY_PATH="/opt/curl/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
pkg-config --variable=supported_protocols libcurl
```

```sh
cargo install --path . --locked
lz-atlas version
lz-atlas markets
lz-atlas rebates quote 400 8
```

The quote yields `"operator":"120"` and `"user":"280"`. The second argument is the number of decimal places the asset supports. A quote is an illustration. Payment amounts come from ATLAS's finalized per-wallet rows.

## Change the split

The operator can schedule a new percentage without rebuilding. Choose a future Monday in UTC. For example, the following change gives the operator 35% and traders 65% starting in the earning week of 7 December 2026.

```sh
lz-atlas rebates schedule --effective 2026-12-07 --operator-percent 35
lz-atlas rebates policy 2026-12-07
lz-atlas rebates export-policy > rebate-policy-public.json
```

Publish the exported JSON at a stable HTTPS URL. For an operator-configured release, set `LZ_ATLAS_REBATE_POLICY_URL`, `LZ_ATLAS_OPERATOR_NAME` and the issued `LZ_ATLAS_MAINNET_BUILDER_ID` or `LZ_ATLAS_TESTNET_BUILDER_ID` when building. Installed copies then pick up newly published rates without a client update. Set `ATLAS_REBATE_POLICY_URL` on the payout host. This runtime variable can also select the feed on an unbranded client. Clients show the active rate and schedule during setup. Standalone clients with no feed use their local schedule. History is append-only. A late credit uses the rate for the week the trader earned it. Changing the split leaves the order surcharge at zero.

## Trade

Choose a network with `--network` or `ATLAS_NETWORK` and a lowercase account address with `--account` or `ATLAS_ACCOUNT`. Mainnet is the default. Testnet requires an issued `ATLAS_TESTNET_API_KEY`. This preview reads public market metadata and prints the unsigned command bytes.

```sh
lz-atlas --account 0x1111111111111111111111111111111111111111 buy 0.01 BTC-PERP --dry-run
```

For onboarding, set the issued `ATLAS_BUILDER_ID` and operator display name `ATLAS_OPERATOR_NAME`. Run `lz-atlas init` for the selected account. Review the terms in `termsFile`, builder, permanent attribution and fee caps. Sign the EIP-712 JSON in `typedDataFile` with the wallet owner's external signer, then run `lz-atlas init-submit "$OWNER_SIGNATURE"`. The response includes the venue activation result and binding verification. An existing stamp belongs to its original builder. A sub-account inherits its Main wallet's attribution and needs its own key binding. Use `init --unattributed` to omit the builder statement when binding it. Operators can prepare their own builder registration with `init-builder`.

The trading process generates a separate encrypted instruction key and stores it in `ATLAS_HOME` (default `~/.config/lz-atlas`). Interactive use prompts for its password. For scripts, use an owner-readable password file with mode 0600 and set `ATLAS_PASSWORD_FILE` to its path. Keep the operator's payout state and credentials in its own private home directory.

```sh
lz-atlas buy 0.01 BTC-PERP --intent-id entry-42
lz-atlas positions
lz-atlas session --account-dead-man
```

Use the account-wide timer only on a dedicated trading account or sub-account. While that session runs, a second terminal can place a resting order and cancel it using the returned `clientOrderId`.

```sh
lz-atlas sell 0.01 BTC-PERP --limit 95000 --post-only --intent-id offer-42
lz-atlas cancel BTC-PERP --client-id "$CLIENT_ORDER_ID" --intent-id cancel-42
lz-atlas status offer-42
```

Market orders default to immediate-or-cancel. A plain `lz-atlas session` keeps the signing key and connection warm for a shared account. Starting and stopping it leaves the venue timer alone. Resting orders require `--account-dead-man`, which arms the single timer covering **every app's resting orders on that account**. It confirms a 60-second deadline and renews every 15 seconds.

Ctrl-C or SIGTERM stops renewals, waits for any in-flight heartbeat, and requests a confirmed disarm. **Open orders stay on the book after a successful disarm.** Cancel any orders you want removed before a graceful stop. On a crash, SIGKILL, or EOF with `--lease-stdin`, the last confirmed deadline can expire and ATLAS cancels the account's resting orders. A failed renewal blocks fresh resting orders. Cancels use a separate local socket, HTTPS writer, and nonce channel. [ATLAS dead-man switch](https://docs.atlas.layerzero.network/trading/managing-orders#dead-man-switch)

Commands automatically use a running session. Set `ATLAS_SESSION=0` to send immediate orders and cancels directly, or `ATLAS_SESSION=1` to require the session for orders. A cancel can still use the direct path when the session is down. Direct submission checks the deployment, key binding, market and venue clock concurrently while unlocking the key. `watch` emits order and account reports as newline-delimited JSON and resumes each stream from its own cursor. `balances` reads spot inventory.

Use a stable intent ID across retries. Exit 0 returns the result, 1 reports an input, configuration or transport error, 2 indicates a definite refusal, and 3 indicates an unresolved outcome. ATLAS codes 44 (order not found) and 62 (insufficient balance) on an initial submission are definite refusals. A refusal on a retransmission alone cannot settle the earlier attempt. After exit 3, run `status INTENT` or repeat the original request with the same intent ID. [ATLAS error semantics](https://docs.atlas.layerzero.network/api/errors)

Both an acknowledgement and a recovered transaction expose the original venue outcome in `result`. Read `result.filledSize` and `result.leavesQty` for a place order, or `error.code` for a venue refusal. When the receipt proves commitment before the detailed history arrives, the client reports `status: "applied"` and `result: null`. Query the same intent again for the fill details. A missing amount is unknown.

The mainnet operator supplies an `ATLAS_ACCESS_CHECK` executable. It receives the action and account as arguments and must approve the write. Operators can configure a separate `ATLAS_CANCEL_ACCESS_CHECK` executable to authorize cancellations when new orders are suspended. The general check also handles cancels when the dedicated check is unset. Both paths require a valid local signature and venue grant. The operator implements applicable access checks and records Schedule 1 acceptance. [ATLAS Terms of Use](https://docs.atlas.layerzero.network/terms/2026-11-30.md)

## Bots and the Rust SDK

The versioned JSON interface reads one request from stdin. Set the account before starting it. `lz-atlas mcp` serves buy, sell, cancel, positions and status over MCP stdio. Set `ATLAS_MCP_READ_ONLY=1` to block `buy`, `sell` and `cancel`, or `ATLAS_MCP_MAX_NOTIONAL` to cap limit order notional in quote units.

```sh
echo '{"version":1,"request":{"action":"buy","market":"BTC-PERP","quantity":"0.01","dryRun":true}}' | lz-atlas json
```

Add the local `lz-atlas` crate as a path dependency. The same client handles the SDK, CLI and agent requests.

```rust
use lz_atlas::{Client, Network, Order, Result, json::dump, store};

fn main() -> Result<()> {
    let client = Client::new(Network::Mainnet, [0x11; 20], store::root()?);
    let order = Order::market("BTC-PERP", "0.01");
    println!("{}", dump(&client.preview(&order.request("buy"))?));
    Ok(())
}
```

For execution, use `client.buy(order)`, `client.sell(order)`, `client.cancel(market, client_order_id, intent_id)` and `client.positions()`.

## Reconcile and distribute rebates

On the operator host, set `ATLAS_ACCOUNT` to the builder's Main account and supply its private `ATLAS_BUILDER_READ_TOKEN`. The earning week begins at 00:00 UTC on Monday. ATLAS reviews and credits the builder. When configured by an operator, this module reconciles and distributes that credit to attributed wallets. An uncredited week has no distributable amount. [ATLAS builder payouts](https://docs.atlas.layerzero.network/fees/builders#payouts)

```sh
lz-atlas rebates sync "$EARNING_MONDAY"
lz-atlas rebates distribute "$EARNING_MONDAY"
```

`sync` verifies closed wallet rows against credits for the correct account, network, period and asset. It applies the published share for that earning week and rounds each trader's amount down to the asset's transferable unit. The operator retains the remainder. If ATLAS returns multiple payout assets without per-asset wallet attribution, settlement stops.

`distribute` takes the same earning date, syncs the period, then pays each nonzero external wallet allocation. Set `ATLAS_PAYOUT_SIGNER` to an operator-controlled executable that reads one EIP-712 transfer document from stdin and returns one 65-byte hex signature on stdout. It can use a hardware signer or the operator's signing service. A scheduler can rerun this command after the weekly credit. Each payment is journaled before submission, and a rerun resumes from saved receipts. The builder's own wallet already holds its allocation.

For individually approved transfers, run `rebates prepare-payment "$EARNING_MONDAY" "$ASSET" "$WALLET"`, sign the `typedData` it returns, then run `rebates pay "$PAYMENT_ID" "$OWNER_SIGNATURE"`. The response reports `paid` once the transfer is confirmed. Repeat `rebates pay "$PAYMENT_ID"` to recover a previously signed submission. The offline `rebates settle` command accepts a reconciliation fixture on stdin. Only an allocation synced from the private venue API can fund a payment.

## Verify

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --locked
lean proofs/Execution.lean
cargo test --release --lib warm_order_latency -- --ignored --nocapture
```

The Rust suite uses Python 3's standard library for the loopback WebSocket server. It exercises a signed handshake, a resting order, simultaneous cancellation during failed renewal, graceful disarm, abrupt termination, cursor recovery after a stream gap, lost order replies, and restarting a partially paid rebate batch. A delayed HTTP relay verifies parallel preflight and connection reuse. The allocation regression test covers warm limit validation through the signed binary envelope. Disk I/O, JSON output and networking are measured separately from that code path. Lean checks the allocation arithmetic. The TLA+ models cover duplicate execution and resting orders admitted after a dead-man deadline. Funded testnet acceptance and a verified live rebate distribution are deployment checks. [Protocol specification](SPEC.md)
