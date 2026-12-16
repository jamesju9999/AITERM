import { useCallback, useEffect, useRef, useState } from "react";
import { useLocale } from "../../contexts/LocaleContext";
import { intakeReplyFileAdd, intakeReplyFileData, intakeReplyFileRemove, intakeReplyFiles, type IntakeReplyFile, type IntakeReplyFilesView } from "../../ipc/intake";

const MAX_BYTES = 20 * 1024 * 1024;
const IMAGE_TYPES = "image/png,image/jpeg,image/gif,image/webp";

const errText = (e: unknown) => (e instanceof Error ? e.message : String(e));

function size(n: number): string {
  return n < 1024 ? `${n} B` : n < 1024 * 1024 ? `${(n / 1024).toFixed(1)} KB` : `${(n / 1024 / 1024).toFixed(1)} MB`;
}

/** 讀成 base64（不含 `data:` 前綴）。 */
function readBase64(f: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const r = new FileReader();
    r.onload = () => resolve(String(r.result).split(",", 2)[1] ?? "");
    r.onerror = () => reject(r.error ?? new Error("read failed"));
    r.readAsDataURL(f);
  });
}

/**
 * 回覆要附的圖片與檔案（Teams、LINE）。AI 提議的與人員加的都列在這裡，草稿時可以增刪，寄出後唯讀。
 * 這個管道不支援、或連到還沒有這個功能的舊 server 時什麼都不顯示。
 */
export function ReplyFiles({ itemId, source, editable, refreshKey, onBusy }: { itemId: string; source: string; editable: boolean; refreshKey: string | number; onBusy?: (busy: boolean) => void }) {
  const { t } = useLocale();
  const [view, setView] = useState<IntakeReplyFilesView | null>(null);
  const [thumbs, setThumbs] = useState<Record<string, string>>({});
  const asked = useRef(new Set<string>());
  const alive = useRef(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  const load = useCallback(
    () =>
      intakeReplyFiles(itemId)
        .then((v) => {
          if (!alive.current) return;
          setView(v);
          for (const f of v.files.filter((x) => !x.rejected && x.mime.startsWith("image/") && !asked.current.has(x.id))) {
            asked.current.add(f.id);
            intakeReplyFileData(f.id)
              .then((u) => alive.current && setThumbs((m) => ({ ...m, [f.id]: u })))
              .catch(() => {});
          }
        })
        .catch((e) => {
          if (alive.current) setError(errText(e));
        }),
    [itemId],
  );
  useEffect(() => {
    void load();
  }, [load, refreshKey]);

  async function act(fn: () => Promise<void>) {
    setBusy(true);
    onBusy?.(true);
    setError(null);
    try {
      await fn();
    } catch (e) {
      if (alive.current) setError(errText(e));
    } finally {
      await load();
      if (alive.current) setBusy(false);
      onBusy?.(false);
    }
  }

  const add = (files: File[]) =>
    act(async () => {
      for (const f of files) {
        if (f.size > MAX_BYTES) throw new Error(t.intake_rfiles_too_big.replace("{name}", f.name));
        await intakeReplyFileAdd(itemId, f.name, await readBase64(f));
      }
    });

  // 清單讀不到時要看得到錯誤：否則人員會以為沒有附件就寄出。
  if (!view) return error ? <p role="alert" className="intake__error">{error}</p> : null;
  if (!view.supported || (!editable && view.files.length === 0)) return null;

  const note = (f: IntakeReplyFile) => (f.rejected ? t.intake_rfiles_rejected.replace("{why}", f.rejected) : f.origin === "ai" ? t.intake_rfiles_from_ai : t.intake_rfiles_from_staff);
  const imagesOnly = view.images_only || view.personal;
  const full = !!view.max_files && view.files.filter((f) => !f.rejected).length >= view.max_files;
  const hint = source === "line" ? t.intake_rfiles_hint_line.replace("{n}", String(view.max_files ?? 4)) : view.personal ? t.intake_rfiles_hint_personal : t.intake_rfiles_hint_channel;
  const addLabel = imagesOnly ? t.intake_rfiles_add_image : t.intake_rfiles_add;

  return (
    <section className="intake__block" aria-label={t.intake_rfiles_title}>
      <div className="intake__block-head">
        <h4 className="intake__block-title">{t.intake_rfiles_title}</h4>
        {editable && (
          <label className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" aria-disabled={busy || full}>
            {busy ? t.intake_rfiles_busy : addLabel}
            <input
              type="file"
              multiple
              hidden
              disabled={busy || full}
              accept={imagesOnly ? IMAGE_TYPES : undefined}
              aria-label={addLabel}
              onChange={(e) => {
                const files = Array.from(e.target.files ?? []);
                e.target.value = "";
                if (files.length) void add(files);
              }}
            />
          </label>
        )}
      </div>
      {editable && <p className="intake__meta intake__hint">{hint}</p>}
      {error && <p role="alert" className="intake__error">{error}</p>}
      {view.files.length > 0 && (
        <ul className="intake__files">
          {view.files.map((f) => (
            <li key={f.id} className={`intake__file ${f.rejected ? "intake__file--rejected" : ""}`}>
              <div className="intake__file-row">
                {thumbs[f.id] ? <img src={thumbs[f.id]} alt={f.display_name} className="intake__rfile-thumb" /> : <span className="intake__file-icon" aria-hidden>{f.rejected ? "⚠️" : "📄"}</span>}
                <span className="intake__file-name" title={f.display_name}>{f.display_name}</span>
                {!f.rejected && <span className="intake__meta">{size(f.size)}</span>}
                <span className="intake__meta intake__rfile-note">{note(f)}</span>
                {f.sent_at !== null && <span className="intake__meta">{t.intake_rfiles_sent}</span>}
                <span className="intake__file-actions">
                  {editable && f.sent_at === null && (
                    <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy} aria-label={`${t.intake_rfiles_remove} ${f.display_name}`} onClick={() => void act(() => intakeReplyFileRemove(f.id))}>
                      {t.intake_rfiles_remove}
                    </button>
                  )}
                </span>
              </div>
              {f.web_url && <div className="intake__rfile-url intake__meta">{f.web_url}</div>}
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
