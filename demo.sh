#!/usr/bin/env bash
# MuxPay end-to-end demo on Stellar Testnet (Protocol 30).
#
#   ./demo.sh              full demo: fresh keys, deploy, deposits, withdrawal, dashboard
#   ./demo.sh --no-serve   run the on-chain flow and exit (used by CI)
#
# Everything uses free testnet XLM from Friendbot. Secret keys are written to
# $MUXPAY_KEY_DIR (default ~/.muxpay-keys), never into this repository.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT"
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"

SERVE=1
for arg in "$@"; do
  case "$arg" in
    --no-serve) SERVE=0 ;;
    -h|--help) sed -n '2,8p' "$0"; exit 0 ;;
    *) echo "unknown argument: $arg" >&2; exit 2 ;;
  esac
done

KEY_DIR="${MUXPAY_KEY_DIR:-$HOME/.muxpay-keys}"
mkdir -p "$KEY_DIR" && chmod 700 "$KEY_DIR"
export XDG_CONFIG_HOME="$KEY_DIR"   # keeps stellar CLI identities out of the repo
PORT="${PORT:-8787}"
NETWORK=testnet
RUN_DIR="$ROOT/.demo"
mkdir -p "$RUN_DIR"
EVIDENCE="$RUN_DIR/evidence.jsonl"
: > "$EVIDENCE"

need() { command -v "$1" >/dev/null 2>&1 || { echo "missing required tool: $1" >&2; exit 1; }; }
need stellar; need cargo; need node; need npm; need curl; need python3

step() { printf '\n\033[1;36m== %s\033[0m\n' "$*"; }
txlink() { echo "   tx $1  https://stellar.expert/explorer/testnet/tx/$1"; }
record() { # kind hash [extra json]
  python3 - "$EVIDENCE" "$@" <<'PY'
import json, sys
path, kind, h = sys.argv[1], sys.argv[2], sys.argv[3]
extra = json.loads(sys.argv[4]) if len(sys.argv) > 4 else {}
with open(path, "a") as f:
    f.write(json.dumps({"kind": kind, "tx": h, **extra}) + "\n")
PY
}
extract_tx() { grep -oE 'explorer/testnet/tx/[0-9a-f]{64}' | tail -1 | cut -d/ -f4; }

# invoke <source> <contract> [args...]; sets TX (hash) and OUT (return value)
invoke() {
  local src="$1" id="$2"; shift 2
  local log="$RUN_DIR/last-invoke.log"
  if ! stellar contract invoke --id "$id" --source-account "$src" --network "$NETWORK" -- "$@" >"$log" 2>&1; then
    cat "$log" >&2; return 1
  fi
  TX="$(extract_tx < "$log")"
  OUT="$(tail -1 "$log")"
}
view() { # read-only call, prints return value
  local id="$1"; shift
  stellar contract invoke --id "$id" --source-account muxpay-demo-admin --network "$NETWORK" --send=no -- "$@" 2>/dev/null | tail -1
}
xlm() { python3 -c "import sys; v=int(sys.argv[1]); print(f'{v/10_000_000:,.7f}'.rstrip('0').rstrip('.') + ' XLM')" "$1"; }

step "0. Toolchain"
echo "   $(stellar --version | head -1)"
echo "   $(rustc --version)"
echo "   node $(node --version)"
stellar network health --network "$NETWORK" 2>&1 | grep -i health | sed 's/^/   /' || true

step "1. Build MuxVault (soroban-sdk 30, wasm32v1-none)"
stellar contract build >"$RUN_DIR/build.log" 2>&1 || { cat "$RUN_DIR/build.log" >&2; exit 1; }
WASM="$ROOT/target/wasm32v1-none/release/muxpay.wasm"
echo "   built $WASM"
[ -f "$WASM" ] || { echo "wasm not built" >&2; exit 1; }
echo "   wasm sha256: $(sha256sum "$WASM" | cut -d" " -f1)"

step "2. Create and fund demo accounts with Friendbot (testnet XLM only)"
RUN_ID="$(date +%m%d%H%M%S)"
for role in admin operator exchange alice bob carol; do
  name="muxpay-demo-$role"
  stellar keys generate "$name" --overwrite >/dev/null 2>&1
  for attempt in 1 2 3 4 5; do
    if stellar keys fund "$name" --network "$NETWORK" >/dev/null 2>&1; then break; fi
    sleep 3
  done
  printf '   %-9s %s\n' "$role" "$(stellar keys address "$name")"
