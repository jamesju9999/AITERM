import { useCallback, useEffect, useState, type ReactNode } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import {
  PLATFORM_CHANNELS,
  platformOp,
  type PlatformAuditRow,
  type PlatformCandidates,
  type PlatformChannel,
  type PlatformConfig,
  type PlatformOverview,
  type PlatformPerson,
  type PlatformSettings,
  type PlatformSystem,
} from "../../ipc/integration";
import { getTestOverview } from "../../ipc/testing";
import { integrationPrompt, promptBlocker } from "../../lib/integrationPrompt";
import "./index.css";

const errText = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e));
const CHANNEL_NAME: Record<PlatformChannel, string> = { teams: "Teams", line: "LINE", telegram: "Telegram", email: "Email" };
const ALL_PEOPLE = "person:*";
const emptyConfig = (): PlatformConfig => ({
  notify: false, ask: false, converse: false, link: false, channels: [], targets: [], rate_per_min: 30, line_monthly_cap: 0, command: "", webhook_url: "", email_answers: false, reply_timeout_secs: 120,
});

type Run = (fn: () => Promise<void>) => Promise<void>;
interface Secret { label: string; value: string }
/** 各管道的機器人能不能用；undefined＝還在讀，"unknown"＝讀不到。 */
export type BotState = "on" | "off" | "unknown" | undefined;

interface Shared {
  data: PlatformOverview;
  busy: boolean;
  run: Run;
  reload: () => Promise<void>;
}

function Btn({ children, kind = "secondary", ...rest }: { children: ReactNode; kind?: "primary" | "secondary" | "danger"; onClick: () => void; disabled?: boolean; "aria-label"?: string; "aria-expanded"?: boolean }) {
  return (
    <button type="button" className={`aiterm-btn aiterm-btn--${kind} aiterm-btn--sm`} {...rest}>
      {children}
    </button>
  );
}

function Check({ label, checked, onChange }: { label: string; checked: boolean; onChange: (v: boolean) => void }) {
  return (
    <label className="intake__check">
      <input type="checkbox" checked={checked} onChange={(e) => onChange(e.target.checked)} />
      {label}
    </label>
  );
}

function Text({ label, hint, ...rest }: { label: string; hint?: string; value: string | number; onChange: (v: string) => void; type?: string; placeholder?: string }) {
  const { onChange, ...input } = rest;
  return (
    <>
      <label className="intake__field">
        {label}
        <input aria-label={label} {...input} onChange={(e) => onChange(e.target.value)} />
      </label>
      {hint && <p className="intake__mailcard-hint">{hint}</p>}
    </>
  );
}

/** 只顯示一次的金鑰。 */
function Secrets({ items, onClose }: { items: Secret[]; onClose: () => void }) {
  const { t } = useLocale();
  const [copied, setCopied] = useState("");
  return (
    <div className="intake__invite" role="status">
      <strong>{t.itg_secret_once}</strong>
      {items.map((s) => (
        <div key={s.label} className="intake__mailcard-row">
          <span className="intake__invite-label">{s.label}</span>
          <code className="intake__itg-secret">{s.value}</code>
          <Btn aria-label={`${t.itg_copy} ${s.label}`} onClick={() => void navigator.clipboard.writeText(s.value).then(() => setCopied(s.label))}>
            {copied === s.label ? t.itg_copied : t.itg_copy}
          </Btn>
        </div>
      ))}
      <Btn onClick={onClose}>{t.itg_close}</Btn>
    </div>
  );
}

function RemoveButton({ name, warn, busy, onRemove }: { name: string; warn: string; busy: boolean; onRemove: () => void }) {
  const { t } = useLocale();
  const [asking, setAsking] = useState(false);
  if (!asking) return <Btn aria-label={`${t.itg_remove} ${name}`} disabled={busy} onClick={() => setAsking(true)}>{t.itg_remove}</Btn>;
  return (
    <>
      <span className="intake__mailcard-state" role="alert">{warn}</span>
      <Btn kind="danger" disabled={busy} onClick={onRemove}>{t.itg_remove_confirm}</Btn>
      <Btn onClick={() => setAsking(false)}>{t.cancel}</Btn>
    </>
  );
}

// ───────── 整合系統 ─────────

interface SystemForm { id: string | null; name: string; enabled: boolean; config: PlatformConfig; people: string }

type TestProjects = { id: string; name: string }[];

/** 測試中心的權限：勾選後逐一選專案。`all`：undefined＝還在讀；null＝server 太舊，沒有測試中心。 */
function TestingAccess({ cfg, patch, all, setAll }: { cfg: PlatformConfig; patch: (p: Partial<PlatformConfig>) => void; all: TestProjects | null | undefined; setAll: (v: TestProjects | null) => void }) {
  const { t } = useLocale();
  const [error, setError] = useState<string | null>(null);
  const on = !!cfg.testing;
  const picked = cfg.projects ?? [];
  useEffect(() => {
    getTestOverview().then((v) => setAll(v ? v.projects : null)).catch((e) => setError(errText(e)));
  }, [setAll]);
  if (all === null) return null;
  return (
    <div className="intake__itg-group" role="group" aria-label={t.itg_testing}>
      <span className="intake__group-title">{t.itg_testing}</span>
      <Check label={t.itg_testing_allow} checked={on} onChange={(testing) => patch({ testing })} />
      {on && all?.map((p) => <Check key={p.id} label={`${p.name}（${p.id}）`} checked={picked.includes(p.id)} onChange={(v) => patch({ projects: v ? [...picked, p.id] : picked.filter((x) => x !== p.id) })} />)}
      {on && all?.length === 0 && <p className="intake__mailcard-hint">{t.itg_testing_none}</p>}
      {error && <p className="intake__error" role="alert">{error}</p>}
      {on && <p className="intake__mailcard-hint">{t.itg_testing_hint}</p>}
    </div>
  );
}

