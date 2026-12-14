const $ = (id) => document.getElementById(id);
const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));

function fmt(stroops, sym) {
  if (stroops === null || stroops === undefined) return "—";
  const neg = String(stroops).startsWith("-");
  const v = BigInt(stroops);
  const abs = neg ? -v : v;
  const whole = abs / 10000000n;
  const frac = (abs % 10000000n).toString().padStart(7, "0").replace(/0+$/, "");
  return `${neg ? "-" : ""}${whole.toLocaleString("en-US")}${frac ? "." + frac : ""} ${sym}`;
}

function wib(iso) {
  if (!iso) return "—";
  return new Date(iso).toLocaleString("en-GB", { timeZone: "Asia/Jakarta", hour12: false, day: "2-digit", month: "short", hour: "2-digit", minute: "2-digit", second: "2-digit" });
}

const short = (h) => (h ? `${h.slice(0, 6)}…${h.slice(-4)}` : "");

function statusPill(s) {
  const cls = /pending|unknown/.test(s || "") ? "pending" : /credited|paid/.test(s || "") ? "ok" : "neutral";
  return `<span class="pill ${cls}">${esc(s || "")}</span>`;
}

function render(s) {
  const sym = s.tokenSymbol;
  $("net").innerHTML = `<b>${esc(s.network)}</b> · Protocol 30<br/>last ledger ${esc(s.lastLedger ?? "—")} · synced ${esc(wib(s.lastSync))} WIB${s.autoCredit ? " · operator auto-credit on" : ""}${s.lastError ? `<br/><span style="color:var(--bad)">${esc(s.lastError)}</span>` : ""}`;

  const r = s.reconcile;
  if (r) {
    const un = BigInt(r.unattributed);
    $("recon").innerHTML = `
      <div class="card"><div class="k">Held by vault</div><div class="v">${fmt(r.held, sym)}</div></div>
      <div class="card"><div class="k">Customer liabilities</div><div class="v">${fmt(r.liabilities, sym)}</div></div>
      <div class="card ${un === 0n ? "" : "warn"}"><div class="k">Unattributed</div><div class="v">${fmt(r.unattributed, sym)}</div></div>
      <div class="card ${r.solvent ? "ok" : "bad"}"><div class="k">reconcile()</div><div class="v">${r.solvent ? (un === 0n ? "Balanced" : "Solvent") : "INSOLVENT"}</div></div>
      <div class="card"><div class="k">Customers</div><div class="v">${s.customers.length}</div></div>`;
  }

  $("customers").innerHTML = s.customers.map((c) => `
    <div class="customer">
      <div>
        <h3>${esc(c.label)}<span class="badge">mux id ${esc(c.id)}</span></h3>
        <div class="bal">${fmt(c.balance, sym)}</div>
        <div class="addr">${esc(c.depositAddress)}</div>
        <button class="copy" data-copy="${esc(c.depositAddress)}">copy W address</button>
        <div class="meta">owner <span class="mono">${esc(short(c.owner))}</span> · registered in <a target="_blank" rel="noopener" href="${s.explorer.tx}${esc(c.registeredTx)}">${esc(short(c.registeredTx))}</a></div>
      </div>
      <img class="qr" alt="QR for ${esc(c.label)} deposit address" src="/api/qr?text=${encodeURIComponent(c.depositAddress)}" />
    </div>`).join("") || `<p class="hint">No customers yet.</p>`;

  const label = (id) => {
    const c = s.customers.find((x) => x.id === String(id));
    return c ? `${esc(c.label)} (#${esc(id)})` : `#${esc(id)}`;
  };
  const kinds = { registered: "Customer registered", deposit: "Deposit", "external-deposit": "External deposit", credit: "Credit attested", withdraw: "Withdrawal" };
  $("activity").innerHTML = [...s.activity].reverse().map((a) => `
    <tr>
      <td>${esc(wib(a.time))}</td>
      <td>${esc(kinds[a.kind] || a.kind)}</td>
      <td>${label(a.customerId)}</td>
      <td class="amt">${a.amount ? fmt(a.amount, sym) : "—"}</td>
      <td>${esc(a.path || a.detail || "")}</td>
      <td>${a.status ? statusPill(a.status) : ""}${a.creditTx ? ` <a class="mono" target="_blank" rel="noopener" href="${s.explorer.tx}${esc(a.creditTx)}">credit ${esc(short(a.creditTx))}</a>` : ""}</td>
      <td><a class="mono" target="_blank" rel="noopener" href="${s.explorer.tx}${esc(a.txHash)}">${esc(short(a.txHash))}</a></td>
    </tr>`).join("");

  const rows = [
    ["Vault contract", `<a class="mono" target="_blank" rel="noopener" href="${s.explorer.contract}${esc(s.vault)}">${esc(s.vault)}</a>`],
    ["Token (SAC)", `<a class="mono" target="_blank" rel="noopener" href="${s.explorer.contract}${esc(s.token)}">${esc(s.token)}</a> (${esc(sym)})`],
    ["Admin", `<span class="mono">${esc(s.admin)}</span>`],
    ["Operator", `<span class="mono">${esc(s.operator)}</span>`],
    ["Indexed from ledger", esc(s.startLedger)],
  ];
  $("deploy").innerHTML = rows.map(([k, v]) => `<dt>${k}</dt><dd>${v}</dd>`).join("");

  document.querySelectorAll("button.copy").forEach((b) => b.onclick = async () => {
    try { await navigator.clipboard.writeText(b.dataset.copy); b.textContent = "copied"; setTimeout(() => (b.textContent = "copy W address"), 1200); } catch {}
  });
}

async function tick() {
  try {
    const res = await fetch("/api/state", { cache: "no-store" });
    render(await res.json());
  } catch (e) {
    $("net").textContent = "dashboard API unreachable";
  }
}
tick();
setInterval(tick, 4000);
