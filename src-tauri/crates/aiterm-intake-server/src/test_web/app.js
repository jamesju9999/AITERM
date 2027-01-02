import { WORDS } from "/words.js";

// ---- 語言與小工具 ----
let zh = (localStorage.getItem("lang") ?? navigator.language ?? "zh").toLowerCase().startsWith("zh");
const t = (k, ...a) => (WORDS[k]?.[zh ? 0 : 1] ?? k).replace(/\{(\d)\}/g, (_, n) => a[n] ?? "");
const date = (s) => (s ? new Date(s * 1000).toLocaleString(zh ? "zh-TW" : "en", { dateStyle: "short", timeStyle: "short" }) : "");
const dno = (d) => d.ext_id ?? `D-${String(d.no).padStart(3, "0")}`;
const cno = (c) => `T-${String(c.no).padStart(3, "0")}`;

/** 建元素。文字一律當純文字，不會被當成 HTML。 */
function h(tag, props, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(props ?? {})) {
    if (v === undefined || v === null || v === false) continue;
    if (k.startsWith("on")) e.addEventListener(k.slice(2), v);
    else if (k === "class") e.className = v;
    else if (k in e && typeof v !== "string") e[k] = v;
    else e.setAttribute(k, v === true ? "" : v);
  }
  e.append(...kids.flat(Infinity).filter((x) => x !== null && x !== undefined && x !== false && x !== ""));
  return e;
}
let asking = ""; // 剛按的按鈕的說明；打開的填寫視窗沒有自己的說明時就用它
/** 按鈕或連結的說明：滑過去看得到，也會列在 `help` 裡。 */
const hinted = (e, hint) => (hint ? Object.assign(e, { hint, title: hint }) : e);
const btn = (label, onclick, cls = "", hint = "") => hinted(h("button", { type: "button", class: cls, onclick: (e) => ((asking = hint), run(e.currentTarget, onclick)) }, label), hint);
/** 有說明的按鈕：文字是 `key`，說明是 `b_<about>`。 */
const hbtn = (key, onclick, cls, about = key) => btn(t(key), onclick, cls, t(`b_${about}`));
let helpOn = localStorage.getItem("help") === "on";
/** 「?」：這一頁的按鈕各是做什麼的。平常收著（要做什麼看「下一步」），打開以後每一頁都打開。 */
const helpBtn = () => {
  const b = btn("?", () => void localStorage.setItem("help", (helpOn = !helpOn) ? "on" : "off"), `small ask ${helpOn ? "on" : ""}`);
  b.title = t("help");
  b.setAttribute("aria-label", t("help"));
  b.setAttribute("aria-expanded", String(helpOn));
  return b;
};
/** 「?」打開時列出這些按鈕的說明；「更多」裡的已經各自寫了說明，不重複。 */
function help(...kids) {
  if (!helpOn) return null;
  const list = new Map();
  for (const e of kids.flat(Infinity)) if (e instanceof Element) for (const x of [e, ...e.querySelectorAll("button,a")]) if (x.hint && !x.closest(".menu")) list.set(x.textContent.replace(/ ↗|（\d+）$/g, ""), x.hint);
  return list.size > 0 && h("div", { class: "help" }, [...list].map(([k, v]) => h("p", null, h("b", null, k), v)));
}
/** 「更多」：不常用的按鈕收在一起，每一個都寫按了會怎樣。 */
function menu(...kids) {
  const on = kids.flat(Infinity).filter(Boolean);
  for (const e of on) {
    e.className = "";
    e.title = "";
    e.replaceChildren(h("b", null, e.textContent), h("span", null, e.hint));
  }
  return on.length > 0 && h("details", { class: "menu" }, h("summary", { class: "btn small" }, t("more")), h("div", null, on));
}
const tag = (label, tone = "") => h("span", { class: `tag ${tone}` }, label);
const dl = (...rows) => {
  const on = rows.filter((r) => r && r[1]);
  return on.length ? h("dl", null, on.map(([k, v]) => [h("dt", null, k), h("dd", null, v)])) : null;
};
const TONE = { passed: "ok", pass: "ok", closed: "ok", active: "ok", failed: "bad", fail: "bad", released: "bad", open: "bad", testing: "", retest: "", fixing: "", cancelled: "plain", disabled: "plain" };
const tone = (s) => TONE[s] ?? "warn";

function toast(msg) {
  document.querySelector(".toast")?.remove();
  const e = h("div", { class: "toast", role: "status" }, msg);
  document.body.append(e);
  setTimeout(() => e.remove(), 6000);
}

class Gone extends Error {}
/** 上次讀到的內容。畫面每 10 秒重讀，沒變時 server 只回 304，就用手上這份。 */
const kept = new Map();
async function api(path, body) {
  let r;
  try {
    r = await fetch(path, body === undefined ? { headers: kept.has(path) ? { "If-None-Match": kept.get(path).tag } : {} } : { method: "POST", headers: { "Content-Type": body instanceof Blob ? body.type || "application/octet-stream" : "application/json" }, body: body instanceof Blob ? body : JSON.stringify(body) });
  } catch {
    throw new Error(t("offline"));
  }
  if (r.status === 304 && kept.has(path)) return kept.get(path).v;
  const v = await r.json().catch(() => ({}));
  if (r.status === 401 && path !== "/api/login") throw new Gone();
  if (!r.ok) throw new Error(v.error ?? `HTTP ${r.status}`);
  const tag = body === undefined && r.headers.get("etag");
  if (tag) {
    kept.delete(path);
    kept.set(path, { tag, v });
    if (kept.size > 5) kept.delete(kept.keys().next().value); // 看過的大專案不要一直佔著記憶體
  }
  return v;
}

/** 執行按鈕的動作：期間不能再按，失敗說明原因，做完重讀畫面。 */
async function run(el, f) {
  if (el) el.disabled = true;
  try {
    if ((await f()) !== false) await show();
  } catch (e) {
    if (e instanceof Gone) return signIn();
    toast(e.message);
    await show().catch(() => {});
  } finally {
    if (el) el.disabled = false;
  }
}

/** 填寫視窗。送出失敗時留在原地，填的內容不會不見。取消回傳 false。 */
function dialog(title, fields, submit, { intro = asking && h("p", { class: "muted" }, asking), action = t("ok"), cls = "primary" } = {}) {
  const box = h("dialog");
  return new Promise((resolve) => {
    const get = {};
    const files = [];
    const body = fields.filter(Boolean).map((f) => {
      let input;
      // 沒有標「選填」的就是要填；有預設值或本來就有選的不用標。
      const label = !f.required && f.opt !== false && !["check", "select", "head", "number"].includes(f.type) ? f.label + t("optional") : f.label;
      if (f.type === "head") return h("b", null, f.label);
      if (f.type === "area") input = h("textarea", { required: f.required, maxLength: f.max ?? 4000, placeholder: f.ph });
      else if (f.type === "select") input = h("select", { onchange: () => f.change?.(input.value, box) }, f.options.map(([v, l]) => h("option", { value: v }, l)));
      else if (f.type === "files") {
        const list = h("div", { class: "shots" });
        const add = (more) => {
          for (const x of more) if (files.length < 5 && x.type.startsWith("image/")) files.push(x);
          files.show = () => add([]);
          list.replaceChildren(...files.map((x, n) => h("figure", null, h("img", { src: URL.createObjectURL(x), alt: x.name }), h("button", { type: "button", "aria-label": t("remove"), onclick: () => (files.splice(n, 1), add([])) }, "✕"))));
        };
        input = h("input", { type: "file", accept: "image/png,image/jpeg,image/webp", multiple: true, onchange: () => (add(input.files), (input.value = "")) });
        box.addEventListener("paste", (e) => e.clipboardData?.files.length && (e.preventDefault(), add(e.clipboardData.files)));
        get[f.key] = () => files;
        return h("label", null, label, input, h("span", { class: "muted" }, t("shots_hint")), list);
      } else if (f.type === "check") {
        input = h("input", { type: "checkbox" });
        input.checked = !!f.value;
        get[f.key] = () => input.checked;
        return h("label", { class: "check" }, input, h("span", null, f.label));
      } else input = h("input", { type: f.type ?? "text", required: f.required, readOnly: f.readonly, placeholder: f.ph, min: f.min, max: f.max, autocapitalize: "off", autocorrect: "off", spellcheck: "false", oninput: () => f.input?.(input.value) });
      input.value = f.value ?? "";
      get[f.key] = () => (f.type === "number" ? Number(input.value) : input.value);
      return h("label", { "data-key": f.key }, label, input, f.hint && h("span", { class: "muted" }, f.hint));
    });
    // 勾選的很多時可以搜尋；藏起來的仍然保留勾選。
    const checks = fields.filter(Boolean).map((f, n) => [f, body[n]]).filter(([f]) => f.type === "check");
    if (checks.length > 10) body.splice(body.indexOf(checks[0][1]), 0, h("input", { type: "search", placeholder: t("find_item"), "aria-label": t("find_item"), onkeydown: (e) => e.key === "Enter" && e.preventDefault(), oninput: (e) => {
      const ok = matcher(e.target.value);
      for (const [f, el] of checks) el.hidden = !ok(f.label);
    } }));
    const err = h("p", { class: "note bad", role: "alert", hidden: true });
    const go = h("button", { class: cls }, action);
    const form = h("form", { onsubmit: async (e) => {
      e.preventDefault();
      go.disabled = true;
      err.hidden = true;
      try {
        await submit(Object.fromEntries(Object.entries(get).map(([k, f]) => [k, f()])));
        box.close("ok");
      } catch (x) {
        err.textContent = x instanceof Gone ? t("expired") : x.message;
        // 文字已經存了，只剩截圖要重傳。
        if (x.saved) form.querySelectorAll("textarea, input:not([type=file])").forEach((e) => (e.disabled = true));
        err.hidden = false;
      } finally {
        go.disabled = false;
      }
    } }, h("h2", null, title), intro, body, err, h("div", { class: "row" }, go, h("button", { type: "button", onclick: () => box.close() }, t("cancel"))));
    box.append(form);
    fields.filter(Boolean).forEach((f) => f.type === "select" && f.change?.(f.value ?? f.options[0][0], box));
    box.addEventListener("close", () => (box.remove(), resolve(box.returnValue === "ok" ? undefined : false)));
    document.body.append(box);
    box.showModal();
  });
}
async function upload(owner, id, files) {
  while (files.length) {
    const f = files[0];
    try {
      await api(`/api/files?owner=${owner}&id=${id}&name=${encodeURIComponent(f.name || "screenshot.png")}`, f);
    } catch (e) {
      throw e instanceof Gone ? e : Object.assign(new Error(t("shots_failed", e.message)), { saved: true });
    }
    files.shift();
    files.show?.();
  }
}

