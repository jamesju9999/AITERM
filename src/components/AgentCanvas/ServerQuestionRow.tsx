import { useLocale } from "../../contexts/LocaleContext";
import { questionOptions, type ServerQuestion } from "../../ipc/serverQuestions";

/** 一個待回答的問題：點選項或自己打。`onCancel` 有給（管理員）才能取消。打到一半的字由外面保管，關掉再打開還在。 */
export function ServerQuestionRow({ q, from, busy, draft, onDraft, onAnswer, onCancel }: { q: ServerQuestion; from: string; busy: boolean; draft: string; onDraft: (text: string) => void; onAnswer: (answer: string) => Promise<void>; onCancel?: () => Promise<void> }) {
  const { t } = useLocale();
  const opts = questionOptions(q);
  const answer = (text: string) => {
    if (text.trim()) void onAnswer(text.trim());
  };
  return (
    <div className="ac-db-approval ac-question" data-testid="ac-question">
      <div className="ac-db-meta">
        Q-{q.id} · {from}
      </div>
      <div className="ac-question-text">{q.question}</div>
      {q.context && <div className="ac-dialog-desc">{t.ac_ask_context(q.context)}</div>}
      {q.recommended && <div className="ac-dialog-desc">{t.ac_ask_recommended(q.recommended)}</div>}
      {opts.length > 0 && (
        <div className="ac-db-approval-actions ac-question-options">
          {opts.map((o) => (
            <button key={o} className={`aiterm-btn aiterm-btn--sm ${o === q.recommended ? "aiterm-btn--primary" : "aiterm-btn--secondary"}`} disabled={busy} onClick={() => answer(o)}>
              {o}
            </button>
          ))}
        </div>
      )}
      <div className="ac-db-approval-actions ac-question-answer">
        <input
          className="task-field-input"
          style={{ flex: 1 }}
          aria-label={t.ac_ask_answer_ph}
          placeholder={t.ac_ask_answer_ph}
          value={draft}
          onChange={(e) => onDraft(e.target.value)}
          onKeyDown={(e) => e.key === "Enter" && !e.nativeEvent.isComposing && answer(draft)}
        />
        <button className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" disabled={busy || !draft.trim()} onClick={() => answer(draft)}>
          {t.ac_ask_send}
        </button>
        {onCancel && (
          <button className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy} onClick={() => void onCancel()}>
            {t.ac_ask_cancel}
          </button>
        )}
      </div>
    </div>
  );
}
