import { useState } from "react";
import { api, errText } from "../ipc";
import type { Strings } from "../i18n";

/**
 * A folder text field with a native "Browse…" picker. Empty = the default
 * folder (shown as the placeholder and the resolved path).
 */
export default function FolderField({
  label,
  value,
  resolved,
  hint,
  onChange,
  t,
}: {
  label: string;
  value: string | null;
  resolved: string;
  hint?: string;
  onChange: (v: string | null) => void;
  t: Strings;
}) {
  const [err, setErr] = useState("");
  const browse = async () => {
    setErr("");
    try {
      const picked = await api.pickFolder(label, value || resolved);
      if (picked) onChange(picked);
    } catch (e) {
      setErr(errText(e));
    }
  };
  return (
    <div className="folder-field">
      <label className="muted small">{label}</label>
      <div className="row">
        <input
          value={value ?? ""}
          placeholder={resolved}
          onChange={(e) => onChange(e.target.value === "" ? null : e.target.value)}
        />
        <button type="button" onClick={browse}>
          {t.browse}
        </button>
        {value && (
          <button type="button" onClick={() => onChange(null)}>
            {t.useDefault}
          </button>
        )}
      </div>
      <p className="muted small">
        {t.currentPath}: {resolved}
      </p>
      {hint && <p className="muted small">{hint}</p>}
      {err && <p className="bad small">{err}</p>}
    </div>
  );
}
