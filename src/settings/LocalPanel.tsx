import { useCallback, useEffect, useState } from "react";
import { api, errText, useEvent } from "../ipc";
import type { LocalStatus } from "../ipc";
import type { Strings } from "../i18n";

/** Local tier status, plus the R2T2 license + download flow when files are missing. */
export default function LocalPanel({ t, offerDownload }: { t: Strings; offerDownload: boolean }) {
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

  // Only missing *models* can be downloaded; a missing llama-server is a setting.
  const needDownload = !!st && !!st.missing;
  useEffect(() => {
    if (offerDownload && needDownload && license === null) {
      api.r2t2License().then(setLicense).catch((e) => setErr(errText(e)));
    }
  }, [offerDownload, needDownload, license]);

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
      setErr(d.message);
    }
  });

  const accept = async () => {
    setErr("");
    setDl("running");
    try {
      await api.startDownload(true);
    } catch (e) {
      setDl("");
      setErr(errText(e));
    }
  };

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
      <div className="kv">
        <span>{t.localTier}</span>
        <b>
          {st.tier === "gpu" ? t.tierGpu : st.tier === "gpu_small" ? t.tierGpuSmall : t.tierCpu} · {st.llm}
        </b>
      </div>
      <div className="kv">
        <span />
        <span className={failed ? "bad" : st.ready ? "good" : ""}>
          {t[state] as string}
          {failed && serverMsg?.message ? `: ${serverMsg.message}` : ""}
        </span>
      </div>
      {st.missing && (
        <div className="kv">
          <span>{t.localMissing}</span>
          <span className="muted">{st.missing}</span>
        </div>
      )}
      {st.server_missing && (
        <div className="kv">
          <span />
          <span className="bad">
            {t.serverMissing}
            <br />
            <span className="muted small">{st.server_missing}</span>
          </span>
        </div>
      )}
      {offerDownload && needDownload && (
        <div className="license">
          <h3>{t.obLicenseTitle}</h3>
          <p className="muted">{t.obLicenseHelp}</p>
          <pre className="license-text">{license ?? t.loading}</pre>
          <button className="primary" disabled={!license || dl === "running" || st.downloading} onClick={accept}>
            {t.obAccept}
          </button>
          {Object.entries(prog).map(([file, p]) => (
            <div key={file} className="progress-row">
              <span>
                {file} {p.total ? `${Math.round((100 * p.done) / p.total)}%` : ""}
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
