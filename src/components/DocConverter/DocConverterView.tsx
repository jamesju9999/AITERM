// src/components/DocConverter/DocConverterView.tsx
import React, { useState, useRef, useCallback, useEffect } from "react";
import { useNavigate } from "react-router-dom";
import { listen } from "@tauri-apps/api/event";
import { confirm, save } from "@tauri-apps/plugin-dialog";
import { listProviders, type ProviderInfo } from "../../ipc/provider";
import { aiChat, formatAiError } from "../../ipc/ai";
import { documentConvert, documentConvertPickFile } from "../../ipc/docConvert";
import { writeTextFile } from "../../ipc/fs";
import { getConfig } from "../../ipc/config";
import type { DocConvertEngine } from "../../ipc/config";
import { pythonEnvStatus, type PythonProfile } from "../../ipc/pythonEnv";
import { useLocale } from "../../contexts/LocaleContext";
import { ModelPickerButton } from "../ModelPickerButton";
import { usePythonEnvGate } from "../PythonEnv/usePythonEnvGate";
import { PythonEnvGate } from "../PythonEnv/PythonEnvGate";
import "./DocConverterView.css";

/** Extensions that need the on-demand audio profile (speech-to-text via
 *  markitdown[audio-transcription]). Images are deliberately NOT included:
 *  converter.py bypasses markitdown for images and calls the vision API
 *  itself, falling back to Pillow when there's no vision-capable provider —
 *  and Pillow already ships in doc_core. There is no markitdown[image]
 *  extra (it doesn't exist), so images never need a second profile. */
const AUDIO_EXTENSIONS = new Set(["mp3", "wav", "m4a", "flac"]);

/** Extensions anydoc converts natively — no Python needed at all. Mirrors
 *  ANYDOC_EXTENSIONS in src-tauri/src/document_convert/mod.rs; keep in sync
 *  if that list changes. */
const ANYDOC_EXTENSIONS = new Set([
  "doc", "docx", "docm", "odt", "pdf",
  "ppt", "pps", "pot", "pptx", "pptm", "ppsx", "ppsm",
  "rtf", "epub",
  "xls", "xlsx", "xlsm", "xlsb", "ods", "odp",
  "csv",
]);

function extOf(fileName: string): string {
  // The picker/drag-drop handlers hand back a full path, not a bare file
  // name — strip to the last path segment first so a dot in a directory
  // name (e.g. "/Users/me/v1.2/report") isn't mistaken for an extension.
  const base = fileName.split(/[\\/]/).pop() ?? fileName;
  const dot = base.lastIndexOf(".");
  return dot < 0 ? "" : base.slice(dot + 1).toLowerCase();
}

export function needsAudioProfile(fileName: string): boolean {
  return AUDIO_EXTENSIONS.has(extOf(fileName));
}

/** Whether this file needs the MarkItDown Python profile at all, given the
 *  current engine setting. `markitdown_only` always needs it; under `auto`,
 *  only files anydoc can't convert do. */
export function needsMarkItDownProfile(fileName: string, engine: DocConvertEngine): boolean {
  if (engine === "markitdown_only") return true;
  return !ANYDOC_EXTENSIONS.has(extOf(fileName));
}

interface ExtractState {
  fileName: string;
  rawText: string;
}

const CHUNK_SIZE = 3500;

const URL_RE = /https?:\/\/[^\s）)]+/g;

function renderErrorWithLinks(msg: string): React.ReactNode {
  const parts: React.ReactNode[] = [];
  let last = 0;
  let m: RegExpExecArray | null;
  URL_RE.lastIndex = 0;
  while ((m = URL_RE.exec(msg)) !== null) {
    if (m.index > last) parts.push(msg.slice(last, m.index));
    const url = m[0];
    parts.push(
      <a key={m.index} href={url} target="_blank" rel="noopener noreferrer"
        style={{ color: "inherit", textDecoration: "underline" }}>
        {url}
      </a>
    );
    last = m.index + url.length;
  }
  if (last < msg.length) parts.push(msg.slice(last));
  return parts;
}

const NORMALIZATION_SYSTEM_PROMPT = `你是資料字典格式化工具。將輸入的原始文字整理成結構化的 Markdown 格式。

每個資料表輸出：
## TABLE_NAME
一行說明（如果有）

| 欄位名 | 型別 | 說明 |
|--------|------|------|
| 欄位1 | 型別 | 說明文字 |

規則：
1. 每張表必須以 ## 開頭的標題行（## 表名）
2. 欄位資訊放在 3 欄 Markdown 表格（欄位名 | 型別 | 說明）
3. 如果原文件未提供型別，填入 -
4. 只輸出 Markdown，不要加解釋文字或開場白
5. 保留原始的資料表名稱和欄位名稱（不要翻譯）`;

