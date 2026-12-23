import { useEffect, useRef, useState } from "react";
import { useLocale } from "../../contexts/LocaleContext";
import { clipboardWriteText } from "../../ipc/clipboard";
import type { HistoryBlock, HistoryList, HistorySession, HistorySource, HistoryTurn } from "../../ipc/claudeHistory";
import type { Translations } from "../../lib/i18n";
import { MarkdownText } from "../../lib/markdown";
import { HistoryIcon } from "../Icons";
import "../SuggestionSidebar/SuggestionSidebar.css";
import "./PromptHistoryPanel.css";

interface Props {
  source: HistorySource;
  /** 分頁在前景；不在時不查詢。 */
  active: boolean;
  /** 不能使用的原因，例如遠端沒有控制權。 */
  unavailable?: string | null;
  /** 把問題放進輸入位置，不送出。 */
  onFill?: (text: string) => void;
  onClose: () => void;
}

function errorText(t: Translations, code: string): string {
  switch (code) {
    case "no_session": return t.prompt_history_no_session;
    case "gone": return t.prompt_history_gone;
    case "not_allowed": return t.prompt_history_need_control;
    case "disconnected": return t.prompt_history_disconnected;
    default: return t.prompt_history_error;
  }
}

function timeText(time: string | number | null): string {
  const d = time === null ? null : new Date(time);
  if (!d || Number.isNaN(d.getTime())) return "";
  const hm = d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  return d.toDateString() === new Date().toDateString()
    ? hm
    : `${d.toLocaleDateString([], { month: "2-digit", day: "2-digit" })} ${hm}`;
}

const answerOf = (turn: HistoryTurn) =>
  turn.blocks.flatMap((b) => (b.kind === "text" ? [b.text] : [])).join("\n\n");

function ToolBlock({ block }: { block: Extract<HistoryBlock, { kind: "tool" }> }) {
  const { t } = useLocale();
  return (
    <details className={`aiterm-ph__tool${block.failed ? " aiterm-ph__tool--failed" : ""}`}>
      <summary>
        <strong>{block.name}</strong> <span>{block.input.split("\n")[0]}</span>
      </summary>
      {block.input && <pre>{block.input}</pre>}
      <div className="aiterm-ph__label">{block.failed ? t.prompt_history_failed : t.prompt_history_result}</div>
      <pre>{block.result === null ? t.prompt_history_no_result : block.result || t.prompt_history_empty_result}</pre>
    </details>
  );
}