/** 依畫面上目前的勾選產生給 AI 的整合提示詞（不含金鑰）。 */
function AiPrompt({ make, blocked }: { make: (wish: string) => string; blocked: string | null }) {
  const { t } = useLocale();
  const [wish, setWish] = useState("");
  const [copied, setCopied] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const text = blocked ? "" : make(wish);
  return (
    <div className="intake__itg-group" role="group" aria-label={t.itg_prompt}>
      <span className="intake__group-title">{t.itg_prompt}</span>
      <p className="intake__mailcard-hint">{t.itg_prompt_hint}</p>
      {blocked ? <p className="intake__mailcard-state">{blocked}</p> : (
        <>
          <label className="intake__itg-area">
            {t.itg_prompt_wish}
            <textarea aria-label={t.itg_prompt_wish} rows={3} placeholder={t.itg_prompt_wish_ph} value={wish} onChange={(e) => setWish(e.target.value)} />
          </label>
          <div className="intake__mailcard-row">
            <Btn onClick={() => void navigator.clipboard.writeText(text).then(() => { setCopied(text); setError(null); }, (e) => setError(errText(e)))}>{copied === text ? t.itg_copied : t.itg_prompt_copy}</Btn>
          </div>
          <details>
            <summary>{t.itg_prompt_view}</summary>
            <label className="intake__itg-area"><textarea aria-label={t.itg_prompt_view} readOnly rows={14} value={text} /></label>
          </details>
        </>
      )}
      {error && <p className="intake__error" role="alert">{error}</p>}
    </div>
  );
}