done
ADMIN="$(stellar keys address muxpay-demo-admin)"
OPERATOR="$(stellar keys address muxpay-demo-operator)"
EXCHANGE="$(stellar keys address muxpay-demo-exchange)"
XLM="$(stellar contract id asset --asset native --network "$NETWORK")"
echo "   native XLM SAC: $XLM"

step "3. Deploy a fresh MuxVault"
START_LEDGER="$(curl -s -X POST https://soroban-testnet.stellar.org -H 'content-type: application/json' -d '{"jsonrpc":"2.0","id":1,"method":"getLatestLedger"}' | python3 -c 'import sys,json; print(json.load(sys.stdin)["result"]["sequence"])')"
DEPLOY_LOG="$RUN_DIR/deploy.log"
stellar contract deploy --wasm "$WASM" --source-account muxpay-demo-admin --network "$NETWORK" \
  -- --admin "$ADMIN" --operator "$OPERATOR" >"$DEPLOY_LOG" 2>&1 || { cat "$DEPLOY_LOG" >&2; exit 1; }
VAULT="$(tail -1 "$DEPLOY_LOG")"
echo "   vault: $VAULT  https://stellar.expert/explorer/testnet/contract/$VAULT"
mapfile -t DEPLOY_TXS < <(grep -oE 'explorer/testnet/tx/[0-9a-f]{64}' "$DEPLOY_LOG" | cut -d/ -f4)
if [ "${#DEPLOY_TXS[@]}" -ge 2 ]; then
  echo "   upload wasm:"; txlink "${DEPLOY_TXS[0]}"; record upload "${DEPLOY_TXS[0]}"
fi
DEPLOY_TX="${DEPLOY_TXS[-1]}"
echo "   deploy vault:"; txlink "$DEPLOY_TX"; record deploy "$DEPLOY_TX" "{\"vault\": \"$VAULT\"}"
if grep -q "Skipping install" "$DEPLOY_LOG"; then
  echo "   (wasm was already uploaded earlier, so no separate upload tx)"
fi

step "4. Register three customers; the vault derives each W... deposit address on-chain"
declare -A WID
for who in alice bob carol; do
  invoke muxpay-demo-admin "$VAULT" register_customer --owner "$(stellar keys address muxpay-demo-$who)" --label "$who"
  id="$OUT"
  w="$(view "$VAULT" deposit_address --id "$id" | tr -d '"')"
  WID[$who]="$w"
  echo "   $who -> customer #$id"
  echo "      W address: $w"
  txlink "$TX"; record register "$TX" "{\"customer\": \"$who\", \"id\": $id, \"w\": \"$w\"}"
done

step "5. Trustless path: exchange pays 25 XLM to alice through vault.deposit(..., to = alice's W)"
invoke muxpay-demo-exchange "$VAULT" deposit --from "$EXCHANGE" --token "$XLM" --amount 250000000 --to "${WID[alice]}"
echo "   alice balance: $(xlm "$(echo "$OUT" | tr -d '"')")"
txlink "$TX"; record deposit_vault "$TX" '{"customer": "alice", "amount": "250000000"}'

step "6. External path: a plain SAC transfer straight to bob's W address (vault code not invoked)"
invoke muxpay-demo-exchange "$XLM" transfer --from "$EXCHANGE" --to "${WID[bob]}" --amount 120000000
BOB_DEPOSIT_TX="$TX"
txlink "$TX"; record deposit_external "$TX" '{"customer": "bob", "amount": "120000000"}'
echo "   reconcile before attribution: $(view "$VAULT" reconcile --token "$XLM")"

step "7. Bob's W deposit carries to_muxed_id = 2 in the SAC event; the operator credits bob with credit_external"
echo "   deposit tx $BOB_DEPOSIT_TX carries to_muxed_id 2 in the SAC transfer event;"
echo "   the dashboard indexer uses exactly that field to propose the credit."
invoke muxpay-demo-operator "$VAULT" credit_external --token "$XLM" --id 2 --amount 120000000 --reference "$BOB_DEPOSIT_TX"
echo "   bob balance: $(xlm "$(echo "$OUT" | tr -d '"')")"
txlink "$TX"; record credit_external "$TX" "{\"customer\": \"bob\", \"reference\": \"$BOB_DEPOSIT_TX\"}"

step "8. Replaying the same deposit reference is rejected on-chain (idempotency)"
if stellar contract invoke --id "$VAULT" --source-account muxpay-demo-operator --network "$NETWORK" -- credit_external --token "$XLM" --id 2 --amount 120000000 --reference "$BOB_DEPOSIT_TX" >"$RUN_DIR/replay.log" 2>&1; then
  echo "   UNEXPECTED: replay succeeded" >&2; exit 1
