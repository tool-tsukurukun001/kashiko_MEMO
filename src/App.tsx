import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  extractDeadlineFromTextNormalized,
  toHtmlDateValue,
} from "./deadline";
import "./App.css";

type Memo = {
  id: string;
  text: string;
  rawTranscript: string;
  audioFile: string | null;
  deadline: string | null;
  createdAt: string;
  updatedAt: string;
  deletedAt: string | null;
};

type DataDirInfo = {
  customDataDir: string | null;
  resolvedDataDir: string;
};

const DEVICE_KEY = "kashiko-memo-input-device";

type SpeechRecognitionCtor = new () => SpeechRecognition;

function getSpeechCtor(): SpeechRecognitionCtor | null {
  const w = window as unknown as {
    SpeechRecognition?: SpeechRecognitionCtor;
    webkitSpeechRecognition?: SpeechRecognitionCtor;
  };
  return w.SpeechRecognition ?? w.webkitSpeechRecognition ?? null;
}

/** Tauri ウィンドウでは Web Speech API が実質使えないので、ブラウザのみ有効化する。 */
function useBrowserSpeechInsteadOfVosk(): boolean {
  return !("__TAURI_INTERNALS__" in window);
}

function writeAscii(view: DataView, offset: number, s: string): void {
  for (let i = 0; i < s.length; i++)
    view.setUint8(offset + i, s.charCodeAt(i) & 0xff);
}

function encodeWavPcmMono16(samples: Float32Array, sampleRate: number): ArrayBuffer {
  const n = samples.length;
  const dataBytes = n * 2;
  const buf = new ArrayBuffer(44 + dataBytes);
  const dv = new DataView(buf);

  writeAscii(dv, 0, "RIFF");
  dv.setUint32(4, 36 + dataBytes, true);
  writeAscii(dv, 8, "WAVE");

  writeAscii(dv, 12, "fmt ");
  dv.setUint32(16, 16, true);
  dv.setUint16(20, 1, true);
  dv.setUint16(22, 1, true);
  dv.setUint32(24, sampleRate, true);
  dv.setUint32(28, sampleRate * 2, true);
  dv.setUint16(32, 2, true);
  dv.setUint16(34, 16, true);

  writeAscii(dv, 36, "data");
  dv.setUint32(40, dataBytes, true);

  let o = 44;
  for (let i = 0; i < n; i++, o += 2) {
    let s = samples[i];
    if (s < -1) s = -1;
    else if (s > 1) s = 1;
    const v = s < 0 ? Math.round(s * 32768) : Math.round(s * 32767);
    dv.setInt16(o, v, true);
  }

  return buf;
}

function arrayBufferToBase64(buffer: ArrayBuffer): string {
  const bytes = new Uint8Array(buffer);
  const chunk = 0x7000;
  let binary = "";
  for (let i = 0; i < bytes.length; i += chunk) {
    const slice = bytes.subarray(i, i + chunk);
    binary += String.fromCharCode.apply(
      null,
      slice as unknown as number[],
    );
  }
  return btoa(binary);
}

function mimeForSavedAudioFilename(name: string | null): string {
  const ext = name?.split(".").pop()?.toLowerCase() ?? "";
  switch (ext) {
    case "wav":
      return "audio/wav";
    case "webm":
      return "audio/webm";
    case "ogg":
      return "audio/ogg";
    case "mp4":
    case "m4a":
      return "audio/mp4";
    default:
      return "application/octet-stream";
  }
}

function blobUrlFromBase64Audio(base64: string, mimeType: string): string {
  const bin = atob(base64);
  const len = bin.length;
  const bytes = new Uint8Array(len);
  for (let i = 0; i < len; i++) bytes[i] = bin.charCodeAt(i);
  return URL.createObjectURL(new Blob([bytes], { type: mimeType }));
}