function SystemsCard({ data, busy, run, reload, remote, addr }: Shared & { remote: boolean; addr: string }) {
  const { t, locale } = useLocale();
  const [projects, setProjects] = useState<TestProjects | null>();
  const [form, setForm] = useState<SystemForm | null>(null);
  const [secrets, setSecrets] = useState<Secret[]>([]);
  const cfg = form?.config;
  const patch = (p: Partial<PlatformConfig>) => setForm((f) => (f ? { ...f, config: { ...f.config, ...p } } : f));
  const toggle = (list: string[], v: string, on: boolean) => (on ? [...list, v] : list.filter((x) => x !== v));
  const edit = (s: PlatformSystem) => {
    setSecrets([]);
    setForm({
      id: s.id, name: s.name, enabled: s.enabled, config: s.config,
      people: s.config.targets.filter((x) => x.startsWith("person:") && x !== ALL_PEOPLE).map((x) => x.slice(7)).join("\n"),
    });
  };

  const configOf = (f: SystemForm): PlatformConfig => {
    const people = f.people.split("\n").map((x) => x.trim()).filter(Boolean).map((x) => `person:${x}`);
    return { ...f.config, targets: [...f.config.targets.filter((x) => x === ALL_PEOPLE || !x.startsWith("person:")), ...people] };
  };
  const prompt = (f: SystemForm) => {
    // 單機模式沒有測試中心；較舊的 server 也沒有。
    const config = { ...configOf(f), testing: remote && projects !== null && !!f.config.testing };
    const why = promptBlocker(config);
    const make = (wish: string) => integrationPrompt({
      system: f.name, config, wish, projects: projects ?? [], groups: data.targets, english: locale === "en",
      url: remote ? `https://${addr}` : `https://localhost:${data.settings.desktop_port}`, certPath: remote ? null : data.desktop?.cert_path,
    });
    return <AiPrompt key={f.id ?? "new"} make={make} blocked={why && t.itg_prompt_blocked(why)} />;
  };

  const save = () =>
    run(async () => {
      if (!form) return;
      const config = configOf(form);
      if (form.id === null) {
        const made = await platformOp<{ key: string; webhook_secret: string }>("system_add", { name: form.name, config });
        setSecrets([{ label: t.itg_key, value: made.key }, { label: t.itg_secret, value: made.webhook_secret }]);
      } else {
        await platformOp("system_update", { id: form.id, name: form.name, enabled: form.enabled, config });
      }
      setForm(null);
      await reload();
    });
  const rotate = (op: "system_rotate_key" | "system_rotate_secret") =>
    run(async () => {
      if (!form?.id) return;
      const r = await platformOp<{ key?: string; webhook_secret?: string }>(op, { id: form.id });
      setSecrets(r.key ? [{ label: t.itg_key, value: r.key }] : [{ label: t.itg_secret, value: r.webhook_secret ?? "" }]);
    });

  return (
    <fieldset className="intake__mailcard">
      <div className="intake__mailcard-head"><strong>{t.itg_systems}</strong></div>
      {secrets.length > 0 && <Secrets items={secrets} onClose={() => setSecrets([])} />}
      {data.systems.length === 0 && !form && <p className="intake__mailcard-hint">{t.itg_systems_none}</p>}
      <ul className="intake__srvlist">
        {data.systems.map((s) => (
          <li key={s.id} className="intake__srvlist-row">
            <span className="intake__srvlist-name">{s.name}</span>
            {s.config.channels.map((c) => <span key={c} className="intake__tab-chip">{CHANNEL_NAME[c]}</span>)}
            {s.config.channels.includes("line") && <span className="intake__tab-chip">{t.itg_line_used(s.line_used, s.config.line_monthly_cap)}</span>}
            {!s.enabled && <span className="intake__tab-chip intake__tab-chip--warn">{t.itg_off}</span>}
            <Btn aria-label={`${t.itg_edit} ${s.name}`} disabled={busy} onClick={() => edit(s)}>{t.itg_edit}</Btn>
            <RemoveButton name={s.name} warn={t.itg_system_remove_warn} busy={busy} onRemove={() => void run(async () => {
              await platformOp("system_remove", { id: s.id });
              if (form?.id === s.id) setForm(null);
              await reload();
            })} />
          </li>
        ))}
      </ul>
      {!form || !cfg ? (
        <div className="intake__mailcard-row"><Btn onClick={() => { setSecrets([]); setForm({ id: null, name: "", enabled: true, config: emptyConfig(), people: "" }); }}>{t.itg_system_add}</Btn></div>
      ) : (
        <div className="intake__itg-form">
          <Text label={t.itg_name} value={form.name} onChange={(name) => setForm({ ...form, name })} />
          {form.id !== null && <Check label={t.itg_enabled} checked={form.enabled} onChange={(enabled) => setForm({ ...form, enabled })} />}
          <div className="intake__itg-group" role="group" aria-label={t.itg_perms}>
            <span className="intake__group-title">{t.itg_perms}</span>
            {(["notify", "ask", "converse", "link"] as const).map((k) => <Check key={k} label={t[`itg_${k}`]} checked={cfg[k]} onChange={(v) => patch({ [k]: v })} />)}
          </div>
          <div className="intake__itg-group" role="group" aria-label={t.itg_channels}>
            <span className="intake__group-title">{t.itg_channels}</span>
            {PLATFORM_CHANNELS.map((c) => <Check key={c} label={CHANNEL_NAME[c]} checked={cfg.channels.includes(c)} onChange={(v) => patch({ channels: toggle(cfg.channels, c, v) as PlatformChannel[] })} />)}
          </div>
          <div className="intake__itg-group" role="group" aria-label={t.itg_targets}>
            <span className="intake__group-title">{t.itg_targets}</span>
            <Check label={t.itg_all_people} checked={cfg.targets.includes(ALL_PEOPLE)} onChange={(v) => patch({ targets: toggle(cfg.targets, ALL_PEOPLE, v) })} />
            {!cfg.targets.includes(ALL_PEOPLE) && (
              <label className="intake__itg-area">
                {t.itg_people_some}
                <textarea aria-label={t.itg_people_some} rows={3} value={form.people} onChange={(e) => setForm({ ...form, people: e.target.value })} />
              </label>
            )}
            {data.targets.map((g) => <Check key={g.alias} label={g.label ? `${g.alias}（${g.label}）` : g.alias} checked={cfg.targets.includes(g.alias)} onChange={(v) => patch({ targets: toggle(cfg.targets, g.alias, v) })} />)}
            {data.targets.length === 0 && <p className="intake__mailcard-hint">{t.itg_targets_none}</p>}
          </div>
          {cfg.converse && (
            <>
              <Text label={t.itg_command} hint={t.itg_command_hint} placeholder="/deploy" value={cfg.command} onChange={(command) => patch({ command })} />
              <Text label={t.itg_timeout} type="number" value={cfg.reply_timeout_secs} onChange={(v) => patch({ reply_timeout_secs: Number(v) })} />
            </>
          )}
          {cfg.channels.includes("line") && <Text label={t.itg_line_cap} hint={t.itg_line_cap_hint} type="number" value={cfg.line_monthly_cap} onChange={(v) => patch({ line_monthly_cap: Number(v) })} />}
          {cfg.ask && cfg.channels.includes("email") && (
            <>
              <Check label={t.itg_email_answers} checked={cfg.email_answers} onChange={(email_answers) => patch({ email_answers })} />
              <p className="intake__mailcard-hint">{t.itg_email_answers_hint}</p>
            </>
          )}
          {remote && <TestingAccess cfg={cfg} patch={patch} all={projects} setAll={setProjects} />}
          <Text label={t.itg_webhook} hint={t.itg_webhook_hint} placeholder="https://" value={cfg.webhook_url} onChange={(webhook_url) => patch({ webhook_url })} />
          <Text label={t.itg_rate} type="number" value={cfg.rate_per_min} onChange={(v) => patch({ rate_per_min: Number(v) })} />
          {prompt(form)}
          <div className="intake__mailcard-row">
            <Btn kind="primary" disabled={busy || !form.name.trim()} onClick={() => void save()}>{t.save}</Btn>
            <Btn disabled={busy} onClick={() => setForm(null)}>{t.cancel}</Btn>
            {form.id !== null && <Btn disabled={busy} onClick={() => void rotate("system_rotate_key")}>{t.itg_rotate_key}</Btn>}
            {form.id !== null && <Btn disabled={busy} onClick={() => void rotate("system_rotate_secret")}>{t.itg_rotate_secret}</Btn>}
          </div>
        </div>
      )}
    </fieldset>
  );
}

// ───────── 人員 ─────────

type TeamsPerson = PlatformCandidates["teams_people"][number];
const teamsLabel = (x: TeamsPerson) => (x.email ? `${x.name || x.aad}（${x.email}）` : x.name || x.aad);
/** 還沒綁定給任何人的 Teams 帳號；同一個人出現在多個 Bot 時只留一筆。 */
function freeTeamsPeople(data: PlatformOverview, candidates: PlatformCandidates | null): TeamsPerson[] {
  const seen = new Set(data.people.flatMap((p) => p.bindings.filter((b) => b.channel === "teams").map((b) => b.address)));
  return (candidates?.teams_people ?? []).filter((x) => !seen.has(x.aad) && !!seen.add(x.aad));
}

