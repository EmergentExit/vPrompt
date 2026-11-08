import type { LocalTierPref, TierSizes } from "../ipc";
import type { Strings } from "../i18n";

export const GPU_FULL_MIN_MIB = 7680;
export const GPU_SMALL_MIN_MIB = 4096;

/** Best setup the machine can run. */
export function bestTier(vramMib: number): Exclude<LocalTierPref, "auto"> {
  return vramMib >= GPU_FULL_MIN_MIB ? "gpu" : vramMib >= GPU_SMALL_MIN_MIB ? "gpu_small" : "cpu";
}

const gb = (bytes: number) => (bytes / (1024 * 1024 * 1024)).toFixed(1);
const vramGb = (mib: number) => (mib / 1024).toFixed(1);

/** VRAM-gated local setup choice. "auto" shows the best setup as selected. */
export default function TierPicker({
  t,
  vramMib,
  sizes,
  value,
  onChange,
}: {
  t: Strings;
  vramMib: number;
  sizes: TierSizes;
  value: LocalTierPref;
  onChange: (v: LocalTierPref) => void;
}) {
  const runnable = (p: LocalTierPref) =>
    p === "cpu" ||
    (p === "gpu" && vramMib >= GPU_FULL_MIN_MIB) ||
    (p === "gpu_small" && vramMib >= GPU_SMALL_MIN_MIB);
  // A stored choice that cannot run shows the best runnable one (the backend
  // uses the same fallback).
  const selected = value === "auto" || !runnable(value) ? bestTier(vramMib) : value;
  const opts = [
    {
      pref: "gpu" as const,
      label: t.tierGpu,
      desc: t.tierGpuFullDesc,
      vram: t.tierGpuFullVram,
      ok: vramMib >= GPU_FULL_MIN_MIB,
      why: t.tierNeeds8,
      bytes: sizes.gpu,
    },
    {
      pref: "gpu_small" as const,
      label: t.tierGpuSmall,
      desc: t.tierGpuSmallDesc,
      vram: t.tierGpuSmallVram,
      ok: vramMib >= GPU_SMALL_MIN_MIB,
      why: t.tierNeeds4,
      bytes: sizes.gpu_small,
    },
    {
      pref: "cpu" as const,
      label: t.tierCpu,
      desc: t.tierCpuDesc,
      vram: t.tierCpuVram,
      ok: true,
      why: "",
      bytes: sizes.cpu,
    },
  ];
  return (
    <div className="tier-picker">
      <label>{t.tierTitle}</label>
      <p className="muted small">{t.vramDetected(vramGb(vramMib))}</p>
      {opts.map((o) => (
        <label key={o.pref} className={"tier-option" + (o.ok ? "" : " disabled")}>
          <input
            type="radio"
            disabled={!o.ok}
            checked={selected === o.pref}
            onChange={() => onChange(o.pref)}
          />
          <span>
            <b>{o.label}</b> — {o.desc}
            <br />
            <span className="muted small">{o.vram}</span>
            {o.bytes > 0 && <span className="muted small"> · {t.tierDownload(gb(o.bytes))}</span>}
            {!o.ok && <span className="bad small"> · {o.why}</span>}
          </span>
        </label>
      ))}
    </div>
  );
}