else
  echo "   rejected as expected: $(grep -oE 'Error\(Contract, #[0-9]+\)' "$RUN_DIR/replay.log" | head -1) = DuplicateRef"
fi

step "9. Unknown mux id on the trustless path is rejected"
(cd app && { [ -d node_modules ] || npm ci --silent --no-audit --no-fund || npm install --silent --no-audit --no-fund; })
BADW="$(cd app && node -e "const S=require('@stellar/stellar-sdk'); console.log(S.encodeMuxedContractAddress('$VAULT', '999'))")"
if stellar contract invoke --id "$VAULT" --source-account muxpay-demo-exchange --network "$NETWORK" -- deposit --from "$EXCHANGE" --token "$XLM" --amount 10000000 --to "$BADW" >"$RUN_DIR/unknown.log" 2>&1; then
  echo "   UNEXPECTED: unknown mux id accepted" >&2; exit 1
else
  echo "   rejected as expected: $(grep -oE 'Error\(Contract, #[0-9]+\)' "$RUN_DIR/unknown.log" | head -1) = UnknownCustomer"
fi

step "10. Carol receives 7 XLM through vault.deposit; bob withdraws 2 XLM (owner auth)"
invoke muxpay-demo-exchange "$VAULT" deposit --from "$EXCHANGE" --token "$XLM" --amount 70000000 --to "${WID[carol]}"
echo "   carol balance: $(xlm "$(echo "$OUT" | tr -d '"')")"
txlink "$TX"; record deposit_vault "$TX" '{"customer": "carol", "amount": "70000000"}'
invoke muxpay-demo-bob "$VAULT" withdraw --id 2 --token "$XLM" --amount 20000000 --to "$(stellar keys address muxpay-demo-bob)"
echo "   bob balance after withdrawal: $(xlm "$(echo "$OUT" | tr -d '"')")"
txlink "$TX"; record withdraw "$TX" '{"customer": "bob", "amount": "20000000"}'

step "11. On-chain ledger and reconcile()"
for pair in alice:1 bob:2 carol:3; do
  who="${pair%%:*}"; id="${pair##*:}"
  printf '   %-6s #%s  %s\n' "$who" "$id" "$(xlm "$(view "$VAULT" balance --id "$id" --token "$XLM" | tr -d '"')")"
done
REC="$(view "$VAULT" reconcile --token "$XLM")"
echo "   reconcile: $REC"
python3 - "$REC" <<'PY'
import json, sys
r = json.loads(sys.argv[1])
assert r["solvent"], "vault insolvent"
assert int(r["held"]) == int(r["liabilities"]), "unexpected unattributed funds"
print("   OK: held == liabilities, unattributed == 0")
PY

cat > "$RUN_DIR/deployment.json" <<JSON
{
  "network": "testnet",
  "networkPassphrase": "Test SDF Network ; September 2015",
  "rpcUrl": "https://soroban-testnet.stellar.org",
  "protocol": 30,
  "vault": "$VAULT",
  "token": "$XLM",
  "tokenSymbol": "XLM",
  "startLedger": $START_LEDGER,
  "admin": "$ADMIN",
  "operator": "$OPERATOR",
  "simSource": "$ADMIN"
}
JSON

step "12. Evidence from this run"
python3 - "$EVIDENCE" <<'PY'
import json, sys
for line in open(sys.argv[1]):
    e = json.loads(line)
    print(f"   {e['kind']:<17} https://stellar.expert/explorer/testnet/tx/{e['tx']}")
PY
echo "   vault contract   https://stellar.expert/explorer/testnet/contract/$VAULT"

if [ "$SERVE" = 1 ]; then
  step "13. Start indexer + dashboard"
  echo "   dashboard: http://127.0.0.1:$PORT   (Ctrl-C to stop)"
  echo "   operator auto-credit is ON: a plain SAC transfer to any customer's W address"
  echo "   is detected by the indexer and credited on-chain within a few seconds."
  echo "   example (in another terminal, keys live in $KEY_DIR):"
  echo "     XDG_CONFIG_HOME=$KEY_DIR stellar contract invoke --id $XLM --source-account muxpay-demo-exchange --network testnet -- transfer --from $EXCHANGE --to ${WID[carol]} --amount 30000000"
  cd app
  exec env MUXPAY_CONFIG="$RUN_DIR/deployment.json" PORT="$PORT" MUXPAY_AUTOCREDIT=1     MUXPAY_OPERATOR_SECRET="$(stellar keys secret muxpay-demo-operator)" node server.mjs
else
  echo
echo "Demo flow finished (--no-serve)."
fi
