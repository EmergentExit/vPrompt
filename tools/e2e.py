"""Self-contained 12-clip e2e: builds its own asr-bench worktrees, runs run_clip, removes them.

The fixtures (throwaway worktrees at asr-bench 7ecb6bd, prep.diff committed for s05-s08,
patch.diff applied uncommitted for s09-s12, sessions truncated before the second user message)
are created in a temp directory and removed in a finally block, including on errors.

Usage (local; start llama-server yourself with the app's GpuSmall args first):
  python tools/e2e.py --mode local --label run1
  python tools/e2e.py --mode local --clips s06,s08 --runs 2 --label probe
  set -a; . E:/项目/vText/asr-bench/.env; set +a
  python tools/e2e.py --mode cloud --label cloud

Options:
  --mode local|cloud        required (cloud needs OPENAI_API_KEY)
  --asr-url / --llm-url     local llama-server URLs (default 127.0.0.1:18080 / 18081)
  --label NAME              output directory name under target/e2e (default "e2e")
  --out DIR                 output directory (overrides --label)
  --clips s01,s02           subset of clips (default all 12)
  --runs N                  repeat the set N times on the same clip fixtures (default 1)
  --exe PATH                run_clip binary (default target/release/examples/run_clip.exe)
  --keep                    keep the temp worktrees and print the path (debugging)

Env: VPROMPT_ASR_BENCH (default E:\\项目\\vText\\asr-bench),
     VPROMPT_WAV_DIR (default E:\\项目\\vText\\test-audio).
The session JSONLs are the research logs under ~/.claude/projects; the session ids come from
asr-bench/results/session-7ecb6bd/<clip>-B/turn1.json.
"""
import argparse
import glob
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BENCH = Path(os.environ.get("VPROMPT_ASR_BENCH", r"E:\项目\vText\asr-bench"))
WAV_DIR = Path(os.environ.get("VPROMPT_WAV_DIR", r"E:\项目\vText\test-audio"))
BASE = "7ecb6bd"
CLIPS = [f"s{i:02d}" for i in range(1, 13)]
HOME = Path.home()


def run(cmd, cwd=None, check=True):
    r = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True, encoding="utf-8", errors="replace")
    if check and r.returncode:
        raise RuntimeError(f"command failed ({r.returncode}): {cmd}\n{r.stdout[-800:]}\n{r.stderr[-800:]}")
    return r


def is_plain_user(rec):
    if rec.get("type") != "user":
        return False
    c = rec.get("message", {}).get("content")
    if isinstance(c, str):
        return True
    if isinstance(c, list):
        return any(b.get("type") == "text" for b in c) and not any(b.get("type") == "tool_result" for b in c)
    return False


def names_of(task_md):
    first = Path(task_md).read_text(encoding="utf-8").splitlines()[0].strip()
    return [n.strip() for n in re.split(r"[,，、]", first.split(":", 1)[-1].split("：", 1)[-1]) if n.strip()]


def truncated_session(session_id, out):
    hits = sorted(glob.glob(str(HOME / ".claude" / "projects" / "*" / f"{session_id}.jsonl")))
    if not hits:
        raise RuntimeError(
            f"session {session_id} not found under ~/.claude/projects; the research session logs are required"
        )
    lines = Path(hits[0]).read_text(encoding="utf-8").splitlines()
    plain = [k for k, ln in enumerate(lines) if is_plain_user(json.loads(ln))]
    if len(plain) < 2:
        raise RuntimeError(f"session {hits[0]} has fewer than two plain user messages")
    cut = plain[1]
    Path(out).write_text("\n".join(lines[:cut]) + "\n", encoding="utf-8", newline="\n")
    return cut, len(lines)


def prepare(tmp, clips):
    """Create the throwaway worktrees + truncated sessions; return the meta dict."""
    meta = {}
    for t in clips:
        setup = BENCH / "ab-data-session" / "setup" / t
        wt = tmp / t
        run(["git", "worktree", "add", "--detach", str(wt), BASE], cwd=BENCH)
        prep = setup / "prep.diff"
        if prep.exists():
            run(["git", "apply", str(prep)], cwd=wt)
            run(["git", "-c", "user.name=me", "-c", "user.email=me@example.com", "commit", "-qam", "wip"], cwd=wt)
        if (setup / "files").is_dir():
            shutil.copytree(setup / "files", wt, dirs_exist_ok=True)
        patch = setup / "patch.diff"
        if patch.exists():
            run(["git", "apply", str(patch)], cwd=wt)
        sid = json.loads((BENCH / "results" / "session-7ecb6bd" / f"{t}-B" / "turn1.json").read_text(encoding="utf-8"))["session_id"]
        session = tmp / f"{t}.jsonl"
        kept, total = truncated_session(sid, session)
        term = setup / "terminal.log"
        meta[t] = {
            "session": str(session),
            "repo": str(wt),
            "names": ",".join(names_of(setup / "task.md")),
            "terminal": str(term) if term.exists() else "",
            "kept": f"{kept}/{total}",
        }
        print(t, "fixture ready", meta[t]["kept"], flush=True)
    return meta