// ---- 共用的欄位 ----
const contentFields = (c = {}) => [
  { key: "steps", label: t("steps"), type: "area", required: true, value: c.steps, ph: t("ph_steps") },
  { key: "expected", label: t("expected"), type: "area", required: true, value: c.expected, ph: t("ph_expected") },
  { key: "precondition", label: t("precondition"), type: "area", max: 2000, value: c.precondition, ph: t("ph_pre") },
  { key: "title", label: t("title"), value: c.title, ph: t("ph_title") },
];
const contentOf = (v) => ({ title: v.title, steps: v.steps, expected: v.expected, precondition: v.precondition });
const shotsOf = (files, mine) => files.length > 0 && h("div", { class: "shots" }, files.map((f) => h("figure", null, h("a", { href: `/api/files/${f.id}`, target: "_blank", rel: "noopener", "aria-label": t("zoom", f.name), onclick: (e) => e.metaKey || e.ctrlKey || e.shiftKey || (e.preventDefault(), viewer(files, files.indexOf(f))) }, h("img", { src: `/api/files/${f.id}`, alt: f.name, loading: "lazy" })), mine && btn("✕", () => api(`/api/files/${f.id}/remove`, {})))));

/** 在原頁放大截圖：左右鍵切換，Esc、按空白處或「關閉」離開。 */
function viewer(files, at) {
  const img = h("img"), name = h("span", { class: "grow" }), raw = h("a", { class: "btn small", target: "_blank", rel: "noopener" }, `${t("open_raw")} ↗`);
  const go = (step) => {
    at = (at + step + files.length) % files.length;
    const f = files[at];
    img.src = raw.href = `/api/files/${f.id}`;
    img.alt = f.name;
    name.textContent = files.length > 1 ? `${at + 1} / ${files.length}　${f.name}` : f.name;
  };
  const many = files.length > 1;
  const box = h("dialog", { class: "viewer", "aria-label": t("shots"), onclick: (e) => [box, stage].includes(e.target) && box.close(), onclose: () => box.remove(),
    onkeydown: (e) => many && { ArrowLeft: 1, ArrowRight: 1 }[e.key] && (e.preventDefault(), go(e.key === "ArrowLeft" ? -1 : 1)) });
  const stage = h("div", { class: "stage" }, img);
  const close = h("button", { type: "button", class: "small", onclick: () => box.close() }, t("close"));
  box.append(h("div", { class: "row" }, name, many && h("button", { type: "button", class: "small", "aria-label": t("prev"), onclick: () => go(-1) }, "←"), many && h("button", { type: "button", class: "small", "aria-label": t("nxt"), onclick: () => go(1) }, "→"), raw, close), stage);
  go(0);
  document.body.append(box);
  box.showModal();
  close.focus();
}

function noteOf(l) {
  if (!l.note.startsWith("{")) return WORDS[`x_${l.note}`] ? t(`x_${l.note}`) : l.note;
  try {
    const f = JSON.parse(l.note);
    return [t(`x_${f.result}`), f.reason, f.version].filter(Boolean).join("｜");
  } catch {
    return l.note;
  }
}
const historyList = (list) => h("ul", { class: "muted" }, list.map((l) => h("li", { class: "pre" }, `${date(l.at)}　${l.by_name}　${t(`h_${l.action}`)}${l.note ? `：${noteOf(l)}` : ""}`)));

// ---- 畫面 ----
const app = document.getElementById("app");
const opened = new Set(); // 展開的歷程
const picked = new Set(); // 負責人選取要分派的項目
let filter = "";
let led = ""; // 「帶我去」切過去的清單；那裡做完了就回到全部，不停在空的清單
let chosen = ""; // 右邊正在看的項目；"-"＝窄畫面上收起來
let landing = ""; // 打開這一輪時顯示的清單；測到一半不自動換，項目才不會像是不見了
let closedToo = false;
const find = {}; // 各清單的搜尋字；看完一輪回來還在
/** 名稱、編號這類要每個詞都有；內文（`more`）要整句符合，不然搜「案例 3」會因為步驟裡有「3.」而全部都中。 */
const matcher = (q) => {
  const words = (q ?? "").toLowerCase().split(/\s+/).filter(Boolean);
  const all = words.join(" ");
  return Object.assign((text, more = "") => words.every((w) => text.toLowerCase().includes(w)) || more.toLowerCase().includes(all), { on: words.length > 0 });
};
const MANY = 10; // 超過才需要搜尋
const searchBox = (key, label, sift) => h("input", { type: "search", class: "find", "data-k": "find", placeholder: label, "aria-label": label, value: find[key] ?? "", oninput: (e) => ((find[key] = e.target.value), sift()) });
let last = "";
let who = null; // 登入的人：{ me, since, unreachable, projects }
let here = ""; // 目前畫面屬於哪個專案
let code = null; // 綁定通知用的代碼：{ code, expires_at, had }

const brand = () => h("a", { class: "brand", href: "#/", "aria-label": `AITERM ${t("app")}` }, h("img", { src: "/icon.png", alt: "" }), h("span", null, `AITERM ${t("app")}`));

/** 在專案裡是那個專案的角色；其他頁面列出所有角色。 */
const rolesOf = () => [...new Set((who?.projects ?? []).filter((p) => !here || p.id === here).map((p) => p.role))].sort();
/** 登入的人與角色，每一頁都看得到。 */
const identity = () => who && h("a", { class: "who", href: "#/me", title: t("my_account"), "aria-label": `${t("my_account")}：${who.me.name} ${rolesOf().map((r) => t(r)).join("、")}`, "aria-current": location.hash === "#/me" ? "page" : null },
  h("span", { class: "face", "aria-hidden": "true" }, [...who.me.name][0]), h("span", { class: "who-text" }, h("b", null, who.me.name), h("span", null, rolesOf().map((r) => t(r)).join("、") || t("no_role"))));

const seen = { hash: "", sel: "" };
/** 左側清單自己捲動：重畫後留在原來的位置；換了一項就捲到看得見它，只動清單、不動整頁。 */
function keepSide(was) {
  const list = app.querySelector(".side>.list"), el = list?.querySelector(".pick.sel");
  Object.assign(seen, { hash: location.hash, sel: el?.querySelector("button").dataset.k ?? "" });
  if (!list || list.scrollHeight <= list.clientHeight) return;
  if (was.hash === seen.hash) list.scrollTop = was.top;
  if (!el || (was.hash === seen.hash && was.sel === seen.sel)) return;
  const a = el.getBoundingClientRect(), b = list.getBoundingClientRect();
  if (a.top < b.top || a.bottom > b.bottom) list.scrollTop += a.top - b.top - (b.height - a.height) / 2;
}

/** 左邊清單、右邊（窄畫面是下面）一項。`rows`：[元素, [名稱, 內文], 是不是打開的那一項]。 */
function sideBySide(key, rows, detail) {
  const none = h("div", { class: "empty" }, t("no_hit"));
  const sift = () => {
    const ok = matcher(rows.length > MANY ? find[key] : "");
    for (const [el, text] of rows) el.hidden = !ok(...text);
    none.hidden = rows.some(([el]) => !el.hidden);
    list.scrollTop = 0;
  };
  const list = h("div", { class: "list" }, rows.map(([el, , on]) => [el, narrow.matches && on && detail]), none);
  sift();
  return h("div", { class: "work" }, h("div", { class: "side" }, rows.length > MANY && searchBox(key, t("find_item"), sift), list), !narrow.matches && detail);
}

