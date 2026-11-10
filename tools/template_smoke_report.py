"""Heuristic checks over template_smoke.py results -> markdown table. Usage: template_smoke_report.py in.json [more.json]"""
import json, re, sys

ALLOW = set("subject hi dear hello hey best regards thank thanks background what i question your name sincerely".split())

def cjk(s): return sum('\u4e00' <= c <= '\u9fff' for c in s)
def latin_words(s): return re.findall(r"[A-Za-z]+", s)

def lang_ok(out, lang):
    letters = cjk(out) + sum(len(w) for w in latin_words(out))
    r = cjk(out) / max(letters, 1)
    return r > 0.3 if lang == "zh" else r < 0.05

def shape_ok(tpl, out):
    lines = [l for l in out.split("\n") if l.strip()]
    low = out.lower()
    if tpl == "email":
        return (re.match(r"\s*(subject:|主题[:：])", low) is not None and len(lines) >= 4
                and re.search(r"\[(your name|你的名字)\]|\[.*name.*\]", low) is not None)
    if tpl == "piazza":
        has = ("background" in low or "背景" in out) and ("question" in low or "问题" in out)
        first = lines[0].strip().lower() if lines else ""
        heads = r"(background|what i tried|question|背景|我尝试过的|问题)"
        empty = re.search(r"(?im)^" + heads + r"\s*\n\s*\n\s*" + heads + r"\s*$", out) is not None
        return has and not empty and first not in ("background", "背景", "question", "问题") and "无" not in [l.strip() for l in lines]
    if tpl == "teams":
        return len(lines) <= 4 and len(out) < 300 and not re.search(r"subject|主题", low) and "regards" not in low
    if tpl == "linkedin":
        return len(out) > 40
    if tpl == "agent":
        return "##" in out
    return True

NUMW = {"one": "1", "two": "2", "three": "3", "four": "4", "five": "5", "ten": "10", "twenty": "20"}

def invented(text, out, translated, tpl):
    """Digits not in the source (list numbers and spelled-out numbers excepted); capitalised
    words not in the source (only when the output is not a translation; sentence starts excepted)."""
    if tpl == "agent":
        return [], []
    body = "\n".join(re.sub(r"^\s*\d+[.、)]\s*", "", l) for l in out.split("\n"))
    src_nums = set(re.findall(r"\d+", text)) | {v for k, v in NUMW.items() if re.search(r"\b" + k + r"\b", text.lower())}
    bad = [n for n in re.findall(r"\d+", body) if n not in src_nums]
    names = []
    if not translated:
        src = text.lower()
        for m in re.finditer(r"\b[A-Z][a-z]+\b", body):
            w = m.group(0)
            before = body[:m.start()].rstrip(" ")
            if before == "" or before[-1] in ".!?:\n,":
                continue  # sentence/line start
            if w.lower() not in ALLOW and w.lower() not in src:
                names.append(w)
    return bad, names

def main():
    rows = []
    for f in sys.argv[1:]:
        for d in json.load(open(f, encoding="utf-8")):
            sw = d.get("switched")
            lang = d["lang"]
            if sw:
                out, olang, t = sw["result"], sw["lang"].lower(), sw["secs"]
            else:
                out, olang, t = d.get("structured") or "", lang, d.get("t_done") or 0
            is_json = d.get("fallback") is None and not d.get("failed") and bool(out)
            if sw: is_json = bool(out) and not sw.get("error")
            tpl = d["template"]
            shp = shape_ok(tpl, out) if is_json else False
            lg = lang_ok(out, olang) if is_json else False
            bad, names = invented(d["text"], out, bool(sw), tpl) if is_json else ([], [])
            clean = d.get("clean", "")
            norm = lambda s: re.sub(r"[\W_]+", "", s.lower())
            a, b = set(norm(d["text"])), set(norm(clean))
            keep = len(a & b) / max(len(a), 1) > 0.8 if clean else False
            rows.append((d["case"] + ("→" + olang if sw else ""), is_json, shp, lg, not bad and not names, keep, t, bad + names))
    print("| case | JSON | shape | lang | no-invent | clean | secs | flagged |\n|---|---|---|---|---|---|---|---|")
    mk = lambda b: "ok" if b else "FAIL"
    for r in rows:
        print(f"| {r[0]} | {mk(r[1])} | {mk(r[2])} | {mk(r[3])} | {mk(r[4])} | {mk(r[5])} | {r[6]:.1f} | {' '.join(r[7])} |")
    n = len(rows)
    print(f"\npass all checks: {sum(all(r[1:6]) for r in rows)}/{n}")
main()