function TeamsReadState({ reading, candidates, empty }: { reading: boolean; candidates: PlatformCandidates | null; empty: boolean }) {
  const { t } = useLocale();
  if (reading) return <p className="intake__mailcard-hint" role="status">{t.itg_teams_reading}</p>;
  return (
    <>
      {empty && <p className="intake__mailcard-hint">{t.itg_teams_none}</p>}
      {(candidates?.teams_errors ?? []).map((e) => <p key={e} className="intake__mailcard-state">{t.itg_teams_error} {e}</p>)}
    </>
  );
}

const SHOWN = 200;

/** 從 Teams 團隊一次加入多人：建立人員並直接綁定，對方不必做任何事。 */
function ImportPanel({ data, busy, run, reload, candidates, reading, onClose }: Shared & { candidates: PlatformCandidates | null; reading: boolean; onClose: () => void }) {
  const { t } = useLocale();
  const [refs, setRefs] = useState<Record<string, string>>({});
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [search, setSearch] = useState("");
  const [done, setDone] = useState(0);
  const free = freeTeamsPeople(data, candidates);
  const q = search.trim().toLowerCase();
  const found = free.filter((x) => teamsLabel(x).toLowerCase().includes(q));
  const picked = free.filter((x) => x.aad in refs);
  const without = <V,>(o: Record<string, V>, k: string) => Object.fromEntries(Object.entries(o).filter(([x]) => x !== k)) as Record<string, V>;

  const add = () => run(async () => {
    let ok = 0;
    setErrors({});
    for (const x of picked) {
      let id = "";
      try {
        id = (await platformOp<{ person: { id: string } }>("person_save", { id: null, display_name: x.name || x.aad, external_ref: refs[x.aad].trim(), preferred: "" })).person.id;
        await platformOp("person_teams", { id, bot: x.bot, aad: x.aad });
        ok += 1;
        setRefs((r) => without(r, x.aad));
      } catch (e) {
        // 綁定不成就不留下只有名字的人，改好後可以直接再加一次。
        if (id) await platformOp("person_remove", { id }).catch(() => {});
        setErrors((m) => ({ ...m, [x.aad]: errText(e) }));
      }
    }
    setDone(ok);
    await reload();
  });

  return (
    <div className="intake__itg-form">
      <strong>{t.itg_import}</strong>
      <p className="intake__mailcard-hint">{t.itg_import_hint}</p>
      <TeamsReadState reading={reading} candidates={candidates} empty={free.length === 0} />
      {free.length > 0 && (
        <>
          <div className="intake__mailcard-row"><input type="search" aria-label={t.itg_import_search} placeholder={t.itg_import_search} value={search} onChange={(e) => setSearch(e.target.value)} /></div>
          <ul className="intake__srvlist intake__itg-import">
            {found.slice(0, SHOWN).map((x) => {
              const label = teamsLabel(x);
              const on = x.aad in refs;
              return (
                <li key={x.aad} className="intake__srvlist-row">
                  <label className="intake__check intake__srvlist-name">
                    <input type="checkbox" checked={on} disabled={busy} onChange={() => setRefs((r) => (on ? without(r, x.aad) : { ...r, [x.aad]: "" }))} />
                    {label}
                  </label>
                  {on && <input aria-label={`${t.itg_person_ref} ${label}`} placeholder={t.itg_person_ref} value={refs[x.aad]} disabled={busy} onChange={(e) => setRefs((r) => ({ ...r, [x.aad]: e.target.value }))} />}
                  {errors[x.aad] && <span className="intake__mailcard-state" role="alert">{errors[x.aad]}</span>}
                </li>
              );
            })}
          </ul>
          {found.length > SHOWN && <p className="intake__mailcard-hint">{t.itg_import_more(SHOWN, found.length)}</p>}
        </>
      )}
      <div className="intake__mailcard-row">
        <Btn kind="primary" disabled={busy || picked.length === 0 || picked.some((x) => !refs[x.aad].trim())} onClick={() => void add()}>{t.itg_import_add(picked.length)}</Btn>
        <Btn disabled={busy} onClick={onClose}>{t.itg_close}</Btn>
        {done > 0 && <span className="intake__saved" role="status">{t.itg_import_done(done)}</span>}
      </div>
    </div>
  );
}

interface PersonForm { id: string | null; display_name: string; external_ref: string; preferred: string }

