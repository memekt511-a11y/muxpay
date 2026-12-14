#!/usr/bin/env node
// MuxPay indexer + API + dashboard server.
//
// Reads Soroban RPC events for a MuxVault deployment and the token SAC,
// rebuilds the customer ledger view, and (optionally) acts as the operator
// that credits external deposits (plain SAC transfers to a W... address).
//
// Configuration (environment variables, no secrets in the repo):
//   MUXPAY_CONFIG        path to a deployment JSON (default ../deployments/testnet.json)
//   PORT                 HTTP port (default 8787)
//   MUXPAY_OPERATOR_SECRET  operator secret key; enables automatic credit_external
//   MUXPAY_AUTOCREDIT    "1" to credit detected external deposits automatically
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  Address,
  Contract,
  Keypair,
  Networks,
  TransactionBuilder,
  BASE_FEE,
  nativeToScVal,
  scValToNative,
  rpc,
  xdr,
} from "@stellar/stellar-sdk";
import QRCode from "qrcode";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const CONFIG_PATH = path.resolve(
  process.env.MUXPAY_CONFIG || path.join(__dirname, "..", "deployments", "testnet.json"),
);
const cfg = JSON.parse(fs.readFileSync(CONFIG_PATH, "utf8"));
const PORT = Number(process.env.PORT || 8787);
const NETWORK_PASSPHRASE = cfg.networkPassphrase || Networks.TESTNET;
const server = new rpc.Server(cfg.rpcUrl || "https://soroban-testnet.stellar.org");
const VAULT = cfg.vault;
const TOKEN = cfg.token;
const START_LEDGER = Number(cfg.startLedger);
const AUTOCREDIT = process.env.MUXPAY_AUTOCREDIT === "1" && !!process.env.MUXPAY_OPERATOR_SECRET;
const operatorKp = process.env.MUXPAY_OPERATOR_SECRET
  ? Keypair.fromSecret(process.env.MUXPAY_OPERATOR_SECRET)
  : null;

const state = {
  customers: new Map(), // id -> {id,label,owner,depositAddress,registeredTx,registeredLedger}
  activity: [], // newest last
  external: new Map(), // eventId -> external deposit
  cursorLedger: START_LEDGER,
  lastLedger: null,
  lastSync: null,
  lastError: null,
  reconcile: null,
  balances: {},
  credits: [],
};
const seenEvents = new Set();

const sym = (s) => nativeToScVal(s, { type: "symbol" }).toXDR("base64");
const addrTopic = (a) => Address.fromString(a).toScVal().toXDR("base64");

function jsonSafe(v) {
  return JSON.parse(
    JSON.stringify(v, (_k, x) => {
      if (typeof x === "bigint") return x.toString();
      if (x && typeof x === "object" && typeof x.toString === "function" && x.constructor && /Address/.test(x.constructor.name)) {
        return x.toString();
      }
      if (x instanceof Uint8Array || (x && x.type === "Buffer")) return Buffer.from(x.data || x).toString("hex");
      return x;
    }),
  );
}

async function fetchEvents(filters, startLedger) {
  const out = [];
  let cursor = null;
  for (let i = 0; i < 50; i++) {
    const req = cursor
      ? { cursor, filters, limit: 1000 }
      : { startLedger, filters, limit: 1000 };
    const res = await server.getEvents(req);
    out.push(...res.events);
    state.lastLedger = res.latestLedger;
    if (res.events.length < 1000) break;
    cursor = res.cursor;
    if (!cursor) break;
  }
  return out;
}

async function simulateRead(method, args = []) {
  const account = await server.getAccount(cfg.simSource || cfg.admin);
  const tx = new TransactionBuilder(account, { fee: BASE_FEE, networkPassphrase: NETWORK_PASSPHRASE })
    .addOperation(new Contract(VAULT).call(method, ...args))
    .setTimeout(30)
    .build();
  const sim = await server.simulateTransaction(tx);
  if (rpc.Api.isSimulationError(sim)) throw new Error(sim.error);
  return scValToNative(sim.result.retval);
}

function addActivity(item) {
  if (seenEvents.has(item.eventId)) return false;
  seenEvents.add(item.eventId);
  state.activity.push(item);
  return true;
}