export default function App() {
  const [memos, setMemos] = useState<Memo[]>([]);
  const [dataInfo, setDataInfo] = useState<DataDirInfo | null>(null);
  const [trashOpen, setTrashOpen] = useState(false);
  const [recording, setRecording] = useState(false);
  const [banner, setBanner] = useState<string | null>(null);

  const [devices, setDevices] = useState<MediaDeviceInfo[]>([]);
  const [deviceId, setDeviceId] = useState<string>(() =>
    localStorage.getItem(DEVICE_KEY) ?? "",
  );

  const mediaStreamRef = useRef<MediaStream | null>(null);
  const wavCtxRef = useRef<AudioContext | null>(null);
  const wavProcessorRef = useRef<ScriptProcessorNode | null>(null);
  const wavSourceRef = useRef<MediaStreamAudioSourceNode | null>(null);
  const wavSinkRef = useRef<GainNode | null>(null);
  const wavChunksRef = useRef<Float32Array[]>([]);
  const wavSampleRateRef = useRef<number>(48_000);
  const recognitionRef = useRef<SpeechRecognition | null>(null);
  const transcriptPartsRef = useRef<string[]>([]);
  const menuRef = useRef<HTMLDetailsElement | null>(null);

  const refreshDataInfo = useCallback(async () => {
    const info = await invoke<DataDirInfo>("get_data_dir_info");
    setDataInfo(info);
  }, []);

  const refreshMemos = useCallback(async () => {
    const active = await invoke<Memo[]>("list_memos", { includeTrash: false });
    setMemos(active);
  }, []);

  const refreshTrashMemos = useCallback(async () => {
    const all = await invoke<Memo[]>("list_memos", { includeTrash: true });
    return all.filter((m) => m.deletedAt);
  }, []);

  const [trashMemos, setTrashMemos] = useState<Memo[]>([]);

  useEffect(() => {
    void refreshDataInfo();
    void refreshMemos();
    void invoke("prefetch_vosk_model").catch(() => {
      /* 初回はネット不要・失敗しても録音時に再試行 */
    });
    void (async () => {
      try {
        await navigator.mediaDevices.getUserMedia({ audio: true });
        const list = await navigator.mediaDevices.enumerateDevices();
        setDevices(list.filter((d) => d.kind === "audioinput"));
      } catch {
        setBanner(
          "マイクの利用許可が必要です。Windows の設定でマイクをオンにしてください。",
        );
      }
    })();
  }, [refreshDataInfo, refreshMemos]);

  useEffect(() => {
    if (deviceId) localStorage.setItem(DEVICE_KEY, deviceId);
    else localStorage.removeItem(DEVICE_KEY);
  }, [deviceId]);

  useEffect(() => {
    if (!trashOpen) return;
    void (async () => {
      setTrashMemos(await refreshTrashMemos());
    })();
  }, [trashOpen, refreshTrashMemos]);

  const leftColumn = useMemo(() => {
    const withDl = memos
      .filter((m) => m.deadline)
      .sort((a, b) => (a.deadline! < b.deadline! ? -1 : 1));
    return withDl;
  }, [memos]);

  const rightColumn = useMemo(() => {
    const noDl = memos
      .filter((m) => !m.deadline)
      .sort((a, b) => (a.updatedAt < b.updatedAt ? 1 : -1));
    return noDl;
  }, [memos]);

  const stopAllStreams = useCallback(() => {
    wavSourceRef.current?.disconnect();
    wavSourceRef.current = null;
    try {
      wavProcessorRef.current?.disconnect();
    } catch {
      /* ignore */
    }
    wavProcessorRef.current = null;
    wavSinkRef.current?.disconnect();
    wavSinkRef.current = null;
    if (wavCtxRef.current && wavCtxRef.current.state !== "closed") {
      void wavCtxRef.current.close();
    }
    wavCtxRef.current = null;
    wavChunksRef.current = [];

    mediaStreamRef.current?.getTracks().forEach((t) => t.stop());
    mediaStreamRef.current = null;
    try {
      recognitionRef.current?.stop();
    } catch {
      /* ignore */
    }
    recognitionRef.current = null;
  }, []);

  const finalizeRecording = useCallback(async () => {
    if (!wavCtxRef.current) {
      setBanner(
        "録音セッションがありません。『録音を開始』からやり直してください。",
      );
      setRecording(false);
      stopAllStreams();
      return;
    }

    await new Promise((r) => setTimeout(r, 150));

    wavSourceRef.current?.disconnect();
    wavSourceRef.current = null;

    try {
      wavProcessorRef.current?.disconnect();
    } catch {
      /* ignore */
    }
    wavProcessorRef.current = null;

    wavSinkRef.current?.disconnect();
    wavSinkRef.current = null;

    const pcmParts = wavChunksRef.current.slice();
    wavChunksRef.current = [];

    if (wavCtxRef.current.state !== "closed") {
      await wavCtxRef.current.close();
    }
    wavCtxRef.current = null;

    const sampleRate = wavSampleRateRef.current;

    stopAllStreams();

    const totalSamples = pcmParts.reduce((a, b) => a + b.length, 0);
    if (totalSamples === 0) {
      setBanner(
        "音声データがありません。マイクの許可とデバイスを確認し、数秒話してから保存してください。",
      );
      setRecording(false);
      return;
    }

    const samples = new Float32Array(totalSamples);
    {
      let o = 0;
      for (const part of pcmParts) {
        samples.set(part, o);
        o += part.length;
      }
    }

    const wavBuf = encodeWavPcmMono16(samples, sampleRate);
    const audioBase64 = arrayBufferToBase64(wavBuf);

    const webRaw = transcriptPartsRef.current.join(" ").trim();
    transcriptPartsRef.current = [];

    setBanner(
      "音声をテキスト化しています…（初回のみ日本語モデルの取得に時間がかかることがあります）",
    );
    let voskRaw = "";
    let backendErr: string | null = null;
    try {
      voskRaw = await invoke<string>("transcribe_audio_wav_base64", {
        audioBase64,
      });
    } catch (e) {
      backendErr = String(e);
      console.warn(backendErr);
    }

    const raw = (voskRaw.trim() || webRaw.trim()).trim();
    const { deadline: guessed, bodyText } = extractDeadlineFromTextNormalized(raw);
    const text = bodyText;

    if (!raw && backendErr && !webRaw) {
      setBanner(`オフライン認識に失敗しました。ネット接続を確認して再試行してください。${backendErr}`);
    } else {
      setBanner(null);
    }

    try {
      await invoke("save_new_memo", {
        input: {
          audioBase64,
          audioExtension: "wav",
          text: text || "（文字未検出）",
          rawTranscript: raw,
          deadline: guessed,
        },
      });
      await refreshMemos();
    } catch (e) {
      setBanner(`保存に失敗しました：${String(e)}`);
    } finally {
      setRecording(false);
    }
  }, [refreshMemos, stopAllStreams]);

  const startRecording = useCallback(async () => {
    setBanner(null);
    transcriptPartsRef.current = [];
    wavChunksRef.current = [];

    let stream: MediaStream;
    try {
      if (deviceId) {
        try {
          stream = await navigator.mediaDevices.getUserMedia({
            audio: { deviceId: { exact: deviceId } },
          });
        } catch {
          stream = await navigator.mediaDevices.getUserMedia({ audio: true });
        }
      } else {
        stream = await navigator.mediaDevices.getUserMedia({ audio: true });
      }
    } catch (e) {
      setBanner(`録音を開始できませんでした：${String(e)}`);
      return;
    }

    mediaStreamRef.current = stream;

    let audioCtx: AudioContext;
    try {
      audioCtx = new AudioContext();
    } catch (e) {
      stopAllStreams();
      setBanner(`オーディオを初期化できませんでした：${String(e)}`);
      return;
    }

    wavCtxRef.current = audioCtx;
    wavSampleRateRef.current = audioCtx.sampleRate;
    if (audioCtx.state === "suspended") {
      await audioCtx.resume();
    }

    let processor: ScriptProcessorNode;
    try {
      processor = audioCtx.createScriptProcessor(4096, 2, 2);
    } catch {
      stopAllStreams();
      setBanner(
        "この環境ではマイクの録音処理（ScriptProcessor）が使えません。",
      );
      return;
    }

    wavProcessorRef.current = processor;
    processor.onaudioprocess = (ev) => {
      const ib = ev.inputBuffer;
      const nc = ib.numberOfChannels;
      const len = ib.length;
      const mono = new Float32Array(len);
      if (nc >= 2) {
        const lch = ib.getChannelData(0);
        const rch = ib.getChannelData(1);
        for (let i = 0; i < len; i++) mono[i] = (lch[i] + rch[i]) * 0.5;
      } else {
        mono.set(ib.getChannelData(0));
      }
      wavChunksRef.current.push(mono);

      const ob = ev.outputBuffer;
      ob.getChannelData(0).fill(0);
      if (ob.numberOfChannels >= 2) ob.getChannelData(1).fill(0);
    };

    try {
      const source = audioCtx.createMediaStreamSource(stream);
      const sink = audioCtx.createGain();
      sink.gain.value = 0;
      wavSourceRef.current = source;
      wavSinkRef.current = sink;
      source.connect(processor);
      processor.connect(sink);
      sink.connect(audioCtx.destination);
    } catch (e) {
      stopAllStreams();
      setBanner(`マイク接続に失敗しました：${String(e)}`);
      return;
    }

    const Speech = useBrowserSpeechInsteadOfVosk() ? getSpeechCtor() : null;
    if (Speech) {
      const recognition = new Speech();
      recognition.lang = "ja-JP";
      recognition.continuous = true;
      recognition.interimResults = true;
      recognition.onresult = (ev: SpeechRecognitionEvent) => {
        for (let i = ev.resultIndex; i < ev.results.length; i++) {
          const r = ev.results[i];
          if (r.isFinal) transcriptPartsRef.current.push(r[0].transcript);
        }
      };
      recognition.onerror = () => {
        /* ネットワーク等でも録音は継続 */
      };
      try {
        recognition.start();
        recognitionRef.current = recognition;
      } catch {
        recognitionRef.current = null;
      }
    }

    setRecording(true);
  }, [deviceId, stopAllStreams]);

  const toggleRecording = useCallback(async () => {
    try {
      if (!recording) {
        await startRecording();
        return;
      }
      await finalizeRecording();
    } catch (e) {
      setBanner(`操作中にエラーが出ました：${String(e)}`);
      stopAllStreams();
      setRecording(false);
    }
  }, [recording, finalizeRecording, startRecording, stopAllStreams]);

  useEffect(() => {
    let unlisten: UnlistenFn | undefined;
    void (async () => {
      unlisten = await listen("recording-toggle", () => {
        void toggleRecording();
      });
    })();
    return () => {
      void unlisten?.();
    };
  }, [toggleRecording]);

  const patchMemo = async (id: string, patch: Record<string, unknown>) => {
    await invoke("update_memo", { id, patch });
    await refreshMemos();
  };

  const loadMemoPlaybackUrl = useCallback(async (memo: Memo) => {
    const b64 = await invoke<string>("read_memo_audio_base64", { id: memo.id });
    return blobUrlFromBase64Audio(b64, mimeForSavedAudioFilename(memo.audioFile));
  }, []);

  return (
    <div className="app-shell">
      <header className="topbar">
        <h1>かしこメモ</h1>
        <span className="pill">
          音声は標準の <strong>WAV</strong>
          で保存しアプリ内から再生できます。文字起こしは録音終了後に<strong>オフライン</strong>で行います（
          <a
            href="https://alphacephei.com/vosk/"
            target="_blank"
            rel="noopener noreferrer"
          >
            Vosk
          </a>{" "}
          日本語 small）。          初回のみインターネットから言語モデル（約 40MB）を自動取得し、
          キャッシュは OS のアプリデータ直下の <code>kashiko-memo/vosk/</code> に置かれます。
          手順：
          <strong>録音を開始</strong> → 話す →
          <strong>録音を終了して保存</strong>
        </span>
        {recording && <span className="pill rec">録音中…</span>}
        <div className="topbar-spacer" />
        <button
          type="button"
          className={recording ? "btn btn-danger" : "btn btn-primary"}
          onClick={() => void toggleRecording()}
        >
          {recording ? "録音を終了して保存" : "録音を開始"}
        </button>
        <details ref={menuRef} className="menu-dropdown">
          <summary className="btn btn-ghost">メニュー</summary>
          <div className="menu-panel" role="menu">
            <button
              type="button"
              onClick={() => {
                void invoke("open_data_folder");
                menuRef.current?.removeAttribute("open");
              }}
            >
              データフォルダを開く
            </button>
            <button
              type="button"
              onClick={async () => {
                const dir = await open({ directory: true, multiple: false });
                if (typeof dir === "string") {
                  await invoke("set_custom_data_directory", { path: dir });
                  await refreshDataInfo();
                  await refreshMemos();
                }
                menuRef.current?.removeAttribute("open");
              }}
            >
              保存先フォルダを変更…
            </button>
            <button
              type="button"
              onClick={async () => {
                await invoke("set_custom_data_directory", { path: null });
                await refreshDataInfo();
                await refreshMemos();
                menuRef.current?.removeAttribute("open");
              }}
            >
              保存先をデフォルトに戻す
            </button>
            <button
              type="button"
              onClick={() => {
                setTrashOpen((v) => !v);
                menuRef.current?.removeAttribute("open");
              }}
            >
              ゴミ箱
            </button>
          </div>
        </details>
      </header>

      {banner && <div className="error-banner">{banner}</div>}

      <div className="topbar" style={{ borderBottom: "none", paddingTop: 0 }}>
        <label className="field-label">
          録音デバイス
          <select
            value={deviceId}
            onChange={(e) => setDeviceId(e.target.value)}
          >
            <option value="">既定のマイク</option>
            {devices.map((d) => (
              <option key={d.deviceId} value={d.deviceId}>
                {d.label || `マイク (${d.deviceId.slice(0, 6)}…)`}
              </option>
            ))}
          </select>
        </label>
        {dataInfo && (
          <span className="path-hint" title={dataInfo.resolvedDataDir}>
            保存先: {dataInfo.resolvedDataDir}
          </span>
        )}
      </div>

      {!trashOpen && (
        <main className="board">
          <section className="col">
            <h2>期限あり（近い順）</h2>
            <div className="memo-list">
              {leftColumn.length === 0 && (
                <div className="empty">
                  期限付きのメモはありません（録音後に日付を付けると左に移動します）。
                </div>
              )}
              {leftColumn.map((m) => (
                <MemoCard
                  key={m.id}
                  memo={m}
                  patchMemo={patchMemo}
                  trashMemo={async (id) => {
                    await invoke("move_to_trash", { id });
                    await refreshMemos();
                  }}
                  loadMemoPlaybackUrl={loadMemoPlaybackUrl}
                />
              ))}
            </div>
          </section>
          <section className="col">
            <h2>期限なし</h2>
            <div className="memo-list">
              {rightColumn.length === 0 && (
                <div className="empty">
                  メモはまだありません。上部の「録音を開始」から録音してください。
                </div>
              )}
              {rightColumn.map((m) => (
                <MemoCard
                  key={m.id}
                  memo={m}
                  patchMemo={patchMemo}
                  trashMemo={async (id) => {
                    await invoke("move_to_trash", { id });
                    await refreshMemos();
                  }}
                  loadMemoPlaybackUrl={loadMemoPlaybackUrl}
                />
              ))}
            </div>
          </section>
        </main>
      )}

      {trashOpen && (
        <section className="trash-pane">
          <h2>ゴミ箱（30日経過で自動削除）</h2>
          <p className="path-hint">
            復元できるうちに、左／右の列へ戻せます。
          </p>
          <div className="memo-list">
            {trashMemos.length === 0 && (
              <div className="empty">ゴミ箱は空です。</div>
            )}
            {trashMemos.map((m) => (
              <div key={m.id} className="card">
                <div className="card-header">
                  <time dateTime={m.updatedAt}>
                    更新: {new Date(m.updatedAt).toLocaleString()}
                  </time>
                </div>
                <div style={{ whiteSpace: "pre-wrap" }}>{m.text}</div>
                <div className="row-actions">
                  <button
                    type="button"
                    className="btn"
                    onClick={async () => {
                      await invoke("restore_memo", { id: m.id });
                      setTrashMemos(await refreshTrashMemos());
                      await refreshMemos();
                    }}
                  >
                    復元
                  </button>
                  <button
                    type="button"
                    className="btn btn-danger"
                    onClick={async () => {
                      await invoke("delete_forever", { id: m.id });
                      setTrashMemos(await refreshTrashMemos());
                    }}
                  >
                    完全に削除
                  </button>
                </div>
              </div>
            ))}
          </div>
          <button
            type="button"
            className="btn"
            onClick={() => setTrashOpen(false)}
            style={{ marginTop: 12 }}
          >
            ボードに戻る
          </button>
        </section>
      )}
    </div>
  );
}