function PeopleCard({ data, busy, run, reload, candidates, reading, refresh }: Shared & { candidates: PlatformCandidates | null; reading: boolean; refresh: () => void }) {
  const { t } = useLocale();
  const [form, setForm] = useState<PersonForm | null>(null);
  const [linking, setLinking] = useState<string | null>(null);
  const [importing, setImporting] = useState(false);
  const free = freeTeamsPeople(data, candidates);
  const [code, setCode] = useState("");
  const [mail, setMail] = useState("");
  const [sent, setSent] = useState(false);
  const openLink = (id: string | null) => {
    setLinking(id);
    if (id) refresh();
    setCode("");
    setMail("");
    setSent(false);
  };
  const act = (op: string, args: Record<string, unknown>) => run(async () => {
    await platformOp(op, args);
    await reload();
  });

  const linkPanel = (p: PlatformPerson) => (
    <div className="intake__itg-form">
      <div className="intake__mailcard-row">
        <Btn disabled={busy} onClick={() => void run(async () => setCode((await platformOp<{ code: string }>("person_code", { id: p.id })).code))}>{t.itg_bind_code}</Btn>
        {code && <code className="intake__itg-secret">{code}</code>}
      </div>
      {code && <p className="intake__mailcard-hint">{t.itg_bind_code_hint}</p>}
      <div className="intake__mailcard-row">
        <input type="email" aria-label={t.itg_bind_mail_ph} placeholder={t.itg_bind_mail_ph} value={mail} onChange={(e) => setMail(e.target.value)} />
        <Btn disabled={busy || !mail.trim()} onClick={() => void run(async () => {
          await platformOp("person_mail", { id: p.id, email: mail });
          setSent(true);
        })}>{t.itg_bind_mail}</Btn>
      </div>
      {sent && <p className="intake__mailcard-ok" role="status">{t.itg_bind_mail_sent}</p>}
      <TeamsReadState reading={reading} candidates={candidates} empty={free.length === 0} />
      {free.length > 0 && (
        <div className="intake__mailcard-row">
          <select aria-label={t.itg_bind_teams} value="" disabled={busy} onChange={(e) => {
            const x = free.find((y) => y.aad === e.target.value);
            if (x) void act("person_teams", { id: p.id, bot: x.bot, aad: x.aad });
          }}>
            <option value="">{t.itg_bind_teams_pick}</option>
            {free.map((x) => <option key={x.aad} value={x.aad}>{teamsLabel(x)}</option>)}
          </select>
        </div>
      )}
      <div className="intake__mailcard-row"><Btn onClick={() => { openLink(null); void reload(); }}>{t.itg_close}</Btn></div>
    </div>
  );

  return (
    <fieldset className="intake__mailcard">
      <div className="intake__mailcard-head"><strong>{t.itg_people}</strong></div>
      {data.people.length === 0 && !form && <p className="intake__mailcard-hint">{t.itg_people_none}</p>}
      <ul className="intake__srvlist">
        {data.people.map((p) => (
          <li key={p.id}>
            <div className="intake__srvlist-row">
              <span className="intake__srvlist-name">{p.display_name} {p.external_ref && <code>{p.external_ref}</code>}</span>
              {p.bindings.length === 0 && <span className="intake__tab-chip intake__tab-chip--warn">{t.itg_unbound}</span>}
              {p.bindings.map((b) => (
                <span key={`${b.channel}|${b.bot}`} className="intake__tab-chip intake__tab-chip--on" title={b.address}>
                  {CHANNEL_NAME[b.channel]}
                  <button type="button" className="intake__itg-x" disabled={busy} aria-label={`${t.itg_unbind(CHANNEL_NAME[b.channel])} ${p.display_name}`} onClick={() => void act("person_unbind", { id: p.id, channel: b.channel, bot: b.bot })}>×</button>
                </span>
              ))}
              {!p.active && <span className="intake__tab-chip intake__tab-chip--warn">{t.itg_off}</span>}
              {p.active && <Btn aria-label={`${t.itg_bind} ${p.display_name}`} disabled={busy} onClick={() => openLink(linking === p.id ? null : p.id)}>{t.itg_bind}</Btn>}
              <Btn aria-label={`${t.itg_edit} ${p.display_name}`} disabled={busy} onClick={() => setForm({ id: p.id, display_name: p.display_name, external_ref: p.external_ref ?? "", preferred: p.preferred })}>{t.itg_edit}</Btn>
              <Btn aria-label={`${p.active ? t.itg_disable : t.itg_enable} ${p.display_name}`} disabled={busy} onClick={() => void act("person_active", { id: p.id, active: !p.active })}>{p.active ? t.itg_disable : t.itg_enable}</Btn>
              <RemoveButton name={p.display_name} warn={t.itg_person_remove_warn} busy={busy} onRemove={() => void act("person_remove", { id: p.id })} />
            </div>
            {linking === p.id && linkPanel(p)}
          </li>
        ))}
      </ul>
      {importing && <ImportPanel data={data} busy={busy} run={run} reload={reload} candidates={candidates} reading={reading} onClose={() => setImporting(false)} />}
      {importing ? null : !form ? (
        <div className="intake__mailcard-row">
          <Btn onClick={() => setForm({ id: null, display_name: "", external_ref: "", preferred: "" })}>{t.itg_person_add}</Btn>
          <Btn onClick={() => { refresh(); setImporting(true); }}>{t.itg_import}</Btn>
        </div>
      ) : (
        <div className="intake__itg-form">
          <Text label={t.itg_person_name} value={form.display_name} onChange={(display_name) => setForm({ ...form, display_name })} />
          <Text label={t.itg_person_ref} hint={t.itg_person_ref_hint} value={form.external_ref} onChange={(external_ref) => setForm({ ...form, external_ref })} />
          <label className="intake__field">
            {t.itg_preferred}
            <select aria-label={t.itg_preferred} value={form.preferred} onChange={(e) => setForm({ ...form, preferred: e.target.value })}>
              <option value="">{t.itg_preferred_auto}</option>
              {PLATFORM_CHANNELS.map((c) => <option key={c} value={c}>{CHANNEL_NAME[c]}</option>)}
            </select>
          </label>
          <div className="intake__mailcard-row">
            <Btn kind="primary" disabled={busy || !form.display_name.trim()} onClick={() => void run(async () => {
              await platformOp("person_save", { ...form });
              setForm(null);
              await reload();
            })}>{t.save}</Btn>
            <Btn disabled={busy} onClick={() => setForm(null)}>{t.cancel}</Btn>
          </div>
        </div>
      )}
    </fieldset>
  );
}