async function sync() {
  try {
    const from = Math.max(START_LEDGER, 1);
    const vaultEvents = await fetchEvents(
      [{ type: "contract", contractIds: [VAULT] }],
      from,
    );
    for (const e of vaultEvents) {
      const topics = e.topic.map((t) => scValToNative(t));
      const name = String(topics[0]);
      const value = jsonSafe(scValToNative(e.value));
      const base = {
        eventId: e.id,
        ledger: e.ledger,
        time: e.ledgerClosedAt,
        txHash: e.txHash,
      };
      if (name === "registered") {
        const id = String(topics[1]);
        state.customers.set(id, {
          id,
          label: value.label,
          owner: String(value.owner),
          depositAddress: value.deposit_address,
          registeredTx: e.txHash,
          registeredLedger: e.ledger,
        });
        addActivity({ ...base, kind: "registered", customerId: id, detail: value.label });
      } else if (name === "deposited") {
        addActivity({
          ...base,
          kind: "deposit",
          path: "vault.deposit (trustless)",
          customerId: String(topics[1]),
          token: String(topics[2]),
          amount: String(value.amount),
          from: String(value.from),
          balanceAfter: String(value.balance),
          status: "credited on-chain by the vault",
        });
      } else if (name === "credited") {
        const ref = value.reference;
        addActivity({
          ...base,
          kind: "credit",
          path: "operator credit_external",
          customerId: String(topics[1]),
          token: String(topics[2]),
          amount: String(value.amount),
          reference: ref,
          balanceAfter: String(value.balance),
          status: "credited",
        });
        for (const ext of state.external.values()) {
          if (ext.txHash === ref) {
            ext.status = "credited";
            ext.creditTx = e.txHash;
          }
        }
      } else if (name === "withdrawn") {
        addActivity({
          ...base,
          kind: "withdraw",
          customerId: String(topics[1]),
          token: String(topics[2]),
          amount: String(value.amount),
          to: String(value.to),
          balanceAfter: String(value.balance),
          status: "paid out",
        });
      }
    }

    // SAC transfers *to* the vault. Direct W-address deposits carry to_muxed_id.
    const sacEvents = await fetchEvents(
      [
        {
          type: "contract",
          contractIds: [TOKEN],
          topics: [[sym("transfer"), "*", addrTopic(VAULT), "*"]],
        },
      ],
      from,
    );
    for (const e of sacEvents) {
      const topics = e.topic.map((t) => scValToNative(t));
      const value = jsonSafe(scValToNative(e.value));
      if (!value || typeof value !== "object" || value.to_muxed_id === undefined || value.to_muxed_id === null) {
        continue; // vault.deposit pulls / plain donations have no mux id
      }
      const id = String(value.to_muxed_id);
      if (!state.external.has(e.id)) {
        state.external.set(e.id, {
          eventId: e.id,
          ledger: e.ledger,
          time: e.ledgerClosedAt,
          txHash: e.txHash,
          from: String(topics[1]),
          customerId: id,
          amount: String(value.amount),
          status: "pending credit",
          creditTx: null,
        });
      }
    }
    // Re-evaluate credit status from credited events (order independent).
    const creditedRefs = new Map();
    for (const a of state.activity) if (a.kind === "credit") creditedRefs.set(a.reference, a.txHash);
    for (const ext of state.external.values()) {
      const known = state.customers.has(ext.customerId);
      if (creditedRefs.has(ext.txHash)) {
        ext.status = "credited";
        ext.creditTx = creditedRefs.get(ext.txHash);
      } else {
        try {
          const done = await simulateRead("is_credited", [
            xdr.ScVal.scvBytes(Buffer.from(ext.txHash, "hex")),
          ]);
          ext.status = done ? "credited" : known ? "pending credit" : "unknown mux id";
        } catch {
          ext.status = known ? "pending credit" : "unknown mux id";
        }
      }
      addActivity({
        eventId: "ext-" + ext.eventId,
        ledger: ext.ledger,
        time: ext.time,
        txHash: ext.txHash,
        kind: "external-deposit",
        path: "SAC transfer to W address",
        customerId: ext.customerId,
        amount: ext.amount,
        from: ext.from,
        status: ext.status,
        creditTx: ext.creditTx,
      });
      const act = state.activity.find((a) => a.eventId === "ext-" + ext.eventId);
      if (act) {
        act.status = ext.status;
        act.creditTx = ext.creditTx;
      }
    }

    if (AUTOCREDIT) await autoCredit();

    // On-chain balances and reconciliation, read straight from the contract.
    const rec = jsonSafe(await simulateRead("reconcile", [Address.fromString(TOKEN).toScVal()]));
    state.reconcile = rec;
    const balances = {};
    for (const id of state.customers.keys()) {
      const b = await simulateRead("balance", [
        nativeToScVal(BigInt(id), { type: "u64" }),
        Address.fromString(TOKEN).toScVal(),
      ]);
      balances[id] = String(b);
    }
    state.balances = balances;
    state.lastSync = new Date().toISOString();
    state.lastError = null;
  } catch (err) {
    state.lastError = String(err && err.message ? err.message : err);
    console.error("[indexer] sync error:", state.lastError);
  }
}

