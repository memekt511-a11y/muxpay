# AGENTS.md

Notes for coding agents, reviewers and judges working with MuxPay.

## Run the demo (one command)

```sh
./demo.sh
```

- Runs the full flow on **Stellar Testnet** and then serves the dashboard at
  <http://127.0.0.1:8787> (override with `PORT`).
- `./demo.sh --no-serve` runs the on-chain flow and exits (exit code 0 on success).
- Needs `stellar` CLI 30.x, Rust stable + `wasm32v1-none`, Node ≥ 22.12,
  `curl`, `python3`, and internet access. Testnet XLM comes from Friendbot.
- Testnet identities are written to `$MUXPAY_KEY_DIR` (default
  `~/.muxpay-keys`) by pointing `XDG_CONFIG_HOME` there. Never copy them into
  the repository.

## Layout

- `contracts/muxpay/src/lib.rs` — MuxVault contract.
- `contracts/muxpay/src/strkey.rs` — on-chain `W...` encoding (tested against the SDK).
- `contracts/muxpay/src/test.rs` — unit tests.
- `app/server.mjs` — indexer, JSON API, static dashboard server.
- `app/public/` — dashboard.
- `deployments/testnet.json` — reference deployment (public ids only).
- `.demo/` — created by `demo.sh`; deployment info of the fresh demo vault.

## Build and test

```sh
cargo test              # contract unit tests
stellar contract build  # required for SDK 30 contracts; output target/wasm32v1-none/release/muxpay.wasm
cd app && npm ci && node --check server.mjs
```

Do not build SDK 30 contracts with plain `cargo build --target wasm32v1-none`.

## Environment variables

| Variable | Default | Purpose |
| --- | --- | --- |
| `MUXPAY_CONFIG` | `deployments/testnet.json` | deployment JSON used by the dashboard |
| `PORT` | `8787` | dashboard port |
| `MUXPAY_AUTOCREDIT` | unset | `1` lets the operator credit detected external deposits |
| `MUXPAY_OPERATOR_SECRET` | unset | operator secret key for auto-credit (environment only) |
| `MUXPAY_KEY_DIR` | `~/.muxpay-keys` | demo identity directory |

## Invariants to preserve

- `sum(balance[id][token]) == liabilities[token]`.
- `liabilities[token] <= token.balance(vault)` unless tokens are clawed back by
  the issuer.
- A `credit_external` reference is used at most once.
- `deposit` only accepts a `W...` address whose contract part is this vault and
  whose mux id belongs to a registered customer.
- Withdrawals require the registered customer owner's authorization.

## Known gaps

See "Limitations and honest disclosure" in README.md.