// ───────── 群組與頻道 ─────────

interface TargetForm { alias: string; label: string; channel: PlatformChannel; bot: string; address: string }

function TargetsCard({ data, busy, run, reload, candidates, refresh }: Shared & { candidates: PlatformCandidates | null; refresh: () => void }) {
  const { t } = useLocale();
  const [form, setForm] = useState<TargetForm | null>(null);
  const lineBots = candidates?.line_channels ?? [];
  const picks = !form ? [] : form.channel === "teams" ? (candidates?.teams_channels ?? []) : form.channel === "line" ? (candidates?.line_groups ?? []).map((g) => ({ ...g, bot: form.bot })) : [];
  const pick = (channel: PlatformChannel) => setForm((f) => (f ? { ...f, channel, address: "", bot: channel === "line" ? (lineBots[0]?.id ?? "default") : "" } : f));

  return (
    <fieldset className="intake__mailcard">
      <div className="intake__mailcard-head"><strong>{t.itg_groups}</strong></div>
      {data.targets.length === 0 && !form && <p className="intake__mailcard-hint">{t.itg_groups_none}</p>}
      <ul className="intake__srvlist">
        {data.targets.map((g) => (
          <li key={g.alias} className="intake__srvlist-row">
            <span className="intake__srvlist-name" title={g.dest.address}><code>{g.alias}</code> {g.label}</span>
            <span className="intake__tab-chip">{CHANNEL_NAME[g.dest.channel]}</span>
            <Btn aria-label={`${t.itg_remove} ${g.alias}`} disabled={busy} onClick={() => void run(async () => {
              await platformOp("target_remove", { alias: g.alias });
              await reload();
            })}>{t.itg_remove}</Btn>
          </li>
        ))}
      </ul>
      {!form ? (
        <div className="intake__mailcard-row"><Btn onClick={() => { refresh(); setForm({ alias: "", label: "", channel: "teams", bot: "", address: "" }); }}>{t.itg_group_add}</Btn></div>
      ) : (
        <div className="intake__itg-form">
          <Text label={t.itg_alias} hint={t.itg_alias_hint} value={form.alias} onChange={(alias) => setForm({ ...form, alias })} />
          <Text label={t.itg_label} value={form.label} onChange={(label) => setForm({ ...form, label })} />
          <label className="intake__field">
            {t.itg_channel}
            <select aria-label={t.itg_channel} value={form.channel} onChange={(e) => pick(e.target.value as PlatformChannel)}>
              {PLATFORM_CHANNELS.map((c) => <option key={c} value={c}>{CHANNEL_NAME[c]}</option>)}
            </select>
          </label>
          {form.channel === "line" && lineBots.length > 1 && (
            <label className="intake__field">
              {t.itg_line_account}
              <select aria-label={t.itg_line_account} value={form.bot} onChange={(e) => setForm({ ...form, bot: e.target.value })}>
                {lineBots.map((b) => <option key={b.id} value={b.id}>{b.name || b.id}</option>)}
              </select>
            </label>
          )}
          {(form.channel === "teams" || form.channel === "line") && (
            <>
              <div className="intake__mailcard-row">
                <select aria-label={t.itg_group_pick} value={picks.findIndex((x) => x.id === form.address && x.bot === form.bot)} onChange={(e) => {
                  const x = picks[Number(e.target.value)];
                  setForm({ ...form, address: x?.id ?? "", bot: x?.bot ?? form.bot, label: form.label || (x?.name ?? "") });
                }}>
                  <option value={-1}>{t.itg_group_pick}</option>
                  {picks.map((x, i) => <option key={`${x.bot}|${x.id}`} value={i}>{x.name || x.id}</option>)}
                </select>
                <Btn onClick={refresh}>{t.itg_refresh}</Btn>
              </div>
              <p className="intake__mailcard-hint">{t.itg_group_missing}</p>
            </>
          )}
          {form.channel !== "teams" && <Text label={t.itg_group_manual} value={form.address} onChange={(address) => setForm({ ...form, address })} />}
          <div className="intake__mailcard-row">
            <Btn kind="primary" disabled={busy || !form.alias.trim() || !form.address.trim()} onClick={() => void run(async () => {
              await platformOp("target_save", { ...form });
              setForm(null);
              await reload();
            })}>{t.save}</Btn>
            <Btn disabled={busy} onClick={() => setForm(null)}>{t.cancel}</Btn>
          </div>
        </div>
      )}
    </fieldset>
  );
}

// ───────── 設定步驟 ─────────

interface Bots {
  bots: Partial<Record<PlatformChannel, BotState>>;
  /** 能在這一頁直接設定的管道；沒有的（本機郵件帳號）用 `onOpenMail` 帶過去。 */
  setup: Partial<Record<PlatformChannel, ReactNode>>;
  setupError: string | null;
  onOpenMail: () => void;
}

