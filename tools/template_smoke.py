"""Smoke test of the per-app templates against real models (no ASR: --text bypass).

  set -a; . E:/项目/vText/asr-bench/.env; set +a
  python tools/template_smoke.py --mode cloud|local [--llm-url http://127.0.0.1:18081] [--out target/templates-smoke/x.json]
For local, start llama-server yourself with the app's GpuSmall LLM args first.
"""
import argparse, json, subprocess, sys, pathlib, os

CASES = [
 ("email-1", "email", "zh", "老师您好我是选您数据结构课的学生我想问一下这周五交的作业能不能延期到下周一因为我这周发烧了在医院挂了两天水落了一些进度"),
 ("email-2", "email", "en", "hi um I wanted to reply to the recruiter about the backend role uh I'm interested and I'm free for a call on Thursday afternoon or anytime Friday could you send me the job description before that"),
 ("piazza-1", "piazza", "en", "so I'm working on homework three question two and my recursive function keeps returning none instead of the list I checked the base case and I added print statements but it only prints once why does it return none"),
 ("piazza-2", "piazza", "zh", "我想问一下今天课上讲的那个快速排序的最坏情况，为什么已经排好序的数组会是最坏情况，是因为 pivot 总是选第一个吗，如果随机选 pivot 还会这样吗"),
 ("teams-1", "teams", "zh", "嗯跟 Mike 说一下我今天早上会晚十分钟到站会前面的你们先开始"),
 ("teams-2", "teams", "en", "hey Sarah could you take a look at my pull request when you get a chance it's the one that fixes the login timeout thanks"),
 ("linkedin-1", "linkedin", "en", "I'm excited to share that I just finished my capstone project a voice to text desktop app built in Rust it was a lot of late nights but I learned so much about on-device models and I'm grateful to my teammates"),
 ("linkedin-2", "linkedin", "zh", "给 David Chen 发个私信我看到他在做推理引擎的优化我也对这方面很感兴趣想跟他联系一下交流交流"),
 ("agent-1", "agent", "zh", "帮我看一下 tools 里的 e2e 脚本，改完跑一下测试，有挂的告诉我"),
 ("agent-2", "agent", "en", "look at the pipeline module and add a retry when the stream fails then run the tests and tell me which ones break"),
]

def run(exe, mode, llm_url, cid, tpl, lang, text, switch=None):
    cmd = [exe, "--mode", mode, "--text", text, "--template", tpl, "--lang", lang]
    if mode == "local": cmd += ["--asr-url", "http://127.0.0.1:1", "--llm-url", llm_url]
    if switch: cmd += ["--switch-lang", switch]
    p = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8")
    try: d = json.loads(p.stdout)
    except Exception: d = {"failed": "no json", "stderr": p.stderr[-500:]}
    d.update(case=cid, template=tpl, lang=lang, text=text, switch=switch)
    return d

if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--mode", required=True)
    ap.add_argument("--llm-url", default="http://127.0.0.1:18081")
    ap.add_argument("--out", required=True)
    ap.add_argument("--exe", default="target/release/examples/run_clip.exe")
    ap.add_argument("--only", default="")
    a = ap.parse_args(); a.exe = os.path.abspath(a.exe)
    res = []
    for cid, tpl, lang, text in CASES:
        if a.only and cid not in a.only.split(","): continue
        opp = "en" if lang == "zh" else "zh"
        res.append(run(a.exe, a.mode, a.llm_url, cid, tpl, lang, text))
        if tpl != "agent":
            res.append(run(a.exe, a.mode, a.llm_url, cid + "-sw", tpl, lang, text, switch=opp))
        print(cid, "done", file=sys.stderr)
    pathlib.Path(a.out).parent.mkdir(parents=True, exist_ok=True)
    json.dump(res, open(a.out, "w", encoding="utf-8"), ensure_ascii=False, indent=1)