function stickyPreviewLine(raw: string, maxChars = 96): string {
  const normalized = raw.replace(/\r\n/g, "\n").trim();
  if (!normalized) return "（無題）";
  const line = normalized.split("\n")[0]?.trim() ?? "";
  const take = line || normalized.slice(0, maxChars).trim();
  if (take.length <= maxChars) return take || normalized.slice(0, maxChars);
  return `${take.slice(0, maxChars - 1)}…`;
}

function compactMonthDayFromYmd(ymd: string): string {
  const parts = ymd.trim().split("-");
  if (parts.length !== 3) return ymd;
  const m = Number.parseInt(parts[1], 10);
  const d = Number.parseInt(parts[2], 10);
  if (!m || !d) return ymd;
  return `${m}/${d}`;
}

function compactMonthDayFromIso(iso: string): string {
  const dt = new Date(iso);
  if (Number.isNaN(dt.getTime())) return "—";
  return `${dt.getMonth() + 1}/${dt.getDate()}`;
}

/** 折りたたみ左の見出し。「期限なし」のとき録音日 (= updatedAt が今日になりがち) を出さない。 */
function stickCollapsedStamp(memo: Memo): {
  stamp: string;
  mutedStamp: boolean;
  stampHover?: string;
} {
  if (memo.deadline?.trim()) {
    const d = memo.deadline!.trim();
    return {
      stamp: compactMonthDayFromYmd(d),
      mutedStamp: false,
    };
  }

  return {
    stamp: "\u2014",
    mutedStamp: true,
    stampHover: `期限まだ無し／更新した日は ${compactMonthDayFromIso(memo.updatedAt)}`,
  };
}