function StepsCard({ data, remote, accounts, bots, setup, setupError, onOpenMail, onOpen }: Bots & { data: PlatformOverview; remote: boolean; accounts: { id: string }[]; onOpen: () => void }) {
  const { t } = useLocale();
  const [open, setOpen] = useState<PlatformChannel | null>(null);
  const state = (c: PlatformChannel): BotState => (c === "email" ? (data.mail_ready ? "on" : "off") : bots[c]);
  const steps = [
    { label: t.itg_step_bot, done: PLATFORM_CHANNELS.some((c) => state(c) === "on") },
    { label: t.itg_step_people, done: data.people.some((p) => p.active && p.bindings.length > 0) },
    { label: t.itg_step_system, done: data.systems.some((s) => s.enabled) },
    ...(remote ? [] : [{ label: t.itg_step_api, done: !!data.desktop?.listening }]),
  ];
  return (
    <fieldset className="intake__mailcard">
      <div className="intake__mailcard-head"><strong>{t.itg_steps}</strong></div>
      <ol className="intake__itg-steps">
        {steps.map((s) => (
          <li key={s.label} className={s.done ? "intake__guide-step intake__guide-step--done" : "intake__guide-step"} aria-label={`${s.label}：${s.done ? t.itg_step_done : t.itg_step_todo}`}>
            <span aria-hidden="true">{s.done ? "✓" : "○"}</span> {s.label}
          </li>
        ))}
      </ol>
      <div className="intake__itg-bots">
        {PLATFORM_CHANNELS.map((c) => {
          const v = state(c);
          // 有郵件帳號、只是還沒選：就在下面的「共用設定」選，不必跳走。
          const pickBelow = c === "email" && !remote && accounts.length > 0;
          return (
            <div key={c} role="group" aria-label={CHANNEL_NAME[c]} className="intake__srvlist-row">
              <span className="intake__itg-bot">{CHANNEL_NAME[c]}</span>
              {v && <span className={`intake__tab-chip${v === "on" ? " intake__tab-chip--on" : ""}`}>{v === "on" ? t.itg_bot_on : v === "off" ? t.itg_bot_off : t.itg_bot_unknown}</span>}
              {setup[c] ? (
                <Btn aria-expanded={open === c} aria-label={`${open === c ? t.itg_bot_close : v === "on" ? t.itg_bot_manage : t.itg_bot_setup} ${CHANNEL_NAME[c]}`}
                  onClick={() => { if (open !== c) onOpen(); setOpen(open === c ? null : c); }}>
                  {open === c ? t.itg_bot_close : v === "on" ? t.itg_bot_manage : t.itg_bot_setup}
                </Btn>
              ) : v === "off" && (pickBelow
                ? <span className="intake__mailcard-hint">{t.itg_bot_mail_pick}</span>
                : <Btn aria-label={`${t.itg_bot_goto_mail} ${CHANNEL_NAME[c]}`} onClick={onOpenMail}>{t.itg_bot_goto_mail}</Btn>)}
              {open === c && setup[c] && (
                <div className="intake__itg-setup">
                  {setupError && <p className="intake__error" role="alert">{setupError}</p>}
                  {setup[c]}
                </div>
              )}
            </div>
          );
        })}
      </div>
      <p className="intake__mailcard-hint">{t.itg_bot_where}</p>
    </fieldset>
  );
}

// ───────── 共用設定 ─────────

function SettingsCard({ data, busy, run, reload, remote, accounts }: Shared & { remote: boolean; accounts: { id: string; email: string }[] }) {
  const { t } = useLocale();
  const [s, setS] = useState<PlatformSettings>(data.settings);
  const [saved, setSaved] = useState(false);
  const set = (p: Partial<PlatformSettings>) => {
    setSaved(false);
    setS({ ...s, ...p });
  };
  const d = data.desktop;
  return (
    <fieldset className="intake__mailcard">
      <div className="intake__mailcard-head"><strong>{t.itg_settings}</strong></div>
      <Text label={t.itg_public_url} hint={t.itg_public_url_hint} placeholder="https://" value={s.public_url} onChange={(public_url) => set({ public_url })} />
      {remote ? (
        <p className="intake__mailcard-hint">{t.itg_mail_server}</p>
      ) : (
        <label className="intake__field">
          {t.itg_mail_account}
          <select aria-label={t.itg_mail_account} value={s.mail_account} onChange={(e) => set({ mail_account: e.target.value })}>
            <option value="">{t.itg_mail_account_none}</option>
            {accounts.map((a) => <option key={a.id} value={a.id}>{a.email}</option>)}
          </select>
        </label>
      )}
      {!data.mail_ready && (remote || data.settings.mail_account !== "") && <p className="intake__mailcard-state">{t.itg_mail_not_ready}</p>}
      <Text label={t.itg_keep} type="number" value={s.keep_days} onChange={(v) => set({ keep_days: Number(v) })} />
      <Text label={t.itg_audit_keep} type="number" value={s.audit_keep_days} onChange={(v) => set({ audit_keep_days: Number(v) })} />
      {!remote && (
        <>
          <Check label={t.itg_api_enable} checked={s.desktop_enabled} onChange={(desktop_enabled) => set({ desktop_enabled })} />
          <p className="intake__mailcard-hint">{t.itg_api_hint}</p>
          {s.desktop_enabled && (
            <>
              <Check label={t.itg_api_lan} checked={s.desktop_lan} onChange={(desktop_lan) => set({ desktop_lan })} />
              <Text label={t.itg_api_port} type="number" value={s.desktop_port} onChange={(v) => set({ desktop_port: Number(v) })} />
            </>
          )}
          {d?.listening && (
            <div className="intake__itg-form">
              <span className="intake__mailcard-ok">{t.itg_api_on(data.settings.desktop_port)}</span>
              <span className="intake__mailcard-hint">{t.itg_api_cert}：<code>{d.cert_path}</code></span>
              <span className="intake__mailcard-hint">{t.itg_api_fp}：<code>{d.fingerprint}</code></span>
            </div>
          )}
          {d?.error && <p className="intake__error" role="alert">{d.error}</p>}
        </>
      )}
      <div className="intake__mailcard-row">
        <Btn kind="primary" disabled={busy} onClick={() => void run(async () => {
          const r = await platformOp<{ settings: PlatformSettings }>("settings_save", { settings: s });
          setS(r.settings);
          setSaved(true);
          await reload();
        })}>{t.save}</Btn>
        {saved && <span className="intake__saved" role="status">✓ {t.itg_saved}</span>}
      </div>
    </fieldset>
  );
}