def cleanup(tmp, clips):
    for t in clips:
        wt = tmp / t
        if wt.exists():
            run(["git", "worktree", "remove", "--force", str(wt)], cwd=BENCH, check=False)
    run(["git", "worktree", "prune"], cwd=BENCH, check=False)
    shutil.rmtree(tmp, ignore_errors=True)


def pct(xs, p):
    xs = sorted(xs)
    if not xs:
        return None
    k = (len(xs) - 1) * p
    lo, hi = int(k), min(int(k) + 1, len(xs) - 1)
    return xs[lo] + (xs[hi] - xs[lo]) * (k - lo)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--mode", choices=["local", "cloud"], required=True)
    ap.add_argument("--asr-url", default="http://127.0.0.1:18080")
    ap.add_argument("--llm-url", default="http://127.0.0.1:18081")
    ap.add_argument("--label", default="e2e")
    ap.add_argument("--out", default="")
    ap.add_argument("--clips", default=",".join(CLIPS))
    ap.add_argument("--runs", type=int, default=1)
    ap.add_argument("--exe", default=str(ROOT / "target" / "release" / "examples" / "run_clip.exe"))
    ap.add_argument("--keep", action="store_true")
    a = ap.parse_args()

    clips = [c.strip() for c in a.clips.split(",") if c.strip()]
    bad = [c for c in clips if c not in CLIPS]
    if bad:
        ap.error(f"unknown clips: {bad}")
    exe = Path(a.exe)
    if not exe.is_file():
        ap.error(f"run_clip not found at {exe}; build it with: cargo build --release --example run_clip -p vprompt-core")
    out = Path(a.out) if a.out else ROOT / "target" / "e2e" / a.label
    out.mkdir(parents=True, exist_ok=True)

    tmp = Path(tempfile.mkdtemp(prefix="vprompt-e2e-"))
    ok = False
    try:
        meta = prepare(tmp, clips)
        rows = {}
        for run_no in range(1, a.runs + 1):
            for t in clips:
                m = meta[t]
                cmd = [
                    str(exe), "--wav", str(WAV_DIR / f"{t}.wav"), "--mode", a.mode,
                    "--session", m["session"], "--repo", m["repo"], "--names", m["names"],
                    "--out", str(out / f"{t}.json"), "--raw-out", str(out / f"{t}.raw.json"),
                    "--prompt-out", str(out / f"{t}.prompt.json"),
                ]
                if m["terminal"]:
                    cmd += ["--terminal", m["terminal"]]
                if a.mode == "local":
                    cmd += ["--asr-url", a.asr_url, "--llm-url", a.llm_url]
                r = run(cmd, check=False)
                if r.returncode:
                    print(t, "run_clip failed:", r.stderr[-500:], flush=True)
                    continue
                row = json.loads((out / f"{t}.json").read_text(encoding="utf-8"))
                rows[f"r{run_no}_{t}"] = row
                print(t, "run", run_no, "fallback=", row["fallback"], "clean", row["t_clean_done"], "done", row["t_done"], flush=True)
        ok = len(rows) == len(clips) * a.runs
        nn = sum(len(r["names"]) for r in rows.values())
        ht = sum(len(r["hits_transcript"]) for r in rows.values())
        hc = sum(len(r["hits_clean"]) for r in rows.values())
        good = [r for r in rows.values() if not r["fallback"] and r["t_done"]]
        cl = [r["t_clean_done"] for r in good if r["t_clean_done"]]
        dn = [r["t_done"] for r in good]
        fb = sum(1 for r in rows.values() if r["fallback"])
        (out / "all.json").write_text(json.dumps(rows, ensure_ascii=False, indent=1), encoding="utf-8")
        print(f"clips {len(rows)} names {nn} transcript {ht} clean {hc} fallbacks {fb}")
        if cl:
            print(f"clean p50/p90 {pct(cl, .5):.2f}/{pct(cl, .9):.2f} done p50/p90 {pct(dn, .5):.2f}/{pct(dn, .9):.2f}")
        print("out", out)
        if not ok:
            sys.exit(1)
    finally:
        if a.keep:
            print("kept fixtures:", tmp, flush=True)
        else:
            cleanup(tmp, clips)


if __name__ == "__main__":
    main()