function MemoCard({
  memo,
  patchMemo,
  trashMemo,
  loadMemoPlaybackUrl,
}: {
  memo: Memo;
  patchMemo: (id: string, patch: Record<string, unknown>) => Promise<void>;
  trashMemo: (id: string) => Promise<void>;
  loadMemoPlaybackUrl: (m: Memo) => Promise<string>;
}) {
  const [expanded, setExpanded] = useState(false);
  const [audioSrc, setAudioSrc] = useState<string | null>(null);
  const [text, setText] = useState(memo.text);

  useEffect(() => {
    setText(memo.text);
  }, [memo.text, memo.id]);

  useEffect(() => {
    if (!expanded || !memo.audioFile) {
      setAudioSrc((prev) => {
        if (prev) URL.revokeObjectURL(prev);
        return null;
      });
      return undefined;
    }

    let cancelled = false;

    void (async () => {
      try {
        const url = await loadMemoPlaybackUrl(memo);
        if (cancelled) {
          URL.revokeObjectURL(url);
          return;
        }
        setAudioSrc(url);
      } catch {
        if (!cancelled) setAudioSrc(null);
      }
    })();

    return () => {
      cancelled = true;
      setAudioSrc((prev) => {
        if (prev) URL.revokeObjectURL(prev);
        return null;
      });
    };
  }, [expanded, memo.id, memo.audioFile, loadMemoPlaybackUrl]);

  const preview = stickyPreviewLine(memo.text);
  const st = stickCollapsedStamp(memo);
  const ariaDate = memo.deadline?.trim()
    ? `期限 ${st.stamp}`
    : "期限なし";

  if (!expanded) {
    return (
      <article className="card memo-stick-collapsed-root">
        <button
          type="button"
          className="memo-stick-hit"
          aria-expanded={false}
          aria-label={`開く ${ariaDate}\u3000${preview}`}
          title={st.stampHover}
          onClick={() => setExpanded(true)}
        >
          <span
            className={
              memo.deadline ? "memo-stick-bar memo-stick-bar--due" : "memo-stick-bar"
            }
            aria-hidden
          />
          <span className="memo-stick-compact memo-stick-compact--single">
            <span className="memo-stick-single-line">
              <span
                className={
                  st.mutedStamp
                    ? "memo-stick-md memo-stick-md--nodue"
                    : "memo-stick-md"
                }
              >
                {st.stamp}
              </span>
              <span className="memo-stick-iwsp" aria-hidden>
                &#x3000;
              </span>
              <span className="memo-stick-title-inline">{preview}</span>
            </span>
          </span>
        </button>
      </article>
    );
  }

  return (
    <article className="card memo-stick-expanded">
      <div className="memo-stick-openhead">
        <button
          type="button"
          className="btn btn-ghost"
          onClick={() => setExpanded(false)}
        >
          しまう
        </button>
        <time dateTime={memo.updatedAt}>
          更新: {new Date(memo.updatedAt).toLocaleString()}
        </time>
      </div>
      <textarea
        className="memo-text memo-text--expanded"
        value={text}
        onChange={(e) => setText(e.target.value)}
        onBlur={() => {
          if (text !== memo.text)
            void patchMemo(memo.id, { text });
        }}
      />
      {memo.rawTranscript && (
        <div className="raw-hint">文字起こし（生）: {memo.rawTranscript}</div>
      )}
      <div className="row-actions">
        <label className="field-label">
          期限
          <input
            key={`${memo.id}-dl:${memo.deadline ?? ""}`}
            type="date"
            className="deadline-input"
            value={toHtmlDateValue(memo.deadline)}
            onChange={(e) => {
              const v = e.target.value;
              if (!v) void patchMemo(memo.id, { clearDeadline: true });
              else void patchMemo(memo.id, { deadline: v });
            }}
          />
        </label>
        {memo.deadline ? (
          <button
            type="button"
            className="btn btn-ghost"
            onClick={() => void patchMemo(memo.id, { clearDeadline: true })}
          >
            期限を外して右へ
          </button>
        ) : (
          <span className="path-hint">
            日付入力で期限付与（未入力ではピッカー側がほぼ必ず当日を強調します）
          </span>
        )}
        <button
          type="button"
          className="btn btn-ghost"
          onClick={() => void trashMemo(memo.id)}
        >
          ゴミ箱へ
        </button>
      </div>
      {audioSrc && (
        <audio controls src={audioSrc} preload="metadata" />
      )}
    </article>
  );
}