// ───────── 事件與紀錄 ─────────

function EventsCard({ data, busy, run, reload, setError }: Shared & { setError: (e: string) => void }) {
  const { t } = useLocale();
  const [rows, setRows] = useState<PlatformAuditRow[] | null>(null);
  const [open, setOpen] = useState(false);
  // 展開時，任何操作重新載入資料後紀錄也跟著更新。
  useEffect(() => {
    if (open) platformOp<PlatformAuditRow[]>("audit", { limit: 100 }).then(setRows).catch((e) => setError(errText(e)));
  }, [open, data, setError]);
  const nameOf = (id: string) => data.systems.find((s) => s.id === id)?.name ?? "";
  return (
    <fieldset className="intake__mailcard">
      {data.undelivered.length > 0 && (
        <>
          <div className="intake__mailcard-head"><strong>{t.itg_undelivered}</strong></div>
          <p className="intake__mailcard-hint">{t.itg_undelivered_hint}</p>
          <ul className="intake__srvlist">
            {data.undelivered.map((e) => (
              <li key={e.id} className="intake__srvlist-row">
                <span className="intake__srvlist-name" title={e.last_error ?? ""}>{nameOf(e.integration_id)} <code>{e.type}</code> {e.last_error}</span>
                <span className="intake__tab-chip intake__tab-chip--warn">{e.state === "failed" ? t.itg_event_failed : t.itg_event_waiting(e.attempts)}</span>
                <Btn aria-label={`${t.itg_resend} ${e.id}`} disabled={busy} onClick={() => void run(async () => {
                  await platformOp("event_resend", { id: e.id });
                  await reload();
                })}>{t.itg_resend}</Btn>
              </li>
            ))}
          </ul>
        </>
      )}
      <details className="intake__more" onToggle={(e) => setOpen(e.currentTarget.open)}>
        <summary>{t.itg_audit}</summary>
        {rows?.length === 0 && <p className="intake__mailcard-hint">{t.itg_audit_none}</p>}
        <ul className="intake__srvlist">
          {(rows ?? []).map((r, i) => (
            <li key={`${r.ts}|${i}`} className="intake__srvlist-row intake__mailcard-hint">
              <span>{new Date(r.ts * 1000).toLocaleString()}</span>
              <span>{nameOf(r.integration_id) || r.actor}</span>
              <code>{r.action}</code>
              <span>{r.detail}</span>
            </li>
          ))}
        </ul>
      </details>
    </fieldset>
  );
}

/** 訊息平台的設定：整合系統、人員、群組、共用設定、未送達事件。本機與 server 共用同一個畫面。 */
export function IntegrationCard({ remote, addr = "", accounts, version = 0, ...bots }: Bots & {
  remote: boolean;
  /** 連到的 server（主機:埠）。 */
  addr?: string;
  accounts: { id: string; email: string }[];
  /** 機器人設定改過就會變，用來重讀總覽與可選的群組、帳號。 */
  version?: number;
}) {
  const { t } = useLocale();
  const [data, setData] = useState<PlatformOverview | null>(null);
  const [candidates, setCandidates] = useState<PlatformCandidates | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const reload = useCallback(() => platformOp<PlatformOverview>("overview").then(setData), []);
  const [reading, setReading] = useState(false);
  /** 先向 Teams 讀最新的團隊成員與頻道；可能要幾秒，期間沿用原本的清單。 */
  const refresh = useCallback(() => {
    setReading(true);
    platformOp<PlatformCandidates>("candidates", { refresh: true }).then(setCandidates).catch((e) => setError(errText(e))).finally(() => setReading(false));
  }, []);
  useEffect(() => {
    reload().catch((e) => setError(errText(e)));
    platformOp<PlatformCandidates>("candidates").then(setCandidates).catch((e) => setError(errText(e)));
  }, [reload, version]);

  const run: Run = async (fn) => {
    setBusy(true);
    setError(null);
    try {
      await fn();
    } catch (e) {
      setError(errText(e));
    } finally {
      setBusy(false);
    }
  };

  const shared = data && { data, busy, run, reload };
  return (
    <div className="intake__itg">
      {error && <p className="intake__error intake__itg-error" role="alert">{error}</p>}
      {!shared && !error && <p className="intake__mailcard-hint">{t.itg_loading}</p>}
      {shared && (
        <>
          {/* 打開設定就先開始收訊：LINE 後台驗證網址、Teams 認得團隊，都要這裡已經在聽。 */}
          <StepsCard data={shared.data} remote={remote} accounts={accounts} {...bots} onOpen={refresh} />
          <PeopleCard {...shared} candidates={candidates} reading={reading} refresh={refresh} />
          <TargetsCard {...shared} candidates={candidates} refresh={refresh} />
          <SystemsCard {...shared} remote={remote} addr={addr} />
          <SettingsCard {...shared} remote={remote} accounts={accounts} />
          <EventsCard {...shared} setError={setError} />
        </>
      )}
    </div>
  );
}