/** `crumbs`：上層頁面，[網址, 名稱]。 */
function frame(title, crumbs, ...kids) {
  document.documentElement.lang = zh ? "zh-Hant" : "en";
  document.title = `${title}｜AITERM ${t("app")}`;
  // 重畫後把焦點還給清單上原本那一項，鍵盤操作才不會中斷。
  const at = document.activeElement?.dataset.k, caret = at === "find" ? document.activeElement.selectionStart : null;
  const side = app.querySelector(".side>.list"), was = { top: side?.scrollTop ?? 0, hash: seen.hash, sel: seen.sel };
  app.replaceChildren(
    h("header", { class: "top" }, h("div", null, brand(), h("nav", { class: "crumbs", "aria-label": t("back") }, crumbs.map(([href, label]) => h("a", { href }, label))), h("button", { type: "button", class: "small quiet", onclick: () => ((zh = !zh), localStorage.setItem("lang", zh ? "zh" : "en"), (last = ""), route()) }, t("other_lang")), !location.hash.startsWith("#login") && identity())),
    h("main", { class: /^#\/[rp]\//.test(location.hash) ? "wide" : "" }, kids),
  );
  const back = at && app.querySelector(`[data-k="${at}"]`);
  back?.focus({ preventScroll: true });
  if (caret != null) back?.setSelectionRange?.(caret, caret);
  keepSide(was);
}
const gate = (...kids) => app.replaceChildren(h("main", { class: "gate" }, h("div", { class: "card" }, brand(), kids)));

const logout = async () => (await api("/api/logout", {}), signIn(), false);
function signIn() {
  last = "";
  kept.clear();
  who = code = null;
  gate(h("h1", null, t("login_need")), h("p", { class: "muted" }, t("login_need_hint")));
}

async function loginPage(token) {
  // 先顯示身分、按下才兌換：通訊軟體預覽網址時不會把連結用掉。
  try {
    const who = await api("/api/login", { token, peek: true });
    gate(h("h1", null, t("login_as", who.name)), h("p", { class: "muted" }, t("login_note")),
      h("button", { type: "button", class: "primary", onclick: async (e) => {
        e.currentTarget.disabled = true;
        try {
          await api("/api/login", { token });
          history.replaceState(null, "", "/");
          await route();
        } catch (x) {
          toast(x.message);
        }
      } }, t("login_btn")));
  } catch (x) {
    gate(h("h1", null, t("login_need")), h("p", { class: "note bad", role: "alert" }, x.message));
  }
}

const dueText = (r) => (r.status !== "testing" ? "" : r.deadline * 1000 < Date.now() ? t("overdue", date(r.deadline)) : t("deadline", date(r.deadline)));
const narrow = matchMedia("(max-width:820px)");
narrow.addEventListener("change", () => last && show());
const testedOf = (c) => c.pass + c.fail + c.blocked;

const todoOf = (c) => c.total - c.known - c.ai;
/** 進度條：通過、不通過、無法測試，剩下的是還沒測。 */
function meter(c) {
  const e = h("div", { class: "meter", role: "img", "aria-label": t("tested", testedOf(c), todoOf(c)) }, [["ok", c.pass], ["bad", c.fail], ["warn", c.blocked], ["", c.pending]].filter(([, n]) => n > 0).map(([k, n]) => Object.assign(h("i", { class: k }), { n })));
  for (const i of e.children) i.style.flexGrow = i.n;
  return e;
}

/** 「我的帳號」：我是誰、在每個專案是什麼角色、通知送到哪裡。 */
async function mePage() {
  const n = await api("/api/notify");
  let account, mail, top;
  if (code && (n.bindings.length > code.had || code.expires_at * 1000 < Date.now())) code = null;
  return [[n, code], () => (frame(t("my_account"), [["#/", t("my_tests")]], h("div", { class: "row" }, h("h1", { class: "grow" }, t("my_account")), helpBtn()), (top = h("div")),
    (account = h("section", { class: "card" }, h("div", { class: "row" }, h("span", { class: "face big", "aria-hidden": "true" }, [...who.me.name][0]), h("div", { class: "grow" }, h("h2", null, who.me.name), h("p", { class: "muted" }, t("signed_in", date(who.since)))), hbtn("logout", logout)),
      who.projects.length === 0 && h("p", { class: "muted" }, t("no_project")))),
    who.projects.length > 0 && h("section", { class: "stack" }, h("h2", null, t("my_roles")), h("div", { class: "list" }, who.projects.map((p) => h("div", { class: "line" }, h("span", { class: "grow" }, h("h3", null, p.name), h("span", { class: "muted" }, [p.team, t(`can_${p.role}`)].filter(Boolean).join("・"))), tag(t(p.role), p.role === "lead" ? "" : "plain"))))),
    h("section", { class: "stack" }, h("h2", null, t("notices")), (mail = notices(n)))), top.replaceWith(...[help(account, mail)].filter(Boolean)))];
}

const channel = (c) => t(`ch_${c}`);
function notices(n) {
  if (!n.enabled) return h("div", { class: "card" }, h("p", { class: "muted" }, t("n_off")));
  const act = (b) => api("/api/notify", b);
  const usable = [...new Set(n.bindings.filter((b) => b.usable).map((b) => b.channel))];
  const kinds = [...new Set(n.bots.map((b) => b.channel))];
  return h("div", { class: "card" },
    h("p", { class: usable.length ? "note ok" : "note" }, usable.length ? t("n_goes_to", channel(usable.includes(n.preferred) ? n.preferred : usable[0])) : t("n_none")),
    !n.editable && h("p", { class: "muted" }, t("n_admin", n.person)),
    n.bindings.map((b) => h("div", { class: "row" }, h("b", null, channel(b.channel)), h("span", { class: "muted grow" }, [b.address, t("n_since", date(b.at)), !b.usable && t("n_closed")].filter(Boolean).join("・")),
      n.editable && hbtn("n_unbind", () => dialog(t("n_unbind"), [], () => act({ act: "unbind", channel: b.channel, bot: b.bot }), { intro: h("p", null, t("n_unbind_sure", channel(b.channel))), action: t("n_unbind"), cls: "fail" }), "small"))),
    n.editable && usable.length > 1 && h("label", null, t("n_prefer"), h("select", { onchange: (e) => run(e.target, () => act({ act: "prefer", channel: e.target.value })) }, (usable.includes(n.preferred) ? usable : ["", ...usable]).map((c) => h("option", { value: c, selected: c === n.preferred }, c ? channel(c) : t("n_auto"))))),
    n.editable && code && h("div", { class: "note info" }, h("p", null, t("n_code_how", kinds.map(channel).join("、"))), h("p", { class: "code" }, code.code), h("p", { class: "muted" }, [n.bots.filter((b) => b.name).map((b) => `${channel(b.channel)}：${b.name}`).join("　"), t("n_code_until", date(code.expires_at))].filter(Boolean).join("・"))),
    n.editable && h("div", { class: "row" },
      kinds.length > 0 && btn(code ? t("n_code_again") : t("n_bind", kinds.map(channel).join("／")), async () => void (code = { ...(await act({ act: "code" })), had: n.bindings.length }), usable.length || code ? "" : "primary", t("b_n_bind")),
      n.email && hbtn("n_bind_mail", () => dialog(t("n_bind_mail"), [{ key: "email", label: t("n_mail"), type: "email", required: true }], (f) => act({ act: "email", email: f.email }).then(() => toast(t("n_mail_sent"))), { action: t("n_send_mail") }))),
    n.editable && !kinds.length && !n.email && h("p", { class: "muted" }, t("n_nothing")));
}

/** 「下一步」：server 算好現在輪到誰，每一頁都用這一份。 */
const nextText = (n) => t(`w_${n.code}`, n.n, n.round?.no ?? "") + (n.more ? t("w_more", n.more) : "");
/** 固定在最上面的一條：輪到自己是醒目的，在等別人是灰的。`action` 是直接做的按鈕或連結。 */
const nextBar = (n, action) => h("div", { class: `next ${n.mine ? "mine" : ""}`, role: "status" }, h("p", null, !["none", "finished", "finished_lead"].includes(n.code) && h("b", null, t(n.mine ? "next" : "next_wait")), nextText(n)), n.mine && action);
/** 不在那一輪的頁面上時，帶他過去。 */
function nextLink(n, pid) {
  if (!n.mine) return null;
  const [href, label] = n.code === "decide" ? [`#/p/${pid}/problems`, t("nx_go")] : [`#/r/${n.round.id}`, t("go_round", n.round.no)];
  return h("a", { class: "btn primary", href }, label);
}

const DONE = ["none", "finished", "finished_lead"];
const projectCard = (p) => {
  const r = p.active ?? p.latest;
  const go = p.next.code === "first" ? hbtn("new_round", async () => newRound(await api(`/api/projects/${p.id}`)), "primary") : nextLink(p.next, p.id);
  const preparing = p.active?.status === "preparing"; // 還沒開始：沒有進度，測試人員也沒有東西可以看
  return h("section", { class: "card" }, h("div", { class: "row" }, h("h2", null, p.name), tag(t(p.role), p.role === "lead" ? "" : "plain"), h("span", { class: "grow" }), hinted(h("a", { href: `#/p/${p.id}`, class: "btn small quiet" }, t("open_project")), t("b_open_project"))),
    nextBar(p.next, go),
    r ? [h("div", { class: "row" }, h("b", null, r.version || t("round", r.no)), tag(t(`s_${r.status}`), tone(r.status)), h("span", { class: "muted grow" }, [!p.active && t("nx_latest"), t("round", r.no), dueText(r)].filter(Boolean).join("・")), !preparing && h("span", { class: "muted num" }, t("tested", testedOf(r.counts), todoOf(r.counts)))), !preparing && meter(r.counts), !preparing && go?.hash !== `#/r/${r.id}` && hinted(h("a", { class: "btn", href: `#/r/${r.id}` }, t(p.active ? "go_test" : "nx_result")), t(p.active ? "b_go_test" : "b_nx_result"))] : null);
};
const introKey = () => `intro:${who.me.id}`;
/** 第一次登入時說明這個角色要做什麼；按「知道了」就收起來，之後在「?」裡還看得到。 */
function intro() {
  const roles = ["lead", "tester"].filter((r) => who.projects.some((p) => p.role === r));
  const seen = localStorage.getItem(introKey());
  if (!roles.length || (seen && !helpOn)) return null;
  return h("section", { class: "card intro" }, h("h2", null, t("in_title", who.me.name)),
    roles.map((r) => [roles.length > 1 && h("h3", null, t("in_as", t(r))), h("ol", null, [1, 2, 3].map((n) => h("li", null, t(`in_${r}${n}`))))]),
    !seen && btn(t("in_ok"), () => void localStorage.setItem(introKey(), "1"), "primary"));
}
/** 輪到自己的排前面，再來是等別人的；專案多時，不用做什麼的收在最下面。 */
async function home() {
  const v = who;
  const rank = (p) => (p.next.mine ? 0 : DONE.includes(p.next.code) ? 2 : 1);
  const many = v.projects.length > 5;
  const list = v.projects.map((p) => ({ p, rank: rank(p) })).sort((a, b) => a.rank - b.rank);
  return [v, () => {
    for (const x of list) x.el = projectCard(x.p);
    const rest = many ? list.filter((x) => x.rank === 2) : [];
    const top = list.filter((x) => !rest.includes(x));
    const fold = rest.length > 0 && h("details", { class: "fold", open: opened.has("home"), ontoggle: (e) => {
      if (find.home) return; // 搜尋時自動打開的不算
      if (e.target.open) opened.add("home");
      else opened.delete("home");
    } }, h("summary", null, t("home_done", rest.length)), h("div", null, rest.map((x) => x.el)));
    const none = h("div", { class: "list empty" }, t("no_hit"));
    const sift = () => {
      const ok = matcher(many ? find.home : "");
      for (const x of list) x.el.hidden = !ok(x.p.name);
      if (fold) {
        fold.hidden = rest.every((x) => x.el.hidden);
        fold.open = ok.on || opened.has("home");
      }
      none.hidden = !list.length || list.some((x) => !x.el.hidden);
    };
    sift();
    frame(t("my_tests"), [], h("div", { class: "row" }, h("h1", { class: "grow" }, t("my_tests")), helpBtn()), intro(), help(list.map((x) => x.el)), v.unreachable && h("div", { class: "note row" }, h("span", { class: "grow" }, t("n_none")), h("a", { class: "btn small", href: "#/me" }, t("n_setup"))), v.projects.length === 0 && h("div", { class: "list empty" }, t("no_project")),
      many && searchBox("home", t("find_project"), sift), top.map((x) => x.el), none, fold);
  }];
}
async function projectPage(pid, tab = "rounds") {
  const v = await api(`/api/projects/${pid}`);
  const lead = v.role === "lead";
  const waiting = lead ? v.cases.filter((c) => c.status === "draft").length + v.changes.filter((c) => c.kind === "suggest" && !c.decision).length : 0;
  const open = v.defects.filter((d) => d.status !== "closed").length;
  const tabs = h("nav", { class: "tabs" }, [["rounds", t("rounds")], ["cases", t("cases") + (waiting ? `（${waiting}）` : "")], ["problems", t("problems") + (open ? `（${open}）` : "")]].map(([k, l]) => hinted(h("a", { class: `btn ${k === tab ? "on" : ""}`, href: `#/p/${pid}/${k}`, "aria-current": k === tab ? "page" : null }, l), t(`b_${k}`))));
  return [[v, tab, closedToo], () => {
    const body = tab === "cases" ? casesTab(v, lead) : tab === "problems" ? problemsTab(v, lead) : roundsTab(v, lead);
    // 案例與問題的按鈕跟著打開的那一個列。
    const base = v.rounds.find((r) => r.id === v.next.round?.id);
    const go = ["retest", "again"].includes(v.next.code) ? hbtn("make_retest", () => retestRound({ ...base, ai: base.source === "external" }, (a, b = {}) => api(`/api/rounds/${base.id}/${a}`, b)), "primary") : v.next.code === "first" ? hbtn("new_round", () => newRound(v), "primary") : nextLink(v.next, pid);
    frame(v.name, [["#/", t("my_tests")]], nextBar(v.next, go), h("div", { class: "row" }, h("h1", { class: "grow" }, v.name), helpBtn()), help(tabs, body), tabs, body);
  }];
}

function roundsTab(v, lead) {
  const create = lead && v.next.code !== "first" && !v.rounds.some((r) => ["preparing", "testing"].includes(r.status)) && hbtn("new_round", () => newRound(v), "primary");
  return [
    v.rounds.length === 0 && create,
    v.rounds.length === 0 && v.next.code !== "first" && h("div", { class: "list empty" }, t("nothing")),
    v.rounds.length > 0 && roundList(v, create),
  ];
}

/** 一輪一列。搜尋時直接藏起不符合的列，不重讀畫面，打字才不會中斷。 */
function roundList(v, create) {
  const gone = v.rounds.filter((r) => r.status === "cancelled").length;
  const rows = v.rounds.map((r) => {
    const c = r.counts;
    const el = h("a", { class: "line round", href: `#/r/${r.id}` }, h("b", null, r.version || t("round", r.no)), h("span", { class: "sum", title: r.summary }, r.summary),
      h("span", { class: "muted num" }, [t("round", r.no), date(r.opened_at ?? r.created_at), `${t("pass")} ${c.pass}`, c.fail > 0 && `${t("fail")} ${c.fail}`, r.status !== "cancelled" && c.pending > 0 && `${t("r_pending")} ${c.pending}`, dueText(r)].filter(Boolean).join("・")), tag(t(`s_${r.status}`), tone(r.status)));
    return { el, off: r.status === "cancelled", text: [r.version, r.summary, t("round", r.no), t(`s_${r.status}`)].join(" ") };
  });
  const none = h("div", { class: "empty" }, t("no_match"));
  // 搜尋時連已取消的一起找，才不會以為那一版不存在。
  const sift = () => {
    const ok = matcher(find[v.id]);
    for (const x of rows) x.el.hidden = ok.on ? !ok(x.text) : x.off && !closedToo;
    none.hidden = rows.some((x) => !x.el.hidden);
    none.textContent = t(ok.on ? "no_match" : "all_cancelled");
  };
  sift();
  return [
    h("div", { class: "row" }, searchBox(v.id, t("find_round"), sift),
      gone > 0 && btn(t("show_cancelled", gone), () => void (closedToo = !closedToo), closedToo ? "on" : ""), h("span", { class: "grow" }), create),
    h("div", { class: "list" }, rows.map((x) => x.el), none),
  ];
}

async function newRound(v) {
  const cases = v.cases.filter((c) => c.status === "active" && !c.every_round);
  let id;
  const r = await dialog(t("new_round"), [
    { key: "version", label: t("version"), hint: t("version_hint") + t("later") }, { key: "url", label: t("url"), type: "url", value: v.settings.url, hint: t("url_hint") }, { key: "summary", label: t("summary"), type: "area", ph: t("ph_summary") }, { key: "days", label: t("days"), type: "number", min: 1, max: 14, value: v.settings.days }, cases.length > 0 && { type: "head", label: t("pick_cases") },
    ...cases.map((c) => ({ key: `c:${c.id}`, label: `${cno(c)} ${c.title}`, type: "check" })),
  ], async (f) => {
    id = (await api(`/api/projects/${v.id}/rounds`, { version: f.version, url: f.url, summary: f.summary, days: f.days, case_ids: cases.filter((c) => f[`c:${c.id}`]).map((c) => c.id) })).id;
  }, { intro: h("p", { class: "muted" }, t("new_round_hint")), action: t("new_round") });
  if (r !== false) location.hash = `#/r/${id}`;
  return false;
}

function newCase(pid, lead, c) {
  return dialog(t(c ? "to_case" : "new_case"), [...contentFields(c), lead && { key: "every_round", label: t("every"), type: "check" }], (f) => api(`/api/projects/${pid}/cases`, { content: contentOf(f), every_round: !!f.every_round }).then(() => toast(t(lead ? "case_kept" : "case_draft"))), { intro: [h("p", { class: "muted" }, t(c ? "b_keep" : "b_new_case")), h("p", { class: "muted" }, t("case_use")), !lead && h("p", { class: "note" }, t("new_case_draft"))], action: t(c ? "to_case" : "save") });
}

function casesTab(v, lead) {
  const list = v.cases.filter((c) => c.status !== "disabled" || closedToo);
  const order = { draft: 0, active: 1, disabled: 2 };
  const refuse = (c, change) => () => dialog(t("refuse"), [{ key: "reason", label: t("reason"), type: "area", required: true }], (f) => api(`/api/cases/${c.id}/decide`, { accept: false, change, reason: f.reason }));
  const accept = (c, change) => () => api(`/api/cases/${c.id}/decide`, { accept: true, change });
  const top = h("div", { class: "row" }, hbtn("new_case", () => newCase(v.id, lead), "primary"), v.cases.some((c) => c.status === "disabled") && btn(t("show_off"), () => void (closedToo = !closedToo), closedToo ? "on" : ""));
  const asked = (c) => v.changes.filter((x) => x.case_id === c.id && x.kind === "suggest" && !x.decision);
  // 等負責人確認的排前面。
  list.sort((a, b) => !asked(a).length - !asked(b).length || order[a.status] - order[b.status] || a.no - b.no).sort((a, b) => (a.status !== "draft") - (b.status !== "draft"));
  const open = chosen === "-" ? null : (list.find((c) => c.id === chosen) ?? list[0]);
  const row = (c) => h("div", { class: `pick ${c === open ? "sel" : ""}` }, h("button", { type: "button", "data-k": c.id, "aria-current": c === open ? "true" : null, onclick: () => ((chosen = c === open && narrow.matches ? "-" : c.id), show()) },
    h("span", null, `${cno(c)} ${c.title}`, h("span", { class: "muted" }, [t(`c_${c.status}`), asked(c).length > 0 && t("has_suggest"), c.every_round && t("every")].filter(Boolean).join("・")))));
  const card = (c) => h("div", { class: "card" },
      h("div", { class: "row" }, h("h3", { class: "grow" }, `${cno(c)} ${c.title}`), c.every_round && tag(t("every")), tag(t(`c_${c.status}`), tone(c.status))),
      dl([t("precondition"), c.precondition], [t("steps"), c.steps], [t("expected"), c.expected]), h("p", { class: "muted" }, `${t("by_who", c.created_by)}　${t("version_n", c.version)}`),
      c.status === "draft" && (lead ? h("div", { class: "row note" }, h("span", { class: "grow" }, t("to_review")), hbtn("accept", accept(c), "pass"), hbtn("refuse", refuse(c))) : h("p", { class: "muted" }, t("waiting_lead"))),
      asked(c).map((x) => h("div", { class: "note" }, h("b", null, t("suggested", x.by_name)), dl([t("reason"), x.reason], [t("precondition"), x.content.precondition], [t("steps"), x.content.steps], [t("expected"), x.content.expected]), lead ? h("div", { class: "row" }, hbtn("accept", accept(c, x.id), "pass"), hbtn("refuse", refuse(c, x.id))) : h("p", { class: "muted" }, t("waiting_lead")))),
      h("div", { class: "row" }, lead
        ? hbtn("edit", () => dialog(t("edit"), [...contentFields(c), { key: "every_round", label: t("every"), type: "check", value: c.every_round }, { key: "status", label: t("c_status"), type: "select", value: c.status, options: ["draft", "active", "disabled"].map((s) => [s, t(`c_${s}`)]) }], (f) => api(`/api/cases/${c.id}/update`, { content: contentOf(f), every_round: f.every_round, status: f.status, version: c.version }), { action: t("save") }), "small", "case_edit")
        : hbtn("suggest", () => dialog(t("suggest"), [...contentFields(c), { key: "reason", label: t("edit_why"), type: "area" }], (f) => api(`/api/cases/${c.id}/suggest`, { content: contentOf(f), reason: f.reason })), "small")));
  const detail = open && card(open);
  detail?.classList.add("detail");
  return [top, list.length ? sideBySide(`c${v.id}`, list.map((c) => [row(c), [`${cno(c)} ${c.title}`, `${c.precondition}\n${c.steps}\n${c.expected}`], c === open]), detail) : h("div", { class: "list empty" }, t("no_cases"))];
}

function holdFields() {
  const only = { on_hold: ["wait_for", "next_check"], deferred: ["target_version"], wont_fix: [] };
  return [
    { key: "result", label: t("hold_kind"), type: "select", options: ["on_hold", "deferred", "wont_fix"].map((k) => [k, t(`x_${k}`)]), change: (v, b) => ["wait_for", "next_check", "target_version"].forEach((k) => b.querySelector(`[data-key=${k}]`) && (b.querySelector(`[data-key=${k}]`).hidden = !only[v].includes(k))) },
    { key: "reason", label: t("reason"), type: "area", required: true }, { key: "wait_for", label: t("wait_for"), opt: false }, { key: "next_check", label: t("next_check"), type: "date", opt: false }, { key: "target_version", label: t("target_version"), opt: false },
  ];
}

/** 待重測的問題現在等誰、下一步做什麼：[說明, 要去的輪次]。`inside` 是正在看的輪次，不用再連過去。 */
function retestStep(d, at, lead, inside) {
  if (d.status !== "retest" || d.auto_check || !at) return null;
  const go = (id) => (id && id !== inside ? id : null);
  const r = at.round;
  if (!r) return at.auto ? [t("rt_auto")] : [t(lead ? "rt_make" : "rt_wait"), lead && go(at.latest)];
  if (!at.defects.includes(d.id)) return [t("rt_later", r.no)];
  return [t(r.status === "testing" ? "rt_now" : lead ? "rt_start" : "rt_start_wait", r.no), go(r.id)];
}

/** 這一輪要重測的已修正問題：開始測試時帶入版本與異動摘要。 */
const fixedOf = (list) => [...new Map(list.filter((d) => d?.status === "retest" && !d.auto_check && d.fix?.result === "fixed").map((d) => [d.id, d])).values()];
const fixedVersion = (list) => [...new Set(fixedOf(list).map((d) => d.fix.version.trim()).filter(Boolean))].sort((a, b) => a.localeCompare(b, "en", { numeric: true })).at(-1) ?? "";
/** 異動摘要：修好的，以及沒有改程式、只要再確認的。 */
const fixedSummary = (list) => {
  const same = list.filter((d) => d?.status === "retest" && !d.auto_check && ["not_a_bug", "cannot_reproduce"].includes(d.fix?.result));
  const line = (key) => (d) => t(key, `${dno(d)} ${d.title}`);
  return [...fixedOf(list).map(line("fixed_line")), ...new Map(same.map((d) => [d.id, line("same_line")(d)])).values()].slice(0, 20).join("\n");
};

const fixInfo = (f) => dl([t("fix_says"), `${t(`x_${f.result}`)}：${f.reason}`], [t("fixed_in"), f.version || (f.source && f.result === "fixed" ? t("no_version") : "")], [t("impact"), f.impact]);

function problem(d, lead, inRound, at, inside) {
  const act = (a, b = {}) => api(`/api/defects/${d.id}/${a}`, b);
  const why = (title, a, label = t("reason"), extra = {}) => () => dialog(title, [{ key: "reason", label, type: "area", required: true }], (f) => act(a, { ...extra, reason: f.reason }));
  const step = retestStep(d, at, lead, inside);
  const key = `d${d.id}`;
  const box = h("details", { open: opened.has(key), ontoggle: async (e) => {
    if (!e.target.open) return void opened.delete(key);
    opened.add(key);
    if (e.target.children.length < 2) e.target.append(historyList(await api(`/api/defects/${d.id}`).catch(() => [])));
  } }, h("summary", null, t("history")));
  return h("div", { class: "card" },
    h("div", { class: "row" }, h("h3", { class: "grow" }, `${dno(d)} ${d.title}`), d.due && tag(t("due"), "bad"), tag(t(`d_${d.status}`) + (d.resolution ? `・${t(`x_${d.resolution}`)}` : ""), tone(d.status))),
    dl([t("steps"), d.steps], [t("expected"), d.expected], [t("actual"), d.actual]), shotsOf(d.files, false), h("p", { class: "muted" }, `${t("reported", d.reported_by)}　${date(d.created_at)}`, d.previous_id && `　${t("previous")}`),
    !d.submitted && h("p", { class: "muted" }, t("not_sent")), d.auto_check && d.status !== "closed" && h("p", { class: "muted" }, t("auto_check")), d.fix && fixInfo(d.fix),
    step && h("p", { class: `note ${lead && !at.round && !at.auto ? "" : "info"}` }, h("b", null, t("next")), step[0], step[1] && [" ", h("a", { href: `#/r/${step[1]}` }, t("nx_go"))]),
    ["on_hold", "deferred", "wont_fix"].includes(d.status) && dl([t("reason"), d.reason], [t("wait_for"), d.wait_for], [t("next_check"), d.next_check], [t("target_version"), d.target_version]),
    lead && d.reminder && h("p", { class: "note" }, t(`cu_${d.reminder.code}`, d.reminder.status)),
    d.proposal && h("div", { class: "note" }, h("b", null, `${t("proposes")}：${t(`x_${d.proposal.result}`)}`), dl([t("reason"), d.proposal.reason], [t("wait_for"), d.proposal.wait_for], [t("next_check"), d.proposal.next_check], [t("target_version"), d.proposal.target_version]), lead ? [h("p", { class: "muted" }, t("hold_block")), h("div", { class: "row" }, hbtn("agree", () => act("decide", { accept: true }), "pass", "hold_yes"), hbtn("disagree", why(t("disagree"), "decide"), "", "hold_no"))] : h("p", { class: "muted" }, t("waiting_lead"))),
    lead && h("div", { class: "row" },
      inRound && !d.item_id && d.status === "open" && hbtn("dismiss", why(t("dismiss"), "dismiss"), "small"),
      !inRound && d.submitted && ["open", "fixing", "on_hold", "deferred", "wont_fix"].includes(d.status) && hbtn("hold", () => dialog(t("hold"), holdFields(), (f) => act("hold", { hold: f }), { intro: h("p", { class: "muted" }, t("hold_block")) }), "small"),
      ["on_hold", "deferred", "wont_fix"].includes(d.status) && hbtn("resume", why(t("resume"), "resume", t("resume_why")), "small"),
      d.status === "closed" && !d.case_id && d.resolution !== "dismissed" && hbtn("to_case", () => act("to-case").then(() => toast(t("case_to_check"))), "small")),
    !inRound && box);
}

/** 一輪裡的問題只占一行，點開才看內容，測試項目才不會被擠到下面。 */
function problemLine(d, lead, inRound, at, inside) {
  const key = `p${d.id}`;
  const card = problem(d, lead, inRound, at, inside);
  const step = retestStep(d, at, lead, inside);
  card.firstChild.remove();
  return h("details", { class: "issue", open: opened.has(key), ontoggle: (e) => (e.target.open ? opened.add(key) : opened.delete(key)) },
    h("summary", null, h("b", { class: "grow" }, `${dno(d)} ${d.title}`), h("span", { class: step ? "muted step" : "muted" }, step ? step[0] : t("reported", d.reported_by)), d.due && tag(t("due"), "bad"), tag(t(`d_${d.status}`) + (d.resolution ? `・${t(`x_${d.resolution}`)}` : ""), tone(d.status))), card);
}

const PARKED = ["on_hold", "deferred", "wont_fix"];
const DSTATE = { open: ["fail", "✕"], fixing: ["fail", "✕"], retest: ["blocked", "↻"], closed: ["pass", "✓"] };
/** 左邊清單、右邊一個問題；窄畫面在清單裡展開。 */
function problemsTab(v, lead) {
  if (!v.defects.length) return h("div", { class: "list empty" }, t("no_problems"));
  const views = { now: (d) => d.status !== "closed", fix: (d) => ["open", "fixing"].includes(d.status), retest: (d) => d.status === "retest", parked: (d) => PARKED.includes(d.status), closed: (d) => d.status === "closed" };
  const now = filter || "now";
  const n = (k) => v.defects.filter(views[k]).length;
  const tabs = h("nav", { class: "row", "aria-label": t("p_filter") }, [["now", "p_now"], ["fix", "d_open"], ["retest", "d_retest"], ["parked", "p_parked"], ["closed", "d_closed"]].filter(([k]) => k === "now" || k === now || n(k)).map(([k, l]) => btn(`${t(l)}（${n(k)}）`, () => void ((filter = k), (chosen = "")), `small ${k === now ? "on" : ""}`)));
  // 等人決定、該檢查的排前面。
  const urgent = (d) => (d.proposal || d.due || (lead && d.reminder) ? 0 : 1);
  const list = v.defects.filter(views[now]).sort((a, b) => urgent(a) - urgent(b));
  const open = chosen === "-" ? null : (list.find((d) => d.id === chosen) ?? list[0]);
  const row = (d) => {
    const [cls, mark] = DSTATE[d.status] ?? ["known", "–"];
    return h("div", { class: `pick ${d === open ? "sel" : ""}` }, h("button", { type: "button", "data-k": d.id, "aria-current": d === open ? "true" : null, onclick: () => ((chosen = d === open && narrow.matches ? "-" : d.id), show()) },
      h("span", { class: `dot ${cls}`, "aria-hidden": "true" }, mark), h("span", null, `${dno(d)} ${d.title}`, h("span", { class: "muted" }, [t(`d_${d.status}`), d.proposal && t("proposes"), d.due && t("due"), lead && d.reminder && t("cu_tag"), t("reported", d.reported_by)].filter(Boolean).join("・")))));
  };
  const detail = open && problem(open, lead, false, v.retest);
  detail?.classList.add("detail");
  return [tabs, list.length === 0 ? h("div", { class: "list empty" }, t(now === "now" ? "no_open" : "empty_filter")) : sideBySide(`d${v.id}`, list.map((d) => [row(d), [[dno(d), d.title, d.reported_by].join(" "), `${d.steps}\n${d.actual}`], d === open]), detail)];
}

// ---- 一輪測試 ----
async function roundPage(id) {
  const v = await api(`/api/rounds/${id}`);
  here = v.round.project_id;
  return [[v, filter, [...picked], chosen], () => drawRound(v, who.me)];
}

function drawRound(v, me) {
  const { round: r, lead } = v;
  const act = (a, b = {}) => api(`/api/rounds/${r.id}/${a}`, b);
  const testing = r.status === "testing";
  const preparing = r.status === "preparing";
  const ended = !testing && !preparing;
  for (const id of picked) if (!r.items.some((i) => i.id === id)) picked.delete(id);
  // 「下一步」說的是這一輪時，按鈕直接放在上面那一條，頁首就不重複放。
  const nx = v.next, here = nx.round?.id === r.id;
  // 那一項可能早就打開了：捲過去再亮一下，才看得出按了有反應。
  const look = (f, pick) => btn(t("go_item"), async () => {
    filter = led = f;
    chosen = r.items.find(pick)?.id ?? "";
    await show();
    app.querySelector(".work")?.scrollIntoView({ block: "start" });
    const el = app.querySelector(".work .detail");
    el?.classList.add("flash");
    setTimeout(() => el?.classList.remove("flash"), 1500);
    return false;
  }, "primary");
  const addItem = (cls) => hbtn("add_item", () => dialog(t("add_item"), contentFields(), (f) => act("items", { items: [contentOf(f)] })), cls);
  const addCases = (cls) => hbtn("add_cases", async () => {
    const cases = (await api(`/api/projects/${r.project_id}`)).cases.filter((c) => c.status === "active" && !r.items.some((i) => i.case_id === c.id));
    if (!cases.length) return toast(t("no_cases"));
    return dialog(t("add_cases"), cases.map((c) => ({ key: c.id, label: `${cno(c)} ${c.title}`, type: "check" })), (f) => act("items", { case_ids: cases.filter((c) => f[c.id]).map((c) => c.id) }));
  }, cls);
  const waitsFor = (who) => (i) => i.result === "pending" && !i.skip_by && (i.assignee_id ?? null) === who;
  const fill = () => [addItem("primary"), addCases()];
  const DO = {
    fill, fill_main: fill,
    start: () => hbtn("start", () => startRound(r, act), "primary"), start_same: () => hbtn("start_same", () => startRound(r, act), "primary"),
    submit: () => hbtn("submit", () => submitRound(r, act), "primary"),
    done: () => hbtn("i_am_done", isDone, "primary"),
    retest: () => hbtn("make_retest", () => retestRound(r, act), "primary"),
    again: () => hbtn("make_retest", () => retestRound(r, act), "primary"),
    test: () => look("mine", waitsFor(me.id)), free: () => look("free", waitsFor(null)), assign: () => look("free", waitsFor(null)),
    skips: () => look("skip", (i) => i.skip_by && !i.skip_ok_by), blocked: () => look("bad", (i) => i.result === "blocked"),
  };
  const nextGo = () => (here && DO[nx.code] ? DO[nx.code]() : nextLink(nx, r.project_id));
  const isDone = () => act("done").then(() => toast(t("done_ok")));
  const own = r.items.filter((i) => i.assignee_id === me.id);
  const n = r.counts;
  const count = (k, x) => h("span", null, `${t(k)} `, h("b", { class: "num" }, String(x)));
  const bar = h("div", { class: "count" }, meter(n), h("div", { class: "legend" }, count("pass", n.pass), count("fail", n.fail), n.blocked > 0 && count("blocked", n.blocked), count("r_pending", n.pending), n.known > 0 && count("d_open", n.known), n.ai > 0 && count("ai_count", n.ai)));

  const views = { mine: (i) => i.assignee_id === me.id, free: (i) => !i.assignee_id && i.result === "pending", left: (i) => i.result === "pending", bad: (i) => ["fail", "blocked"].includes(i.result), todo: (i) => i.result !== "ai_accepted", ai: (i) => i.result === "ai_accepted", skip: (i) => i.result === "pending" && !!i.skip_by, all: () => true };
  if (!testing) landing = "";
  if (led) {
    if (filter !== led) led = "";
    else if (!r.items.some(views[led])) filter = led = "";
  }
  const first = (lead || ended || preparing || !r.items.some((i) => views.mine(i) && i.result === "pending") ? (r.ai ? "todo" : "all") : "mine");
  if (testing) landing ||= first;
  const now = filter || landing || first;
  const list = r.items.filter(views[now]);
  const textOf = (i) => [[i.title, i.assignee, i.defect && dno(i.defect)].filter(Boolean).join(" "), `${i.steps}\n${i.expected}`];
  /** 搜尋中只對看得到的動作，不會分派到畫面上沒有的項目。 */
  const shown = () => list.filter((i) => list.length <= MANY || matcher(find[`r${r.id}`])(...textOf(i)));
  // 結束後先看有問題的；測試中不換順序，項目才不會跳來跳去。
  const rank = { fail: 0, blocked: 1, pending: 2 };
  if (ended) list.sort((a, b) => (rank[a.result] ?? 3) - (rank[b.result] ?? 3));
  const choices = [testing && ["mine", "f_mine"], testing && ["free", "f_free"], testing && ["left", "f_left"], (r.items.some(views.bad) || filter === "bad") && ["bad", "f_bad"], testing && lead && r.items.some(views.skip) && ["skip", "f_skip"], r.ai && ["todo", "f_todo"], r.ai && ["ai", "f_ai"], ["all", "f_all"]].filter(Boolean);
  const tabs = choices.length > 1 && h("nav", { class: "tabs" }, choices.map(([k, l]) => btn(`${t(l)}（${r.items.filter(views[k]).length}）`, () => void (filter = k), k === now ? "on" : "", t(`b_${l}`))));

  // 一次只看一項：先看還沒測的。
  const open = chosen === "-" ? null : (list.find((i) => i.id === chosen) ?? (ended ? undefined : list.find((i) => i.result === "pending")) ?? list[0]);
  /** 判定後接著看下一個還沒測的；都測完就留在這一項。每次都說一聲，才知道有記錄到。 */
  const next = (i, result) => {
    const rest = [...list.slice(list.indexOf(i) + 1), ...list].filter((x) => x !== i && x.result === "pending" && (!x.assignee_id || x.assignee_id === me.id));
    // 搜尋中先測找到的；都測完了就清掉搜尋，接著的那一項才看得到。
    const found = shown();
    const then = rest.find((x) => found.includes(x)) ?? rest[0];
    if (then && !found.includes(then)) delete find[`r${r.id}`];
    chosen = (then ?? i).id;
    const to = list.find((x) => x.id === chosen);
    toast(`${t("judged", i.title, t(result))}${to && to !== i ? t("judged_next", to.title) : t("judged_last")}`);
    requestAnimationFrame(() => setTimeout(() => app.querySelector(".pick.sel")?.scrollIntoView({ block: "nearest" }), 50));
  };
  const detail = open && item(open, v, me, (result) => next(open, result), !["test", "free", "assign"].includes(nx.code) && [nextText(nx), nx.mine && [" ", nextGo()]]);
  const work = list.length === 0 ? h("div", { class: "list empty" }, t(r.items.length ? "empty_filter" : "empty_round")) : sideBySide(`r${r.id}`, list.map((i) => [pickRow(i, i === open, lead && testing, r), textOf(i), i === open]), detail);

  // 打開的那一項有「打開測試網站」這一步時，上面就不重複放。
  const headRow = h("div", { class: "row" }, h("h1", null, `${v.project} ${r.version}`), tag(t(`s_${r.status}`), tone(r.status)), h("span", { class: "muted due" }, [t("round", r.no), dueText(r)].filter(Boolean).join("・")), ended && reports(r),
    r.url && !ended && !(open && canJudge(open, r, me)) && siteLink(r),
    testing && !["done", "submit"].includes(nx.code) && own.length > 0 && own.every((i) => i.result !== "pending" || i.skip_by) && !r.done.includes(me.id) && hbtn("i_am_done", isDone),
    menu(
      testing && [addItem(), lead && addCases()],
      testing && lead && nx.code !== "submit" && hbtn("submit", () => submitRound(r, act)),
      ended && lead && !["cancelled", "passed"].includes(r.status) && !v.retest.round && v.retest.latest === r.id && !["retest", "again"].includes(nx.code) && hbtn("make_retest", () => retestRound(r, act)),
      lead && !ended && hbtn("extend", () => dialog(t("extend"), [{ key: "days", label: t("extend_days"), type: "number", min: 1, max: 14, value: 1, required: true }, { key: "reason", label: t("reason"), type: "area", required: true }], (f) => act("extend", f))),
      lead && !ended && hbtn("cancel_round", () => dialog(t("cancel_round"), [{ key: "reason", label: t("reason"), type: "area", required: true }], (f) => act("cancel", f), { intro: r.counts.fail > 0 && h("p", { class: "note" }, t("cancel_hint")), cls: "fail", action: t("cancel_round") }))),
    helpBtn());
  const long = r.summary.length > 60 || r.summary.includes("\n");
  const about = `a${r.id}`;
  const head = [
    long && h("details", { class: "about", open: opened.has(about), ontoggle: (e) => (e.target.open ? opened.add(about) : opened.delete(about)) }, h("summary", null, `${t("summary")}：${r.summary.split("\n")[0]}`), h("p", { class: "pre" }, r.summary)),
    dl(!long && [t("summary"), r.summary], r.reason && [t(r.status === "released" ? "released_by" : "reason"), r.reason], lead && preparing && [t("account"), v.account_note], lead && preparing && [t("update_how"), v.update_note]),
  ];
  const extra = testing && hbtn("extra", () => {
    let made;
    return dialog(t("extra"), [...contentFields().slice(0, 2), { key: "actual", label: t("actual"), type: "area", required: true, ph: t("ph_actual") }, { key: "title", label: t("title"), ph: t("ph_title") }, { key: "files", label: t("shots"), type: "files" }], async (f) => {
      made ??= (await act("defects", { content: { title: f.title, steps: f.steps, expected: f.expected }, actual: f.actual })).id;
      await upload("defect", made, f.files);
    });
  }, "small");
  const filling = ["fill", "fill_main"].includes(nx.code);
  const tools = h("div", { class: "tabrow" }, tabs,
    testing && lead && hbtn("sel_all", () => void shown().forEach((i) => i.result === "pending" && picked.add(i.id)), "small quiet"), testing && lead && picked.size > 0 && hbtn("sel_none", () => void picked.clear(), "small quiet"),
    extra, preparing && lead && !filling && [addItem("small"), addCases("small")]);

  const waiting = preparing && !lead; // 還沒開始，測試人員沒有東西可以看
  const extras = r.defects.filter((d) => ended || !d.item_id).map((d) => problemLine(d, lead, testing, v.retest, r.id));
  frame(`${v.project} ${r.version}`, [["#/", t("my_tests")], [`#/p/${r.project_id}`, v.project]], nextBar(nx, nextGo()), headRow, help(headRow, tools, detail, extras), head, !preparing && bar,
    !waiting && [
      r.ai && aiCard(r, lead), testing && lead && people(r, v.unreachable), extras.length > 0 && [h("h2", null, t("found")), h("div", { class: "list" }, extras)],
      tools.children.length > 0 && tools, work,
    ],
    testing && lead && picked.size > 0 && h("div", { class: "bar" }, h("span", { class: "grow" }, t("selected", picked.size)), hbtn("assign", () => dialog(t("assign"), [{ key: "to", label: t("assign_to"), type: "select", options: [...r.crew.map((c) => [c.id, c.name + (v.unreachable.includes(c.id) ? t("cannot_reach") : "")]), ["", t("unassign")]] }, { key: "reason", label: t("reassign_why"), type: "area" }], (f) => act("assign", { item_ids: [...picked], to: f.to || null, reason: f.reason }).then(() => (toast(t("assigned", picked.size)), picked.clear()))), "primary")));
}

/** AI 測試報告：給不熟系統的人看，不放程式用語。內容一律當純文字。 */
function aiCard(r, lead) {
  const a = r.ai;
  const n = (f) => r.items.filter(f).length;
  const people = (i) => !["ai_accepted", "known"].includes(i.result);
  const key = `ai${r.id}`;
  return h("details", { class: "fold", open: opened.has(key), ontoggle: (e) => (e.target.open ? opened.add(key) : opened.delete(key)) },
    h("summary", null, h("b", null, t("ai_report")), `　${t("ai_need", n(people), n((i) => people(i) && i.level === "must"), n((i) => people(i) && i.level === "suggest"), r.counts.ai)}`),
    h("div", null, a.confirmed_by ? h("p", { class: "muted" }, t("ai_confirmed", a.confirmed_by)) : h("p", { class: "note" }, t("ai_unconfirmed")),
      dl([t("ai_intro"), a.intro], a.auto.any && [t("ai_auto"), t("ai_auto_n", a.auto.passed, a.auto.failed, a.auto.skipped)], [t("ai_untested"), a.untested.map((u) => `${u.title}：${u.reason}`).join("\n")]),
      lead && hbtn("edit_intro", () => dialog(t("ai_intro"), [{ key: "intro", label: t("ai_intro"), type: "area", value: a.intro, opt: false }], (f) => api(`/api/projects/${r.project_id}/intro`, { intro: f.intro }), { action: t("save") }), "small")));
}

function startRound(r, act) {
  const warn = h("p", { class: "note" });
  const fixed = r.items.filter((i) => i.result === "pending").map((i) => i.defect);
  // 工程師回報時填過版本，負責人只要確認；外部流程送來的版本不能改。
  const filled = !r.version && !r.ai ? fixedVersion(fixed) : "";
  // 沒有改程式就還是上一輪那一版；判斷不出來時只提示上一輪是哪一版。
  const b = r.base, same = !r.version && !r.ai && !filled && !!b?.same;
  const version = r.version || filled || (same ? b.version : "");
  const hint = r.ai ? t("version_fixed") : filled ? t("version_filled") : same ? t("version_same", b.no) : b ? t("version_last", b.no, b.version) : t("version_hint");
  const go = t(same ? "start_same" : "start");
  const compare = (version) => {
    const other = r.items.filter((i) => i.result === "pending" && i.defect?.fix?.version && i.defect.fix.version !== version.trim()).map((i) => `${dno(i.defect)}（${i.defect.fix.version}）`);
    warn.textContent = t("version_diff", other.join("、"));
    warn.hidden = !version.trim() || other.length === 0;
  };
  compare(version);
  const unknown = fixedOf(fixed).filter((d) => !d.fix.version.trim()).map(dno);
  return dialog(go, [{ key: "version", label: t("version"), required: true, value: version, hint, readonly: !!r.ai, input: compare }, { key: "url", label: t("url"), type: "url", required: true, value: r.url }, { key: "summary", label: t("summary"), type: "area", value: r.summary || fixedSummary(fixed), ph: t("ph_summary") }], (f) => act("open", f).then(() => toast(t("started"))), { intro: [h("p", { class: "note" }, t(same ? "same_note" : "start_note")), unknown.length > 0 && h("p", { class: "note" }, t("no_versions", unknown.join("、"))), warn], action: go });
}

function submitRound(r, act) {
  const n = r.counts;
  const others = r.defects.filter((d) => !d.item_id && d.status === "open").length;
  const bad = n.fail + others;
  // 沒有不通過時要全部測完才能送出：直接帶到還沒測的項目。
  if (!bad && n.pending > 0) {
    filter = "left";
    return toast(t("submit_left", n.pending));
  }
  if (!bad && n.blocked > 0) return toast(t("submit_blocked", n.blocked));
  const intro = [dl([t("pass"), String(n.pass)], [t("fail"), String(n.fail)], [t("extra_n"), others && String(others)], [t("ai_count"), n.ai > 0 && String(n.ai)], [t("blocked"), String(n.blocked)], [t("r_pending"), String(n.pending)], [t("d_open"), String(n.known)]), h("p", { class: `note ${bad ? "bad" : r.unresolved ? "" : "ok"}` }, t(bad ? "submit_fail" : r.unresolved ? "submit_known" : "submit_pass")), n.ai > 0 && h("p", { class: "note" }, t("ai_count_note")), h("p", { class: "muted" }, t("submit_note"))];
  return dialog(t("submit"), [], () => act("submit", { rev: r.rev }).then((x) => toast(t(`sent_${x.conclusion}`))), { intro, action: t("submit") });
}

async function retestRound(r, act) {
  const all = (await api(`/api/projects/${r.project_id}`)).defects;
  const open = all.filter((d) => ["open", "fixing"].includes(d.status)).length;
  let id;
  const x = await dialog(t("make_retest"), [{ key: "summary", label: t("summary"), type: "area", value: fixedSummary(all) }], async (f) => void (id = (await act("retest-round", f)).id), { intro: [h("p", { class: "muted" }, t("make_retest_hint")), r.ai && h("p", { class: "note" }, t("retest_same")), open > 0 && h("p", { class: "note" }, t("not_fixed", open))], action: t("make_retest") });
  if (x !== false) location.hash = `#/r/${id}`;
  return false;
}

function reports(r) {
  const get = (f) => async () => {
    toast(t("report_wait"));
    const res = await fetch(`/api/rounds/${r.id}/report?format=${f}&lang=${zh ? "zh" : "en"}`);
    if (!res.ok) throw new Error((await res.json().catch(() => ({}))).error ?? `HTTP ${res.status}`);
    const name = decodeURIComponent(/filename\*=UTF-8''([^;]+)/.exec(res.headers.get("content-disposition") ?? "")?.[1] ?? `report.${f}`);
    const url = URL.createObjectURL(await res.blob());
    h("a", { href: url, download: name }).click();
    setTimeout(() => URL.revokeObjectURL(url), 60000);
    document.querySelector(".toast")?.remove();
  };
  return r.status !== "cancelled" && h("div", { class: "row" }, h("span", { class: "muted" }, t("report")), ["pdf", "html", "json", "zip"].map((f) => btn(f.toUpperCase(), get(f), "small", t(`b_${f}`))));
}

function people(r, unreachable) {
  const rows = r.crew.map((c) => ({ c, mine: r.items.filter((i) => i.assignee_id === c.id) })).filter((x) => x.mine.length);
  const count = (l, k) => l.filter((i) => i.result === k).length;
  const key = `w${r.id}`;
  return rows.length > 0 && h("details", { class: "fold", open: opened.has(key), ontoggle: (e) => (e.target.open ? opened.add(key) : opened.delete(key)) }, h("summary", null, h("b", null, t("progress")), `　${rows.map(({ c, mine }) => `${c.name} ${mine.length - count(mine, "pending")}/${mine.length}`).join("・")}`), h("div", null, h("table", null, h("tr", null, [t("person"), t("left"), t("pass"), t("fail"), t("blocked"), ""].map((x) => h("th", null, x))), rows.map(({ c, mine }) => h("tr", null, h("td", null, c.name, unreachable.includes(c.id) && h("span", { class: "muted" }, t("cannot_reach"))), ["pending", "pass", "fail", "blocked"].map((k) => h("td", null, String(count(mine, k)))), h("td", null, r.done.includes(c.id) ? tag(t("finished"), "ok") : ""))))));
}

const DOT = { pending: "", pass: "✓", fail: "✕", blocked: "!", known: "–", ai_accepted: "AI" };
/** 清單上的一列。 */
function pickRow(i, on, canPick, r) {
  const sub = [i.result === "pending" && r.ai && i.level !== "optional" && t(`l_${i.level}`), i.result === "known" && t("r_known"), i.carried && t("carried"), i.skip_by && !i.skip_ok_by && t("waiting_lead"), i.assignee].filter(Boolean).join("・");
  return h("div", { class: `pick ${on ? "sel" : ""}` },
    canPick && !["known", "ai_accepted"].includes(i.result) && h("input", { type: "checkbox", "aria-label": i.title, checked: picked.has(i.id), onchange: (e) => (e.target.checked ? picked.add(i.id) : picked.delete(i.id), show()) }),
    h("button", { type: "button", "data-k": i.id, "aria-current": on ? "true" : null, onclick: () => ((chosen = on && narrow.matches ? "-" : i.id), show()) },
      h("span", { class: `dot ${i.result}`, role: "img", "aria-label": t(`r_${i.result}`) }, DOT[i.result] ?? ""), h("span", null, i.title, sub && h("span", { class: "muted" }, sub))));
}

/** 這個人現在能不能判定這一項；沒有人負責的，判定了就算他的。 */
const canJudge = (i, r, me) => r.status === "testing" && !["known", "ai_accepted"].includes(i.result) && (!i.assignee_id || i.assignee_id === me.id);
const siteLink = (r) => hinted(h("a", { class: "btn", href: r.url, target: "_blank", rel: "noopener noreferrer" }, `${t("open_site")} ↗`), t("b_open_site"));
/** 怎麼測這一項：打開網站、照著操作、比對。 */
const stepsOf = (i, r, account) => h("ol", { class: "steps" },
  h("li", null, h("b", null, t("st_open")), h("div", { class: "row" }, siteLink(r), h("span", { class: "muted" }, t("st_open_note"))), account && h("p", { class: "muted pre" }, `${t("account")}：${account}`)),
  h("li", null, h("b", null, t("st_do")), i.precondition && h("p", { class: "pre" }, h("span", { class: "muted" }, `${t("precondition")}：`), i.precondition), h("p", { class: "pre" }, i.steps)),
  h("li", null, h("b", null, t("st_see")), h("p", { class: "pre expect" }, i.expected), h("p", { class: "muted" }, t("st_judge"))));

/** 一項的內容與判定。`next`：判定後看下一項。 */
function item(i, v, me, next, then) {
  const { round: r, lead } = v;
  const act = (a, b = {}) => api(`/api/items/${i.id}/${a}`, { rev: i.rev, ...b });
  const testing = r.status === "testing";
  const mine = i.assignee_id === me.id;
  const byAi = i.result === "ai_accepted";
  const can = canJudge(i, r, me);
  const judge = (result, label) => () => {
    let saved = false; // 截圖傳失敗再按一次時，不用重新判定
    return dialog(t(result), [{ key: "actual", label, type: "area", required: true, value: i.result === result ? i.actual : "", ph: t(result === "fail" ? "ph_actual" : "ph_blocked") }, { key: "files", label: t("shots"), type: "files" }], async (f) => {
      if (!saved) await act("judge", { result, actual: f.actual });
      saved = true;
      await upload("item", i.id, f.files);
      next(result);
    }, { intro: [h("p", { class: "muted" }, t(`b_${result}`)), result === "fail" && dl([t("expected"), i.expected])], action: t("save") });
  };
  // 上次說沒辦法測：先確認原因排除了，才不會把沒測到的記成通過。
  const s = i.stuck;
  const said = s && h("p", { class: "pre" }, h("b", null, t("stuck_by", s.no, s.by)), s.reason);
  const passed = () => act("judge", { result: "pass" }).then(() => next("pass"));
  const pass = () => (s ? dialog(t("stuck_title"), [], passed, { intro: [h("div", { class: "note" }, said), h("p", null, t("stuck_ask")), dl([t("expected"), i.expected])], action: t("stuck_ok") }) : passed());
  const d = i.defect;
  const key = `i${i.id}`;
  const decided = i.result !== "pending" && !i.carried;
  const edit = hbtn("edit", () => dialog(t("edit"), [...contentFields(i), { key: "reason", label: t("edit_why"), type: "area", required: testing }], (f) => act("edit", { content: contentOf(f), reason: f.reason })), "small");
  return h("section", { class: "card detail", "aria-label": i.title },
    h("div", { class: "stack" }, h("div", { class: "row" }, tag(t(`r_${i.result}`), ["pending", "ai_accepted"].includes(i.result) ? "plain" : tone(i.result)), r.ai && i.result === "pending" && i.level !== "optional" && tag(t(`l_${i.level}`), i.level === "must" ? "warn" : ""), i.added_late && tag(t("late"), "plain"),
      h("span", { class: "muted" }, i.judged_by && !i.carried ? `${t("by_x", i.judged_by)}　${date(i.judged_at)}` : !testing || i.result === "known" || byAi ? "" : mine ? t("for_you") : i.assignee ? t("for_x", i.assignee) : t("nobody"))), h("h2", null, i.title)),
    i.code && !byAi && h("p", { class: "muted pre" }, [t(`c_${i.code}`), i.why].filter(Boolean).join(" ")),
    i.carried && h("p", { class: "muted" }, t("carried")),
    can ? stepsOf(i, r, v.account_note) : [dl([t("precondition"), i.precondition], [t("steps"), i.steps]), Object.assign(dl([t("expected"), i.expected]), { className: "expect" })], dl(i.actual && [t(i.result === "blocked" ? "why_blocked" : "actual"), i.actual]),
    i.ai && h("div", { class: "note info" }, h("b", null, `${t("ai_result")}：${t(`a_${i.ai.status}`)}`), dl([t("ai_saw"), i.ai.actual], [t("reason"), i.ai.reason], [t("ai_covers"), (i.ai.covers ?? []).join("、")]), shotsOf(i.ai_files, false)),
    i.skip_by && h("div", { class: "note" }, h("p", { class: "pre" }, `${t("skip_ask", i.skip_by)}：${i.skip_reason}`), i.skip_ok_by && i.skip_ok_by !== i.skip_by && h("p", { class: "muted" }, t("skip_agreed", i.skip_ok_by)),
      !i.skip_ok_by && (lead ? h("div", { class: "row" }, hbtn("agree", () => act("skip-decide", { accept: true }), "pass", "skip_yes"), hbtn("disagree", () => dialog(t("disagree"), [{ key: "reason", label: t("refuse_why"), type: "area", required: true }], (f) => act("skip-decide", { accept: false, reason: f.reason })), "", "skip_no")) : h("p", { class: "muted" }, t("waiting_lead")))),
    s && can && i.result !== "blocked" && h("div", { class: "note" }, said),
    d && !["closed"].includes(d.status) && r.status !== "failed" && h("div", { class: "note info" }, h("b", null, t("prev_problem", dno(d))), h("p", { class: "pre" }, d.actual), i.result === "known" ? dl([t("c_status"), ["open", "fixing"].includes(d.status) ? t("known_wait") : t(`d_${d.status}`)], [t("reason"), d.reason]) : d.fix && fixInfo(d.fix)),
    shotsOf(i.files, testing && mine),
    can && h("div", { class: `row judge ${decided ? "decided" : ""}` }, Object.assign(hbtn("pass", pass, `pass ${i.result === "pass" && !i.carried ? "on" : ""}`), { disabled: i.result === "pass" && !i.carried }), hbtn("fail", judge("fail", t("actual")), `fail ${i.result === "fail" ? "on" : ""}`), hbtn("blocked", judge("blocked", t("why_blocked")), `blocked ${i.result === "blocked" ? "on" : ""}`)),
    can && decided && h("p", { class: "note ok" }, h("b", null, t("judged_as", t(i.result))), t("judged_change"), then && [h("br"), h("b", null, t("next")), then]),
    h("div", { class: "row" },
      testing && byAi && hbtn("add_back", () => act("claim"), "small"),
      (can || (lead && ["testing", "preparing"].includes(r.status))) && i.level !== "must" && i.result === "pending" && !i.skip_by && hbtn("skip", () => dialog(t("skip"), [{ key: "reason", label: t("skip_why"), type: "area", required: true }], (f) => act("skip", { reason: f.reason }), { intro: [h("p", { class: "muted" }, t("skip_hint")), !lead && h("p", { class: "note" }, t("skip_hint_tester"))] }), "small"),
      can && mine && i.result !== "pending" && hbtn("undo", () => act("judge", { result: "pending" }).then(() => toast(t("cleared"))), "small"),
      lead && ["testing", "preparing"].includes(r.status) && i.carried && hbtn("need_retest", () => act("retest"), "small"),
      lead && r.status === "preparing" && [edit, !i.defect_id && !i.code && !i.ai && hbtn("remove", () => act("remove"), "small")],
      testing && menu(
        can && !i.assignee_id && i.result === "pending" && hbtn("claim", () => act("claim")),
        lead && !mine && !i.carried && !["pending", "known", "ai_accepted"].includes(i.result) && hbtn("ask_retest", () => dialog(t("ask_retest"), [{ key: "reason", label: t("reason"), type: "area", required: true }], (f) => act("retest", f))),
        lead && edit,
        !i.case_id && i.result !== "known" && hbtn("to_case", () => newCase(r.project_id, lead, i), "", "keep"))),
    i.history.length > 1 && h("details", { open: opened.has(key), ontoggle: (e) => (e.target.open ? opened.add(key) : opened.delete(key)) }, h("summary", null, t("history")), historyList(i.history)));
}

// ---- 導覽與更新 ----
let turn = 0;
/** 重讀目前的畫面；內容沒變就不重畫。 */
async function show() {
  const mine = ++turn;
  const [, kind, id, tab] = location.hash.split("/");
  const now = await api("/api/me");
  if (mine !== turn) return;
  who = now;
  here = kind === "p" ? id : "";
  const [data, draw] = await (kind === "me" ? mePage() : kind === "r" ? roundPage(id) : kind === "p" ? projectPage(id, tab) : home());
  if (mine !== turn) return;
  const key = JSON.stringify([location.hash, zh, helpOn, localStorage.getItem(introKey()), closedToo, filter, [...picked], chosen, narrow.matches, who, data]);
  if (key === last) return;
  last = key;
  draw();
}

async function route() {
  if (location.hash.startsWith("#login=")) return loginPage(location.hash.slice(7));
  try {
    await show();
  } catch (e) {
    if (e instanceof Gone) return signIn();
    last = "";
    here = "";
    frame(t("app"), [], h("div", { class: "card" }, h("p", { role: "alert" }, e.message), h("button", { type: "button", onclick: route }, t("retry"))));
  }
}

window.addEventListener("hashchange", () => {
  document.querySelectorAll("dialog").forEach((d) => d.close()); // 按上一頁時，視窗不可以留在別的頁面上
  filter = "";
  landing = "";
  chosen = "";
  document.querySelector(".toast")?.remove();
  closedToo = false;
  picked.clear();
  last = "";
  window.scrollTo(0, 0);
  void route();
});
// 「更多」：選了、按旁邊或按 Esc 就收起來。
const shut = (e) => document.querySelectorAll("details.menu[open]").forEach((m) => {
  if (e.key ? e.key === "Escape" : !m.contains(e.target) || !e.target.closest("summary")) m.open = false;
});
document.addEventListener("click", shut);
document.addEventListener("keydown", shut);
setInterval(() => {
  if (document.hidden || document.querySelector("dialog") || location.hash.startsWith("#login") || !last) return;
  show().catch((e) => (e instanceof Gone ? signIn() : toast(e.message)));
}, 10_000);
void route();
