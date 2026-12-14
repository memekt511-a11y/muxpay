# MuxPay

**One vault contract, a unique deposit address per customer, and per-customer balances attributed on-chain.**

MuxPay is a deposit-attribution system for Stellar Protocol 30 ("Bell"). It uses
**muxed contract addresses** (`W...`, [CAP-0084](https://github.com/stellar/stellar-protocol/blob/master/core/cap-0084.md)):
a single Soroban contract, **MuxVault**, holds pooled customer funds, and every
customer gets their own `W...` deposit address made of the vault's contract id
plus a customer mux id. Unlike memo- or off-chain-based attribution, the
customer ledger lives *inside the contract*, so anyone can audit each
customer's balance and compare the total with the tokens the vault really holds
(`reconcile()`).

Built for **Stellar Hacks: Full Orbit** (December 2026). All work in this
repository was done after the submission window opened (14 Dec 2026, 23:00 WIB).

## Who it is for

Exchanges, payment processors, on/off-ramps, neobanks and custodians that pool
customer deposits in one place and today rely on memos or muxed *accounts*
(`M...`) plus an internal database. MuxPay gives them:

- a stable `W...` deposit address per customer that works with the standard
  Stellar Asset Contract `transfer`;
- an on-chain, queryable balance for each customer;
- a public reconciliation check (`held >= sum(customer balances)`), which is
  the primitive behind proof-of-liabilities style reporting.

## How it works

```
           ┌──────────────────────── MuxVault (Soroban, C...) ───────────────────────┐
 payer ──► │ deposit(from, token, amount, to = W<vault, id>)   trustless attribution  │
           │                                                                         │
 wallet ─► │ SAC.transfer(from, W<vault, id>, amount)  ──► funds arrive, mux id is    │
 exchange  │     only visible in the SAC transfer event (to_muxed_id)                 │
           │ credit_external(token, id, amount, tx_hash)   operator-attested credit   │
           │                                                                         │
 customer ─► withdraw(id, token, amount, to)   owner auth, pays out                   │
 anyone ──► balance(id, token) · customer(id) · deposit_address(id) · reconcile(token)│
           └─────────────────────────────────────────────────────────────────────────┘
                    ▲ events                                   │ reads
        indexer (Node 24, Stellar JS SDK 17.5) ──► JSON API ──► web dashboard
```

### Two deposit paths

| Path | Who calls | Attribution | Trust |
| --- | --- | --- | --- |
| `vault.deposit(from, token, amount, to)` | payer / integrator | The vault checks that `to` is a `W...` address **of this vault**, reads the mux id with `to.id()`, pulls the tokens and credits `balance[id][token]` in the same transaction | **Trustless** |
| SAC `transfer(from, W<vault, id>, amount)` | any wallet or exchange that supports `W...` destinations | The vault code is *not executed* by a SAC transfer, so it cannot see the mux id. The SAC emits `to_muxed_id`; the indexer reads it and the **operator** calls `credit_external(token, id, amount, tx_hash)` | **Operator-attested**, with on-chain guard rails |

Guard rails on `credit_external` (enforced by the contract):

- only the `operator` address can call it;
- each `reference` (the deposit transaction hash) can be credited **once**
  (`DuplicateRef` otherwise), so a deposit cannot be credited twice;
- the sum of credited balances can never exceed the tokens actually held by
  the vault (`InsufficientUnattributed`), so credits can only attribute funds
  that really arrived.

What the operator *can* still do: attribute an unattributed incoming amount to
the wrong customer, or delay crediting. It cannot create balances out of thin
air or drain customers. Removing this trust assumption (e.g. verifying the
deposit transaction on-chain) is future work; see *Limitations*.

### On-chain W address derivation

`register_customer` computes the customer's `W...` strkey on-chain
(`contracts/muxpay/src/strkey.rs`: SEP-0023 version byte `0xB0`, contract id,
big-endian mux id, CRC16-XModem, base32) and stores it in the `Customer`
record and the `registered` event. A unit test checks the result against the
SDK's own muxed-contract encoding.

## Deployed on Stellar Testnet (Protocol 30)

Reference deployment (14 Dec 2026, ~23:11 WIB):

| Item | Value |
| --- | --- |
| MuxVault contract | [`CANNB2BT6SQBZLHU4BEB67LZAZPAXKPZQ3AGNOMHZRU4RJKYMM6OFUH2`](https://stellar.expert/explorer/testnet/contract/CANNB2BT6SQBZLHU4BEB67LZAZPAXKPZQ3AGNOMHZRU4RJKYMM6OFUH2) |
| Wasm upload tx | [`49fb1ad18ae81f07753bcd0cf5059af9a13c1d0dc0d4b02254c9ee6b6925068b`](https://stellar.expert/explorer/testnet/tx/49fb1ad18ae81f07753bcd0cf5059af9a13c1d0dc0d4b02254c9ee6b6925068b) |
| Deploy tx | [`651f00d5941d7d6e423e2b49e86dca68ebd238ca03c91e4077437d911432fddc`](https://stellar.expert/explorer/testnet/tx/651f00d5941d7d6e423e2b49e86dca68ebd238ca03c91e4077437d911432fddc) |
| Wasm sha256 | `b8e9236f3bda2e40fda03dee79f97c7ef41a35c5cd9a1c942141c3d46ae387b2` |
| Token | native XLM SAC [`CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC`](https://stellar.expert/explorer/testnet/contract/CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC) |

Transactions on the reference deployment:

| Step | Tx |
| --- | --- |
| Register alice (#1) → `WANNB2BT6SQBZLHU4BEB67LZAZPAXKPZQ3AGNOMHZRU4RJKYMM6OEAAAAAAAAAAAAEIRQ` | [`fde4b71f…5c46`](https://stellar.expert/explorer/testnet/tx/fde4b71f47533909d0146402eeb7a5ee54daa7934d5b7499df687baeb0f65c46) |
| Register bob (#2) → `WANNB2BT6SQBZLHU4BEB67LZAZPAXKPZQ3AGNOMHZRU4RJKYMM6OEAAAAAAAAAAAAJZCQ` | [`8754b7b5…24aa`](https://stellar.expert/explorer/testnet/tx/8754b7b518152c857dfea397caedb2d6577ac0ee57f048156df2f7ff1fc724aa) |
| Register carol (#3) → `WANNB2BT6SQBZLHU4BEB67LZAZPAXKPZQ3AGNOMHZRU4RJKYMM6OEAAAAAAAAAAAANJTQ` | [`958fd0db…82a9`](https://stellar.expert/explorer/testnet/tx/958fd0db4b261bb45ed7c598d757f9cb0a2e56dbbc5fcb62d8935856d6ac82a9) |
| Trustless `deposit` 25 XLM to alice's W | [`0dc5d860…7b52`](https://stellar.expert/explorer/testnet/tx/0dc5d860384942890a95a5483f4b2c001221d6114539a65172683efd95f07b52) |
| SAC `transfer` 12 XLM straight to bob's W (`to_muxed_id = 2`) | [`aebe6a43…3aa`](https://stellar.expert/explorer/testnet/tx/aebe6a43af701955ec584f9d855254f5500bbbfaf66d5fe172d645773b75e3aa) |
| `credit_external` bob 12 XLM, reference = deposit tx | [`94dd0ec7…534`](https://stellar.expert/explorer/testnet/tx/94dd0ec75848a863fb970dcf1bb66e2cc6bf4236e3c230dbb600713cae1b5534) |
| bob `withdraw` 2 XLM | [`71cacaf3…ee3e`](https://stellar.expert/explorer/testnet/tx/71cacaf3796c1329656184acf94320db7cb338c8b6f428b57315e1b049eda48e) |

Final state of that vault: alice 25 XLM, bob 10 XLM, carol 0; `reconcile()` →
held 35 XLM, liabilities 35 XLM, unattributed 0, solvent.

`./demo.sh` deploys a **fresh** vault on every run and prints its contract id
and all transaction links, so you can verify the whole flow yourself.

## How to run

### One command demo

```sh
./demo.sh
```

Requirements: `stellar` CLI 30.x, Rust stable with the `wasm32v1-none` target,
Node.js ≥ 22.12 (tested with Node 24), `curl`, `python3`, internet access to
Stellar Testnet. No keys, accounts or funds are needed beforehand.

What it does:

1. builds the contract;
2. creates six testnet accounts (admin, operator, exchange, alice, bob, carol)
   and funds them with Friendbot. Keys are stored in `$MUXPAY_KEY_DIR`
   (default `~/.muxpay-keys`), outside the repository;
3. deploys a fresh MuxVault and registers alice, bob and carol, printing their
   `W...` addresses;
4. deposits 25 XLM to alice through `vault.deposit` (trustless path);
5. sends 12 XLM with a plain SAC `transfer` to bob's `W...` address, shows
   `reconcile()` reporting 12 XLM unattributed, then credits bob with
   `credit_external`;
6. shows that replaying the same credit reference fails (`DuplicateRef`) and
   that a deposit to an unregistered mux id fails (`UnknownCustomer`);
7. deposits 7 XLM to carol, withdraws 2 XLM for bob, prints all balances and
   `reconcile()` and asserts held == liabilities;
8. prints every transaction link and starts the indexer + dashboard at
   <http://127.0.0.1:8787> with operator auto-credit enabled.

`./demo.sh --no-serve` runs steps 1–8 without starting the dashboard.
`PORT=9000 ./demo.sh` changes the dashboard port.

### Tests

```sh
cargo test          # 10 tests: muxed-contract deposits, rejection cases,
                    # external credit bounds + idempotency, withdrawals, auth,
                    # multi-token ledgers, W strkey encoding
stellar contract build
```

### Dashboard for the reference deployment

```sh
cd app && npm ci
node server.mjs     # reads ../deployments/testnet.json, serves http://127.0.0.1:8787
```

Environment variables (none are required, none contain secrets in this repo):

| Variable | Default | Purpose |
| --- | --- | --- |
| `MUXPAY_CONFIG` | `deployments/testnet.json` | deployment to index (vault, token, start ledger) |
| `PORT` | `8787` | dashboard port (binds to 127.0.0.1) |
| `MUXPAY_AUTOCREDIT` | unset | `1` = operator credits detected external deposits automatically |
| `MUXPAY_OPERATOR_SECRET` | unset | operator secret key, only needed for auto-credit; pass it via the environment, never commit it |
| `MUXPAY_KEY_DIR` | `~/.muxpay-keys` | where `demo.sh` stores testnet identities |

API: `GET /api/state` (customers, W addresses, balances, activity, external
deposits, `reconcile()`), `GET /api/health`, `GET /api/qr?text=W...` (SVG QR).

## Repository layout

```
contracts/muxpay/        MuxVault Soroban contract (Rust, soroban-sdk 30.0.0)
  src/lib.rs             contract logic, events, errors
  src/strkey.rs          on-chain W... strkey encoding
  src/test.rs            unit tests
app/                     indexer + JSON API + dashboard (Node, no bundler)
  server.mjs
  public/                dashboard (HTML/CSS/JS)
deployments/testnet.json reference testnet deployment (public ids only)
demo.sh                  one-command end-to-end demo
AGENTS.md                notes for coding agents and reviewers
```

## Contract interface

| Function | Auth | Description |
| --- | --- | --- |
| `__constructor(admin, operator)` | – | sets roles |
| `register_customer(owner, label) -> id` | admin | assigns next mux id, stores W address |
| `deposit_address(id) -> String` | – | customer's W address |
| `deposit(from, token, amount, to: MuxedAddress) -> balance` | from | trustless deposit attributed by `to`'s mux id |
| `credit_external(token, id, amount, reference: BytesN<32>) -> balance` | operator | attribute a direct SAC transfer to a W address |
| `withdraw(id, token, amount, to: MuxedAddress) -> balance` | customer owner | pay out |
| `balance(id, token)`, `customer(id)`, `customer_count()`, `liabilities(token)`, `is_credited(reference)` | – | views |
| `reconcile(token) -> {held, liabilities, unattributed, solvent}` | – | solvency / attribution check |
| `set_operator(new_operator)` | admin | rotate operator |

Errors: `InvalidAmount=1`, `UnknownCustomer=2`, `WrongVault=3`,
`MissingMuxId=4`, `DuplicateRef=6`, `InsufficientUnattributed=7`,
`InsufficientBalance=8`.

## Limitations and honest disclosure

- **Testnet only.** Nothing is deployed on mainnet; no audit.
- **External deposits are operator-attested.** Direct SAC transfers to a `W...`
  address are attributed by the operator via `credit_external`. The contract
  enforces idempotency and that credits never exceed funds held, but it does not
  verify *which* customer the deposit was meant for. The trustless path is
  `vault.deposit`.
- **Classic (non-Soroban) payments** to a `W...` address are not indexed; the
  indexer only reads Soroban RPC events of SAC `transfer` invocations.
- **Single token in the demo.** The contract supports any number of SAC tokens
  (unit-tested with two), but the indexer/dashboard tracks one configured token.
- **Indexer storage is in memory.** Restarting it re-reads events from the
  deployment's start ledger. RPC keeps about 7 days of events.
- **Dashboard is read-only.** Deposits and withdrawals are done with the CLI or
  `demo.sh`; there is no wallet connection in the browser.
- **Unattributed funds**: tokens sent to the plain `C...` vault address (no mux
  id) stay unattributed; they show up in `reconcile().unattributed`. There is no
  refund flow for deposits to unknown mux ids.
- **Demo keys** are fresh testnet keys generated on each run; they hold only
  Friendbot XLM.
- No demo video yet.

## License

[MIT](LICENSE)
