import { useCallback, useEffect, useState } from "react";
import { api, errText, useEvent } from "../ipc";
import type { LocalStatus } from "../ipc";
import type { Strings } from "../i18n";
import { backendErrorText } from "../errors";

/**
 * Local tier status, plus the license + download flow when files are missing.
 * `compact` keeps only what the download decision needs (license, progress):
 * model names, ids and file paths never reach the UI.
 */
export default function LocalPanel({
  t,
  offerDownload,
  beforeDownload,
  compact = false,
}: {
  t: Strings;
  offerDownload: boolean;
  /** Persist pending settings (folders) before the download starts. */
  beforeDownload?: () => Promise<boolean>;
  compact?: boolean;
}) {
  const [st, setSt] = useState<LocalStatus | null>(null);
  const [serverMsg, setServerMsg] = useState<{ key: string; message: string } | null>(null);
  const [license, setLicense] = useState<string | null>(null);
  const [prog, setProg] = useState<Record<string, { done: number; total: number }>>({});
  const [dl, setDl] = useState<"" | "running" | "done" | "failed">("");
  const [err, setErr] = useState("");

  const refresh = useCallback(() => {
    api.localStatus().then(setSt).catch((e) => setErr(errText(e)));
  }, []);

  useEffect(() => {
    refresh();
    const id = setInterval(refresh, 3000);
    return () => clearInterval(id);
  }, [refresh]);

  // Missing models and the managed llama-server runtime are downloaded; a
  // llama-server folder set in Settings that lacks it is reported instead.
  const needDownload = !!st && st.missing !== null;
  // Asked once: a later download (another tier, the runtime) skips the license.
  const askLicense = !!st && !st.license_accepted;
  useEffect(() => {
    if (offerDownload && needDownload && askLicense && license === null) {
      api.r2t2License().then(setLicense).catch((e) => setErr(errText(e)));
    }
  }, [offerDownload, needDownload, askLicense, license]);

  useEvent("status", (s) => {
    setServerMsg(s);
    refresh();
  });
  useEvent("download", (d) => {
    if (d.state === "progress") {
      setDl("running");
      setProg((p) => ({ ...p, [d.file]: { done: d.done, total: d.total } }));
    } else if (d.state === "done") {
      setDl("done");
      refresh();
    } else {
      setDl("failed");
      setErr(backendErrorText(d.message, t, t.hotkeyUnavailableSave));
    }
  });

  const accept = async () => {
    setErr("");
    // The chosen models folder must be saved first: the backend reads it.
    if (beforeDownload && !(await beforeDownload())) return;
    setDl("running");
    try {
      await api.startDownload(askLicense);
    } catch (e) {
      setDl("");
      setErr(backendErrorText(e, t, t.hotkeyUnavailableSave));
    }
  };

  /** Functional labels: internal keys stay internal. */
  const fileLabel = (key: string) =>
    key === "server" ? t.modelRuntime : key === "llm_gguf" ? t.modelCleanup : t.modelSpeech;

  if (!st) return <p className="muted">{t.loading}</p>;

  let state: keyof Strings = "localState_idle";
  if (serverMsg?.key === "local_failed") state = "localState_failed";
  else if (st.downloading || dl === "running") state = "localState_downloading";
  else if (st.starting || serverMsg?.key === "local_starting") state = "localState_starting";
  else if (st.running || serverMsg?.key === "local_ready") state = "localState_ready";
  else if (st.ready) state = "localState_idle";

  const failed = state === "localState_failed";
  return (
    <div className="local-panel">
      {!compact && (
        <>
          <div className="kv">
            <span>{t.localTier}</span>
            <b>
              {st.tier === "gpu" ? t.tierGpu : st.tier === "gpu_small" ? t.tierGpuSmall : t.tierCpu}
            </b>
          </div>
          <div className="kv">
            <span>{t.modelsDir}</span>
            <span className="muted small">
              {st.models_dir}
              {st.models_dir_source === "dev" ? ` · ${t.modelsSource_dev}` : ""}
            </span>
          </div>
          <div className="kv">
            <span />
            <span className={failed ? "bad" : st.ready ? "good" : ""}>
              {t[state] as string}
              {failed && serverMsg?.message ? `: ${serverMsg.message}` : ""}
            </span>
          </div>
          {st.missing !== null && (
            <div className="kv">
              <span>{t.localMissingCount(st.missing)}</span>
            </div>
          )}
        </>
      )}
      {/* A llama-server folder set in Settings without it: tell the user. */}
      {st.server_missing && (
        <div className="kv">
          <span />
          <span className="bad">
            {st.server_install_hint ? t.serverBrewHint : t.serverMissing}
            <br />
            <span className="muted small">{st.server_missing}</span>
          </span>
        </div>
      )}
      {st.server_path && (
        <div className="kv">
          <span>{t.serverPathLabel}</span>
          <span className="muted small">{st.server_path}</span>
        </div>
      )}
      {offerDownload && needDownload && (
        <div className="license">
          {askLicense && (
            <>
              <h3>{t.obLicenseTitle}</h3>
              <p className="muted">{t.obLicenseHelp}</p>
              {/* Collapsed by default: the legal body names the model and must not
                  be visible during normal use. Uncontrolled = session-only state. */}
              <details className="license-details">
                <summary>{t.licenseShow}</summary>
                <pre className="license-text">{license ?? t.loading}</pre>
              </details>
            </>
          )}
          <button
            className="primary"
            disabled={(askLicense && !license) || dl === "running" || st.downloading}
            onClick={accept}
          >
            {askLicense ? t.obAccept : t.obDownload}
          </button>
          {Object.entries(prog).map(([file, p]) => (
            <div key={file} className="progress-row">
              <span>
                {fileLabel(file)} {p.total ? `${Math.round((100 * p.done) / p.total)}%` : ""}
              </span>
              <progress value={p.done} max={p.total || 1} />
            </div>
          ))}
          {dl === "done" && <p className="good">{t.obDownloadDone}</p>}
          {dl === "failed" && <p className="bad">{t.obDownloadFailed}</p>}
        </div>
      )}
      {err && <p className="bad">{err}</p>}
    </div>
  );
}