export function DocConverterView({ isActive }: { isActive: boolean }) {
  const { t } = useLocale();
  const navigate = useNavigate();
  const [extractState, setExtractState] = useState<ExtractState | null>(null);
  const [extracting, setExtracting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [downloadSuccess, setDownloadSuccess] = useState<string | null>(null);
  const [providers, setProviders] = useState<ProviderInfo[]>([]);
  const [selectedProviderId, setSelectedProviderId] = useState("");
  const [mdOutput, setMdOutput] = useState<string>("");
  const [normalizing, setNormalizing] = useState(false);
  const [normalizeProgress, setNormalizeProgress] = useState<{ step: number; total: number } | null>(null);
  const stoppedRef = useRef(false);
  const pythonEnv = usePythonEnvGate();
  // Which profile the gate should retry: ensureProfile("doc_core") always
  // runs first, but a file needing audio support can fail on the second,
  // separate ensureProfile("doc_audio") call — the gate's retry/install
  // buttons must retry whichever one actually failed, not always doc_core
  // (which would already be installed and "succeed" without fixing anything).
  const [gateProfile, setGateProfile] = useState<PythonProfile>("doc_core");
  const [docConvertEngine, setDocConvertEngineState] = useState<DocConvertEngine>("auto");

  const processFilePath = useCallback(async (filePath: string) => {
    stoppedRef.current = true;
    setNormalizing(false);
    setNormalizeProgress(null);
    setError(null);
    setDownloadSuccess(null);
    setExtractState(null);
    setMdOutput("");
    setExtracting(true);

    if (needsMarkItDownProfile(filePath, docConvertEngine)) {
      setGateProfile("doc_core");
      const coreReady = await pythonEnv.ensureProfile("doc_core");
      if (!coreReady) { setExtracting(false); return; }

      if (needsAudioProfile(filePath)) {
        const status = await pythonEnvStatus().catch(() => null);
        const audioInstalled = status?.installed.includes("doc_audio") ?? false;
        if (!audioInstalled) {
          // Not a delete — this one installs something, so it keeps a neutral OK.
          if (!(await confirm(t.python_env_audio_prompt, {
            okLabel: t.common_confirm,
            cancelLabel: t.common_cancel,
          }))) { setExtracting(false); return; }
          setGateProfile("doc_audio");
          const audioReady = await pythonEnv.ensureProfile("doc_audio");
          if (!audioReady) { setExtracting(false); return; }
        }
      }
    }

    try {
      const markdown = await documentConvert(filePath, selectedProviderId || undefined);
      const fileName = filePath.split(/[\\/]/).pop() ?? filePath;
      setExtractState({ fileName, rawText: markdown });
    } catch (e) {
      setError(t.dc_extract_error(String(e)));
    } finally {
      setExtracting(false);
    }
  }, [selectedProviderId, pythonEnv.ensureProfile, t, docConvertEngine]);

  useEffect(() => {
    listProviders().then((list) => {
      setProviders(list);
      const def = list.find((p) => p.is_default);
      if (def) setSelectedProviderId(def.id);
    }).catch(console.error);
    getConfig().then((cfg) => setDocConvertEngineState(cfg.doc_convert_engine)).catch(console.error);
  }, []);

  // OS-level drag-drop (Tauri intercepts before the web DOM).
  // 視窗層級的事件每個分頁都收得到，只有目前顯示的分頁可以處理。
  useEffect(() => {
    if (!isActive) return;
    type DragDropPayload = { paths: string[]; position?: unknown };
    const unlisten = listen<DragDropPayload>("tauri://drag-drop", async (event) => {
      const paths = event.payload?.paths;
      if (!paths?.length) return;
      processFilePath(paths[0]);
    });
    return () => { unlisten.then((fn) => fn()); };
  }, [isActive, processFilePath]);

  const handleDropzoneClick = useCallback(async () => {
    const path = await documentConvertPickFile();
    if (path) processFilePath(path);
  }, [processFilePath]);

  const handleDrop = useCallback((e: React.DragEvent) => {
    e.preventDefault();
    // Web-level drag-drop: extract path from DataTransfer (works for some browsers/OS combos)
    // The OS-level event listener above handles the common case on Tauri.
    const item = e.dataTransfer.items[0];
    if (item?.kind === "file") {
      const file = item.getAsFile();
      if (file) {
        // Tauri exposes the real path on File objects in a web context
        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        const path: string | undefined = (file as any).path;
        if (path) processFilePath(path);
      }
    }
  }, [processFilePath]);

  const normalizeWithAi = useCallback(async () => {
    if (!extractState) return;
    stoppedRef.current = false;
    setError(null);
    setDownloadSuccess(null);
    setMdOutput("");
    setNormalizing(true);

    const text = extractState.rawText;
    const totalChunks = Math.ceil(text.length / CHUNK_SIZE);
    setNormalizeProgress({ step: 0, total: totalChunks });

    const parts: string[] = [];
    for (let i = 0; i < totalChunks; i++) {
      if (stoppedRef.current) break;
      setNormalizeProgress({ step: i + 1, total: totalChunks });
      const chunk = text.slice(i * CHUNK_SIZE, (i + 1) * CHUNK_SIZE);
      try {
        const aiResult = await aiChat(
          [{ role: "system" as const, content: NORMALIZATION_SYSTEM_PROMPT }, { role: "user" as const, content: chunk }],
          "docconverter",
          selectedProviderId || undefined,
        );
        parts.push((aiResult.content ?? "").trim());
      } catch (e) {
        const aiErr = typeof e === "object" && e !== null && "kind" in e
          ? formatAiError(e as import("../../ipc/ai").AiError)
          : String(e);
        setError(t.dc_normalize_error(i + 1, aiErr));
        break;
      }
    }

    setMdOutput(parts.join("\n\n"));
    setNormalizing(false);
    setNormalizeProgress(null);
  }, [extractState, selectedProviderId]);

  const saveMarkdown = useCallback(async (fileName: string, content: string) => {
    const path = await save({
      defaultPath: fileName,
      filters: [{ name: "Markdown", extensions: ["md"] }],
    });
    if (!path) return; // User cancelled the dialog.
    await writeTextFile(path, content);
    setDownloadSuccess(t.dc_download_success(fileName));
    setTimeout(() => setDownloadSuccess(null), 4000);
  }, [t]);

  const downloadMd = useCallback(() => {
    if (!mdOutput) return;
    const baseName = extractState?.fileName.replace(/\.[^.]+$/, "") ?? "schema";
    void saveMarkdown(`${baseName}.md`, mdOutput);
  }, [mdOutput, extractState, saveMarkdown]);

  const downloadRawMd = useCallback(() => {
    if (!extractState) return;
    const baseName = extractState.fileName.replace(/\.[^.]+$/, "");
    void saveMarkdown(`${baseName}.md`, extractState.rawText);
  }, [extractState, saveMarkdown]);

  return (
    <div className="doc-converter">
      <div className="doc-converter__header">
        <h2>📄 {t.dc_title}</h2>
        <p>{t.dc_subtitle}</p>
      </div>

      <div
        className="doc-converter__dropzone"
        onDragOver={(e) => e.preventDefault()}
        onDrop={handleDrop}
        onClick={handleDropzoneClick}
      >
        {extracting ? (
          <span className="doc-converter__extracting">
            <span className="doc-converter__spinner" aria-hidden="true">⟳</span>
            <span>{t.dc_extracting}</span>
          </span>
        ) : (
          <>
            <span className="doc-converter__dropzone-icon">📂</span>
            <span>{t.dc_dropzone_hint}</span>
            <span className="doc-converter__dropzone-hint">{t.dc_dropzone_formats}</span>
          </>
        )}
      </div>

      <PythonEnvGate
        state={pythonEnv.state}
        lines={pythonEnv.lines}
        error={pythonEnv.error}
        onInstall={() => pythonEnv.ensureProfile(gateProfile)}
        onRecheck={() => pythonEnv.ensureProfile(gateProfile)}
        onPickInterpreter={() => navigate("/settings", { state: { tab: "general" } })}
        onDismiss={pythonEnv.dismiss}
      />

      {error && (
        <div className="doc-converter__error" style={error.includes("\n") ? { whiteSpace: "pre-line" } : undefined}>
          {renderErrorWithLinks(error)}
        </div>
      )}

      {downloadSuccess && (
        <div className="doc-converter__success">{downloadSuccess}</div>
      )}

      <div className="doc-converter__toolbar">
        <span className="doc-converter__toolbar-label">{t.dc_model_label}</span>
        <ModelPickerButton
          providers={providers}
          selectedId={selectedProviderId}
          onChange={setSelectedProviderId}
        />
      </div>

      {extractState && (
        <div className="doc-converter__raw-preview">
          <div className="doc-converter__raw-header">
            {t.dc_detected(extractState.fileName, "Markdown", extractState.rawText.length)}
          </div>
        </div>
      )}

      {extractState && !normalizing && (
        <div className="doc-converter__actions">
          <button
            className="aiterm-btn aiterm-btn--primary"
            onClick={normalizeWithAi}
            disabled={!selectedProviderId}
          >
            {t.dc_normalize_btn}
          </button>
          <button
            className="aiterm-btn aiterm-btn--secondary"
            onClick={downloadRawMd}
          >
            {t.dc_download_raw_btn}
          </button>
          {mdOutput && (
            <button
              className="aiterm-btn aiterm-btn--secondary"
              onClick={downloadMd}
            >
              {t.dc_download_btn}
            </button>
          )}
        </div>
      )}

      {normalizing && (
        <div className="doc-converter__actions">
          <div className="doc-converter__progress">
            <span>⟳</span>
            <span>
              {t.dc_normalizing}
              {normalizeProgress && t.dc_normalizing_step(normalizeProgress.step, normalizeProgress.total)}
            </span>
          </div>
          <button
            className="aiterm-btn aiterm-btn--secondary"
            onClick={() => { stoppedRef.current = true; }}
          >
            {t.dc_stop_btn}
          </button>
        </div>
      )}

      {mdOutput && (
        <div className="doc-converter__preview">
          <div className="doc-converter__preview-header">
            <span className="doc-converter__preview-label">
              {t.dc_preview_label(mdOutput.length)}
            </span>
            <button
              className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm"
              onClick={downloadMd}
            >
              {t.dc_download_btn}
            </button>
          </div>
          <pre className="doc-converter__preview-box">{mdOutput}</pre>
        </div>
      )}
    </div>
  );
}
