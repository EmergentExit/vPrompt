import { useEffect, useState } from "react";
import { api, errText } from "../ipc";
import type { Strings } from "../i18n";

/** Masked key input; "Verify" validates against the backend and stores the key. */
export default function ApiKeyForm({ t, onVerified }: { t: Strings; onVerified?: () => void }) {
  const [key, setKey] = useState("");
  const [stored, setStored] = useState(false);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);

  useEffect(() => {
    api.hasApiKey().then(setStored).catch(() => {});
  }, []);

  const verify = async () => {
    setBusy(true);
    setMsg(null);
    try {
      await api.setApiKey(key);
      setKey("");
      setStored(true);
      setMsg({ ok: true, text: t.verified });
      onVerified?.();
    } catch (e) {
      setMsg({ ok: false, text: errText(e) });
    } finally {
      setBusy(false);
    }
  };

  return (
    <div>
      <div className="row">
        <input
          type="password"
          autoComplete="off"
          spellCheck={false}
          value={key}
          placeholder={stored ? t.apiKeyStored : t.apiKeyNone}
          onChange={(e) => setKey(e.target.value)}
          onKeyDown={(e) => e.key === "Enter" && key && !busy && verify()}
        />
        <button disabled={!key || busy} onClick={verify}>
          {t.verify}
        </button>
      </div>
      {msg && <p className={msg.ok ? "good" : "bad"}>{msg.text}</p>}
    </div>
  );
}