const crediting = new Set();
async function autoCredit() {
  for (const ext of state.external.values()) {
    if (ext.status !== "pending credit" || crediting.has(ext.eventId)) continue;
    crediting.add(ext.eventId);
    try {
      const hash = await submitCredit(ext);
      ext.status = "credited";
      ext.creditTx = hash;
      state.credits.push({ depositTx: ext.txHash, creditTx: hash, customerId: ext.customerId, amount: ext.amount });
      console.log(`[operator] credited customer ${ext.customerId} amount ${ext.amount} deposit ${ext.txHash} -> credit tx ${hash}`);
    } catch (err) {
      console.error(`[operator] credit failed for ${ext.txHash}:`, err.message || err);
    } finally {
      crediting.delete(ext.eventId);
    }
  }
}

async function submitCredit(ext) {
  const account = await server.getAccount(operatorKp.publicKey());
  const tx = new TransactionBuilder(account, { fee: BASE_FEE, networkPassphrase: NETWORK_PASSPHRASE })
    .addOperation(
      new Contract(VAULT).call(
        "credit_external",
        Address.fromString(TOKEN).toScVal(),
        nativeToScVal(BigInt(ext.customerId), { type: "u64" }),
        nativeToScVal(BigInt(ext.amount), { type: "i128" }),
        xdr.ScVal.scvBytes(Buffer.from(ext.txHash, "hex")),
      ),
    )
    .setTimeout(60)
    .build();
  const prepared = await server.prepareTransaction(tx);
  prepared.sign(operatorKp);
  const sent = await server.sendTransaction(prepared);
  if (sent.status === "ERROR") throw new Error("send failed: " + JSON.stringify(sent.errorResult));
  for (let i = 0; i < 30; i++) {
    await new Promise((r) => setTimeout(r, 1500));
    const g = await server.getTransaction(sent.hash);
    if (g.status === "SUCCESS") return sent.hash;
    if (g.status === "FAILED") throw new Error("credit tx failed " + sent.hash);
  }
  throw new Error("timeout waiting for " + sent.hash);
}

function snapshot() {
  const customers = [...state.customers.values()]
    .sort((a, b) => Number(a.id) - Number(b.id))
    .map((c) => ({ ...c, balance: state.balances[c.id] ?? null }));
  const activity = [...state.activity].sort((a, b) => (a.ledger - b.ledger) || a.eventId.localeCompare(b.eventId));
  return {
    network: cfg.network || "testnet",
    vault: VAULT,
    token: TOKEN,
    tokenSymbol: cfg.tokenSymbol || "XLM",
    decimals: 7,
    admin: cfg.admin,
    operator: cfg.operator,
    startLedger: START_LEDGER,
    lastLedger: state.lastLedger,
    lastSync: state.lastSync,
    lastError: state.lastError,
    autoCredit: AUTOCREDIT,
    customers,
    activity,
    externalDeposits: [...state.external.values()],
    operatorCredits: state.credits,
    reconcile: state.reconcile,
    explorer: {
      tx: "https://stellar.expert/explorer/testnet/tx/",
      contract: "https://stellar.expert/explorer/testnet/contract/",
    },
  };
}

const MIME = { ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml" };

const httpServer = http.createServer(async (req, res) => {
  const url = new URL(req.url, `http://${req.headers.host}`);
  try {
    if (url.pathname === "/api/state") {
      res.writeHead(200, { "content-type": "application/json", "cache-control": "no-store" });
      res.end(JSON.stringify(snapshot()));
      return;
    }
    if (url.pathname === "/api/qr") {
      const text = url.searchParams.get("text") || "";
      if (!text || text.length > 200) {
        res.writeHead(400);
        res.end("bad text");
        return;
      }
      const svg = await QRCode.toString(text, { type: "svg", margin: 1, width: 180 });
      res.writeHead(200, { "content-type": "image/svg+xml", "cache-control": "max-age=3600" });
      res.end(svg);
      return;
    }
    if (url.pathname === "/api/health") {
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify({ ok: !state.lastError, lastSync: state.lastSync, error: state.lastError }));
      return;
    }
    let file = url.pathname === "/" ? "/index.html" : url.pathname;
    file = path.normalize(file).replace(/^(\.\.[/\\])+/, "");
    const full = path.join(__dirname, "public", file);
    if (!full.startsWith(path.join(__dirname, "public")) || !fs.existsSync(full) || fs.statSync(full).isDirectory()) {
      res.writeHead(404);
      res.end("not found");
      return;
    }
    res.writeHead(200, { "content-type": MIME[path.extname(full)] || "application/octet-stream" });
    res.end(fs.readFileSync(full));
  } catch (err) {
    res.writeHead(500);
    res.end(String(err));
  }
});

async function loop() {
  await sync();
  setTimeout(loop, 5000);
}

httpServer.listen(PORT, "127.0.0.1", () => {
  console.log(`MuxPay dashboard: http://127.0.0.1:${PORT}  (vault ${VAULT}, autoCredit=${AUTOCREDIT})`);
});
loop();

export { snapshot };