export function PromptHistoryPanel({ source, active, unavailable, onFill, onClose }: Props) {
  const { t } = useLocale();
  /** 正在看哪一段過去的對話；null＝目前的對話。 */
  const [past, setPast] = useState<HistorySession | null>(null);
  const [sessions, setSessions] = useState<HistorySession[] | null>(null);
  const [browsing, setBrowsing] = useState(false);
  const [list, setList] = useState<HistoryList | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState<{ log: string; id: string } | null>(null);
  const [turn, setTurn] = useState<HistoryTurn | null>(null);
  const [turnError, setTurnError] = useState<string | null>(null);
  const [copied, setCopied] = useState<"question" | "answer" | null>(null);
  const pastLog = past?.log;
  const blocked = !!unavailable;

  const revisionRef = useRef<string | undefined>(undefined);
  useEffect(() => {
    if (!active || blocked) return;
    let stopped = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const poll = async () => {
      try {
        const next = await source.list(revisionRef.current, pastLog);
        if (stopped) return;
        setError(null);
        if (!next.unchanged) {
          revisionRef.current = next.revision;
          setList(next);
        }
      } catch (e) {
        if (stopped) return;
        setError(String(e));
        revisionRef.current = undefined;
        setList(null);
      }
      timer = setTimeout(poll, source.pollMs);
    };
    void poll();
    return () => { stopped = true; clearTimeout(timer); };
  }, [source, active, blocked, pastLog]);

  // 已經結束的一輪不會再變，只有最後一題要跟著更新。
  const isLast = !!selected && !!list && list.log === selected.log && list.questions.at(-1)?.id === selected.id;
  const liveRevision = isLast ? list.revision : null;
  useEffect(() => {
    if (!selected || blocked) return;
    let stale = false;
    source.turn(selected.log, selected.id, pastLog !== undefined).then(
      (next) => { if (!stale) { setTurn(next); setTurnError(null); } },
      (e) => { if (!stale) setTurnError(String(e)); },
    );
    return () => { stale = true; };
  }, [source, selected, liveRevision, pastLog, blocked]);

  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(null), 1500);
    return () => clearTimeout(timer);
  }, [copied]);

  const closeTurn = () => { setSelected(null); setTurn(null); setTurnError(null); };
  const showConversation = (session: HistorySession | null) => {
    closeTurn();
    setBrowsing(false);
    setQuery("");
    setList(null);
    setError(null);
    revisionRef.current = undefined;
    setPast(session && !session.current ? session : null);
  };
  const browse = () => {
    closeTurn();
    setBrowsing(true);
    setSessions(null);
    source.sessions?.().then(setSessions, () => setSessions([]));
  };
  const copy = (what: "question" | "answer", text: string) => {
    clipboardWriteText(text).then(() => setCopied(what), () => setTurnError("copy"));
  };

  const needle = query.trim().toLowerCase();
  const shown = (list?.questions ?? []).filter((q) => q.text.toLowerCase().includes(needle)).reverse();

  const body = () => {
    if (unavailable) return <p className="aiterm-ph__note">{unavailable}</p>;
    if (selected) {
      return (
        <div className="aiterm-ph__turn">
          <button className="aiterm-ph__back" onClick={closeTurn}>← {t.prompt_history_back}</button>
          {turnError && <p className="aiterm-ph__note" role="alert">{errorText(t, turnError)}</p>}
          {!turn && !turnError && <p className="aiterm-ph__note">{t.prompt_history_loading}</p>}
          {turn && (
            <>
              <div className="aiterm-ph__question">
                <time>{timeText(turn.time)}</time>
                <div>{turn.question}</div>
              </div>
              <div className="aiterm-ph__actions">
                <button className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => copy("question", turn.question)}>
                  {copied === "question" ? t.prompt_history_copied : t.prompt_history_copy_question}
                </button>
                <button
                  className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm"
                  disabled={!answerOf(turn)}
                  onClick={() => copy("answer", answerOf(turn))}
                >
                  {copied === "answer" ? t.prompt_history_copied : t.prompt_history_copy_answer}
                </button>
                {onFill && (
                  <button
                    className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm"
                    title={t.prompt_history_fill_tip}
                    onClick={() => onFill(turn.question.replace(/\n?［圖片］/g, "").trim())}
                  >
                    {t.prompt_history_fill}
                  </button>
                )}
              </div>
              {turn.blocks.length === 0 && <p className="aiterm-ph__note">{t.prompt_history_no_answer}</p>}
              {turn.blocks.map((b, i) =>
                b.kind === "text" ? <MarkdownText key={i} text={b.text} /> : <ToolBlock key={i} block={b} />,
              )}
              {turn.truncated && <p className="aiterm-ph__note">{t.prompt_history_turn_truncated}</p>}
            </>
          )}
        </div>
      );
    }
    if (browsing) {
      return (
        <>
          <button className="aiterm-ph__back" onClick={() => showConversation(null)}>← {t.prompt_history_back_current}</button>
          {sessions === null && <p className="aiterm-ph__note">{t.prompt_history_loading}</p>}
          {sessions?.length === 0 && <p className="aiterm-ph__note">{t.prompt_history_no_past}</p>}
          <ul className="aiterm-ph__list">
            {sessions?.map((s) => (
              <li key={s.log}>
                <button onClick={() => showConversation(s)}>
                  <time>{timeText(s.modified_ms)}{s.current ? ` · ${t.prompt_history_current}` : ""}</time>
                  <span>{s.title}</span>
                </button>
              </li>
            ))}
          </ul>
        </>
      );
    }
    return (
      <>
        {source.sessions && (
          <button className="aiterm-ph__back" onClick={browse}>
            {past ? `← ${t.prompt_history_past}` : t.prompt_history_past}
          </button>
        )}
        {list && (
          <input
            className="aiterm-ph__search"
            type="search"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={t.prompt_history_search}
            aria-label={t.prompt_history_search}
          />
        )}
        {error && <p className="aiterm-ph__note">{errorText(t, error)}</p>}
        {!list && !error && <p className="aiterm-ph__note">{t.prompt_history_loading}</p>}
        {list && shown.length === 0 && (
          <p className="aiterm-ph__note">{needle ? t.prompt_history_no_match : t.prompt_history_empty}</p>
        )}
        <ul className="aiterm-ph__list">
          {shown.map((q) => (
            <li key={q.id}>
              <button onClick={() => { setTurn(null); setTurnError(null); setSelected({ log: list!.log, id: q.id }); }}>
                <time>{timeText(q.time)}</time>
                <span>{q.text}</span>
              </button>
            </li>
          ))}
        </ul>
        {list?.truncated && !needle && <p className="aiterm-ph__note">{t.prompt_history_list_truncated}</p>}
      </>
    );
  };

  return (
    <aside className="aiterm-sugg-sidebar aiterm-ph" aria-label={t.prompt_history_title}>
      <header className="aiterm-sugg-sidebar__head">
        <div className="aiterm-sugg-sidebar__heading">
          <span className="aiterm-sugg-sidebar__title"><HistoryIcon size={14} />{t.prompt_history_title}</span>
          <span className="aiterm-ph__subtitle">{past ? past.title : t.prompt_history_subtitle}</span>
        </div>
        <button className="aiterm-sugg-sidebar__icon" onClick={onClose} title={t.prompt_history_close} aria-label={t.prompt_history_close}>×</button>
      </header>
      <div className="aiterm-ph__body">{body()}</div>
    </aside>
  );
}
