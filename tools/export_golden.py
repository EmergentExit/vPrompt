"""Export golden test data from asr-bench into crates/vprompt-core/tests/golden/<section>.json.

Usage:
    E:\\项目\\vText\\asr-bench\\.venv\\Scripts\\python tools\\export_golden.py --asr-bench E:\\项目\\vText\\asr-bench

The Rust crate ports asr-bench logic; these files are the oracle. Output is deterministic
(stable order, UTF-8, LF), so re-running must not change git status.
"""
from __future__ import annotations

import argparse
import json
import re
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
GOLDEN = ROOT / "crates" / "vprompt-core" / "tests" / "golden"


# ---------------------------------------------------------------- helpers

def write_json(name: str, data) -> None:
    GOLDEN.mkdir(parents=True, exist_ok=True)
    text = json.dumps(data, ensure_ascii=False, indent=1, sort_keys=True) + "\n"
    (GOLDEN / name).write_bytes(text.encode("utf-8"))
    n = len(data) if isinstance(data, list) else "-"
    print(f"{name}: {n} cases")


def read_paragraphs(path: Path) -> list[str]:
    """Spoken paragraphs of a 朗读稿.md: the lines under each '### id' header."""
    out, active = [], False
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if line.startswith("### "):
            active = True
        elif line.startswith("#") or not line:
            continue
        elif active:
            out.append(line)
    return out


def clauses(paragraphs: list[str]) -> list[str]:
    out = []
    for p in paragraphs:
        out += [c.strip() for c in re.split(r"(?<=[。！？])", p) if len(c.strip()) >= 6]
    return out


def read_vocab(path: Path) -> list[str]:
    return [ln.strip() for ln in path.read_text(encoding="utf-8").splitlines()
            if ln.strip() and not ln.startswith("#")]


def uniq(xs):
    return list(dict.fromkeys(xs))


# ---------------------------------------------------------------- literal inputs

RULE_EXTRAS = [
    # asr-bench tests/test_rules.py
    "改一下pipeline点py", "UTF杠八", "extract 下划线 symbols", "U T F", "快一点吧",
    # more spoken-symbol habits
    "打开 config 点 toml", "看一下 foo.bar 点 baz", "open main 点 rs 文件", "a 点 b 点 c",
    "load 下划线 clips 和 cache 下划线 key", "my 下横线 name", "src 下斜杠 lib 点 rs", "src 斜杠 lib 斜杠 main 点 rs",
    "tree 杠 sitter", "tree 横杠 sitter", "gpt 减号 4o", "x 杠 一", "杠杆原理", "3 杠 5",
    "python 三点十二", "版本 v 一点二点三", "v 零 点 九", "Python 3 点 12", "node 杠 v 二十", "UTF 杠 八 和 gbk",
    "a 点", "点 b", "a点", "点b", "a . b", "a.b", "e.g. 这样", "1 点 5 倍", "1点5", "一点点", "有一点问题",
    "U T F 杠 八", "a b c", "I O 错误", "A B 测试", "use S T D 库", "x y1", "a b 中文 c d", "中文 a b", "a b中文",
    "OK I O", "ab c d", "a b cd", "a  b", "a b  c", "Z", "_ a b", "a b _", "a b c d e f g",
    "pipeline 点 py 里面的 load 下划线 clips", "把 radix 点 config 点 ts 改一下", "foo点Bar杠baz",
    "ＡＢＣ 点 py", "三点一四", "零点五", "V二", "v2 点 零", "-一二三", ".五", "v一 v二 V三",
]

NORMALIZE_EXTRAS = [
    # asr-bench tests/test_normalize.py
    "把 `useEffect` 改一下，OK？", "ＡＰＩ 測試", "嗯那个就是 um 修 bug umbrella", "  a \n\t b ",
    "修复 useeffect 的 bug 3 秒", "跑test", "我um想", "umbrella", "foo.um", "um.bar", "foo_um", "foo-um-bar", "um-",
    "-um", "a um b", "Um, uh... ER", "ER.bar", "foo.er", "uh/er", "uh.", ".uh",
    # variants
    "臺灣的軟體開發者說：「這個程式碼有問題」", "資料庫連線逾時，請檢查設定", "後面的發展", "乾淨的乾燥", "幹部幹活",
    "ＵＴＦ－８　和　ＧＢＫ", "Ｈｅｌｌｏ，ｗｏｒｌｄ！", "ﬁnal ﬂow ①②③ ㎏", "Straße STRASSE İstanbul ΣΑΣ",
    "pipeline.py:42: in load_clips", "src/auth/authCheck.ts, line 3", "foo_bar-baz.qux", "a.b.c.d", "a..b", "a._b", "_a_",
    "喂？！…… 好的～", "$100 + 20% = ¥5", "`code` and ``more``", "emoji 😀 test", "tab\there", "\x1c中间\x1d", "\u3000全角空格\u3000",
    "", " ", "嗯", "那个就是", "就是说 那个 嗯", "就是说", "就是", "啊哦额呃", "um", "Um Uh Er",
    "C++ 和 C# 以及 .NET", "100% 完成", "x = y * 2", "http://example.com/a_b?c=d", "name@example.com",
    "《标题》（括号）【方括号】", "ｆｕｌｌ－ｗｉｄｔｈ ｓｙｍｂｏｌ", "ǅ ǈ", "10,000.50", "1/2 and 3-4",
]
FILLERS_SETS = {
    "config": None,  # filled from config.toml
    "test": ["嗯", "那个", "就是", "um"],
    "none": [],
    "tricky": ["", "Um", "ER", "就是说", "就是", "a", "x.y"],
}

PHONETIC_EXTRAS = [
    "Claude", "克劳德", "Zustand", "祖斯坦德", "useEffect", "use effect", "Claude Code", "cloud code", "tracing", "tracking",
    "userId", "Tauri", "UI", "tower", "extract_symbols", "extract symbols", "AppError", "app error", "DATABASE_URL",
    "database-url", "PostgreSQL", "postgresql", "可乐的", "我想喝可乐的", "", "a", "ab", "123", "v2", "HTTP2Client",
    "XMLHttpRequest", "getHTTPResponse", "snake_case_name", "kebab-case-name", "iPhone", "macOS", "OAuth2", "Node.js",
    "pnpm", "npm", "Wi-Fi", "写一个函数", "你好世界", "测试一下", "嗯", "一二三", "中文abc混合", "ＡＰＩ", "résumé", "ÄÖÜ",
    "Knight", "Wright", "Psychology", "Phone", "Thomas", "Xavier", "Chrome", "Schedule", "Which", "Ghost", "Gnome",
    "Science", "Cite", "Cat", "Judge", "Aeon", "Hour", "Mnemonic", "Wrap", "Dumb", "Bomb", "Queue", "Czar", "Ship",
    "Station", "Nation", "Tough", "Though", "Laugh", "Night", "Sign", "Signal", "Matthew", "Beautiful",
]

MATCHER_EXTRAS = [  # (text, vocab) from asr-bench tests/test_phoneme.py plus variations
    ("让cloud code帮我改", ["Claude Code"]),
    ("我想喝可乐的", ["Claude"]),
    ("用祖斯坦德存状态", ["Zustand"]),
    ("加上tracking日志", ["tracing"]),
    ("把userId传进去", ["userId"]),
    ("tower 的 UI", ["Tauri", "UI"]),
    ("cloud，code", ["Claude Code"]),
    ("调用extract symbols，统一用app error，检查database-url", ["extract_symbols", "AppError", "DATABASE_URL"]),
    ("连postgresql", ["PostgreSQL"]),
    ("写一个 extract-杠symbols 函数", ["extract_symbols"]),
    ("用 cloud code 和 co decks 一起改", ["Claude Code", "Codex"]),
    ("用 tory 写桌面应用", ["Tauri", "Zustand"]),
    ("mem cash 和 story book", ["Memcached", "Storybook", "nginx"]),
    ("", ["Tauri"]),
    ("cloud code", []),
    ("克劳德 code 帮我看看", ["Claude Code", "Claude"]),
    ("use state 和 use memo", ["useState", "useMemo", "useEffect"]),
    ("看一下 pipe line 点 py", ["pipeline.py", "pipeline"]),
]

JOIN_EXTRAS = [  # (text, vocab) from asr-bench tests/test_phoneme.py
    ("写一个 extract-杠symbols函数", ["extract_symbols", "load_clips", "cache_key", "useEffect", "tree-sitter"]),
    ("load - clips 会报错", ["extract_symbols", "load_clips", "cache_key", "useEffect", "tree-sitter"]),
    ("那个 use effect 里面", ["extract_symbols", "load_clips", "cache_key", "useEffect", "tree-sitter"]),
    ("Cache Key 排序", ["extract_symbols", "load_clips", "cache_key", "useEffect", "tree-sitter"]),
    ("用 tree sitter 抽", ["extract_symbols", "load_clips", "cache_key", "useEffect", "tree-sitter"]),
    ("cache 和 key 是两个东西", ["cache_key", "load_clips"]),
    ("load the clips", ["cache_key", "load_clips"]),
    ("cache_key 已经对了", ["cache_key", "load_clips"]),
    ("mycache key", ["cache_key", "load_clips"]),
    ("load 下划线 clips 然后 cache 杠 key", ["cache_key", "load_clips", "CacheKey"]),
    ("a b c d e", ["abcde", "abcd", "ab cd"]),
    ("use Effect use State", ["useEffect", "useState"]),
    ("", ["cache_key"]),
    ("anything", []),
    ("Claude Code 里的 claude code", ["Claude Code"]),
    ("load clips load clips", ["load_clips"]),
    ("Load Clips 和 LOAD-CLIPS 和 load_ clips", ["load_clips"]),
]

CLEAN_OUTPUT_INPUTS = [
    "```\n改成异步\n```", "<transcript>改成异步</transcript>", "“改成异步”", '"改成异步"', "'改成异步'", "「改成异步」",
    "<think>嗯</think>\"改成异步\"", "<think>unclosed thinking 改成异步", "前面<think>x</think>中间<think>y</think>后面",
    "```json\n{\"a\": 1}\n```", "```python\nprint(1)\n```", "```\n\n```", "```x```", "``` a ```", "  padded  ",
    "\"", "“", "\"\"", "''", "「」", "“ 里面有空格 ”", "\"a\" and \"b\"", "<think>\n多行\n</think>\n结果", "", "   ",
    "<transcript>\n  多行\n</transcript>", "</transcript>只有结尾", "“嵌套\"混合”", "```\n```\n```", "a```b```",
    "<THINK>大写</THINK>x", "<think></think>", "<think>a</think><think>b", "```json\n```",
    "好的，下面是纠正后的文字：\n改成异步", "\n\n改成异步\n\n", "“改成异步", "改成异步”",
]

RATIO_PAIRS = [
    ("改成异步", "改成异步"), ("", "x"), ("", ""), ("abc", ""), ("改成异步的函数", "好的！下面是修改后的代码：" + "async def f(): ..." * 20),
    ("a b c d e", "a"), ("a b c d e", "a b"), ("a b c d e", "a b c"), ("a b c d e f g h i j", "a b c d e f g h i j k l m n o p q r s"),
    ("一二三四五", "一二三四五六七八九十"), ("一二三四五", "一二三四五六七八九"), ("一二三四五", "一二"), ("一二三四五", "一二三"),
    ("嗯 那个 um", "x"), ("`useEffect` 改一下", "use effect 改一下"), ("ＡＰＩ 測試", "api 测试"), ("foo.bar", "foo bar"),
    ("hello world", "hello world hello world"), ("hello world", "hello world hello world hello"),
]

PARSE_STRUCT_RAW = [
    '{"clean": "修一下", "structured": "## 任务\\n修一下", "template": "bug"}',
    '```json\n{"clean": "a", "structured": "b", "template": "none"}\n```',
    "不是 JSON", '{"clean": "a"}', '{"clean": "a", "structured": "b"}', '{"clean": "a", "structured": "b", "template": 3}',
    '{"clean": "  a  ", "structured": "\\n b \\n", "template": " bug "}', '{"clean": 1, "structured": "b"}', "[]", '"str"', "null",
    "", "{", '{"clean": "", "structured": ""}', '<think>x</think>{"clean": "a", "structured": "b", "template": "feature"}',
    '<transcript>{"clean": "a", "structured": "b"}</transcript>', '{"clean": "中文", "structured": "## 任务\\n- 项", "template": null}',
    '{"clean": "a", "structured": "b", "extra": [1,2]}', '{"clean": "a", "structured": null}', "{'clean': 'a', 'structured': 'b'}",
    '{"clean": "a\\u00e9", "structured": "\\ud83d\\ude00"}', '"{\\"clean\\": \\"a\\"}"', "<think>unclosed",
]

ADDITIONS_EXTRAS = [  # (clean, structured, vocab)
    ("authCheck.ts 里 isLoginError 一直是 false",
     "## 背景\n`isLoginError` 为 `false`，见 @src/auth/authCheck.ts，顺便加上 `retryCount`", []),
    ("authCheck.ts 里 isLoginError 一直是 false",
     "## 背景\n`isLoginError` 为 `false`，见 @src/auth/authCheck.ts，顺便加上 `retryCount`", ["src/auth/authCheck.ts", "retryCount"]),
    ("改一下 UI", "## 约束\n- 不要修改 `ui`", []),
    ("useEffect 里少了 userId，跑一遍 test", "## 任务\n给 `useEffect` 的依赖加上 `userId`", []),
    ("从百分之七点二变成八点几，超时设成 45 秒，重试三次", "## 背景\n从 7.2% 变成 8.0", []),
    ("从百分之七点二变成八点几，超时设成 45 秒，重试三次", "- 超时 45 秒\n- 重试 3 次\n- 从 7.2% 变成 8 点几", []),
    ("第一百二十行左右", "在第 120 行左右", []), ("调到十试试", "调到 10", []), ("改成两百毫秒", "改成 200 毫秒", []),
    ("登录页面有个问题，提交按钮点了没反应，你帮我看一下 LoginForm.vue",
     "## 任务\n修复提交按钮没反应\n\n## 涉及文件\n- @LoginForm.vue\n- @api/auth.ts", ["LoginForm.vue"]),
    ("一万两千", "12000 和 12000.5 和 v1.2.3 和 abc123 和 3-4", []), ("三点一四", "pi 约 3.14, 2.50, 007", []),
    ("", "", []), ("", "A b-c d_e f.g", []), ("a/b\\c", "a b c d/e\\f", ["d"]), ("二十三", "23 24", []), ("零点五", "0.5 0.50 .5", []),
    ("一千零一", "1001", []), ("两万", "20000 2", []), ("百分之十", "10%", []),
]
DROPS_EXTRAS = [
    ("useEffect 里少了 userId，跑一遍 test", "## 任务\n给 `useEffect` 的依赖加上 `userId`"),
    ("", ""), ("a-b c.d e/f", "A-B"), ("改 foo.bar.baz 和 @src/a.ts", "foo.bar.baz"), ("中文 only", "x"),
    ("USEEFFECT useEffect", "useeffect"), ("x_y z-", "x_y"),
]


# ---------------------------------------------------------------- sections

def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--asr-bench", required=True, type=Path)
    args = ap.parse_args()
    bench: Path = args.asr_bench.resolve()
    sys.path.insert(0, str(bench))

    from asrbench.context import (GitContext, SessionContext, context_vocab, read_claude_session,
                                  terminal_names)
    from asrbench.correct import prompts
    from asrbench.correct.llm import postprocess_struct
    from asrbench.correct.output import (clean_output, find_additions, find_drops, parse_struct,
                                         ratio_ok)
    from asrbench.correct.phoneme import HotwordMatcher, join_split_vocab, phonetic_key
    from asrbench.correct.rules import spoken_fix
    from asrbench.normalize import normalize, tokenize

    fillers = tomllib.loads((bench / "config.toml").read_text(encoding="utf-8"))["fillers"]
    FILLERS_SETS["config"] = fillers

    paras = {d: read_paragraphs(bench / d / "朗读稿.md") for d in ("ab-data", "ab-data2", "ab-data-session")}
    all_paras = uniq([p for d in paras.values() for p in d])
    all_clauses = uniq(clauses(all_paras))
    vocabs = {
        "ab-data": read_vocab(bench / "ab-data" / "vocab.txt"),
        "ab-data2": read_vocab(bench / "ab-data2" / "vocab.txt"),
        "data": read_vocab(bench / "data" / "vocab.txt"),
    }
    all_vocab = uniq([w for v in vocabs.values() for w in v])

    # rules: spoken_fix over test literals, whole paragraphs and clauses
    rule_inputs = uniq(RULE_EXTRAS + all_paras + all_clauses)
    write_json("rules.json", [{"input": s, "expected": spoken_fix(s)} for s in rule_inputs])

    # normalize + tokenize under several filler sets
    cases = []
    norm_inputs = uniq(NORMALIZE_EXTRAS + all_paras[:70] + all_clauses[::3])
    for s in norm_inputs:
        for key in ("config", "test") if s in all_paras or s in all_clauses else tuple(FILLERS_SETS):
            f = FILLERS_SETS[key]
            n = normalize(s, f)
            cases.append({"input": s, "fillers": f, "expected": n, "tokens": tokenize(n)})
    # tokenize applied directly to strings (not produced by normalize)
    raw_tok = ["修复 useeffect 的 bug 3 秒", "跑test", "a.b_c-d/e", "中a1文", "", "  ", "ＡＢＣ", "x--y", "-.-", "A B", "3.14"]
    tokenize_cases = [{"input": s, "expected": tokenize(s)} for s in raw_tok]
    write_json("normalize.json", cases)
    write_json("tokenize.json", tokenize_cases)

    # phonetic_key
    ph_inputs = uniq(PHONETIC_EXTRAS + all_vocab + [w for w in all_paras[:30]]
                     + [t for p in all_paras[:40] for t in re.findall(r"[A-Za-z][A-Za-z0-9_.\-]*", p)])
    write_json("phonetic.json", [{"input": s, "expected": phonetic_key(s)} for s in ph_inputs])

    # matcher: HotwordMatcher(vocab).apply(text), transcripts after spoken_fix paired with realistic vocabs
    mcases = []
    pairs = list(MATCHER_EXTRAS)
    for d, vkey in (("ab-data", "ab-data"), ("ab-data2", "ab-data2"), ("ab-data-session", "ab-data2")):
        v = vocabs[vkey][:60]
        for p in paras[d]:
            pairs.append((spoken_fix(p), v))
    for p in paras["ab-data"][:12]:
        pairs.append((spoken_fix(p), vocabs["data"]))
    # synthetic mishearings generated from the vocab (deterministic)
    for w in vocabs["data"][:40]:
        parts = re.sub(r"([a-z0-9])([A-Z])", r"\1 \2", re.sub(r"[_.\-]", " ", w)).lower()
        pairs.append((f"调用 {parts} 然后检查", vocabs["data"]))
        pairs.append((f"把{w.lower()}改一下", vocabs["data"]))
    for text, vocab in pairs:
        r = HotwordMatcher(vocab).apply(text)
        mcases.append({
            "input": {"text": text, "vocab": vocab},
            "expected": {
                "text": r.text, "candidates": r.candidates,
                "replaced": [{"start": h.start, "end": h.end, "source": h.source, "hotword": h.hotword,
                              "score": h.score} for h in r.replaced],
            }})
    write_json("matcher.json", mcases)

    # join_split_vocab
    jpairs = list(JOIN_EXTRAS)
    for vkey in ("ab-data", "data"):
        v = vocabs[vkey]
        for w in v:
            spaced = re.sub(r"([a-z0-9])([A-Z])", r"\1 \2", re.sub(r"[_.\-]", " ", w))
            if spaced == w and " " not in w:
                continue
            jpairs.append((f"那个 {spaced} 这里", v))
            jpairs.append((f"那个 {spaced.title()} 这里", v))
            jpairs.append((f"改 {spaced.replace(' ', '-杠')} 好", v))
            jpairs.append((f"改 {spaced.replace(' ', ' 下划线 ')}", v))
    for d in ("ab-data", "ab-data2"):
        for p in paras[d]:
            jpairs.append((p, vocabs[d][:80]))
    jpairs = uniq([(t, tuple(v)) for t, v in jpairs])
    write_json("join_split.json", [{"input": {"text": t, "vocab": list(v)}, "expected": join_split_vocab(t, list(v))}
                                   for t, v in jpairs])

    # output.py
    ocases = []
    for s in uniq(CLEAN_OUTPUT_INPUTS):
        ocases.append({"fn": "clean_output", "input": {"raw": s}, "expected": clean_output(s)})
    for src, out in RATIO_PAIRS:
        ocases.append({"fn": "ratio_ok", "input": {"src": src, "out": out}, "expected": ratio_ok(src, out)})
    for p in all_paras[:25]:  # near-identical, truncated and padded outputs for real sentences
        for out in (p, p[: len(p) // 3], p + p):
            ocases.append({"fn": "ratio_ok", "input": {"src": p, "out": out}, "expected": ratio_ok(p, out)})
    for raw in PARSE_STRUCT_RAW:
        try:
            c, s, t = parse_struct(raw)
            ocases.append({"fn": "parse_struct", "input": {"raw": raw}, "expected": [c, s, t]})
        except ValueError:
            ocases.append({"fn": "parse_struct", "input": {"raw": raw}, "error": True})
    for clean, structured, vocab in ADDITIONS_EXTRAS:
        ocases.append({"fn": "find_additions", "input": {"clean": clean, "structured": structured, "vocab": vocab},
                       "expected": find_additions(clean, structured, vocab)})
    for p in all_paras[:30]:
        structured = ("## 任务\n" + "\n".join(f"- @{x}" for x in re.findall(r"[A-Za-z][A-Za-z0-9_.\-]*", p)[:4])
                      + "\n新增 retry_count 共 8.0 次")
        ocases.append({"fn": "find_additions", "input": {"clean": p, "structured": structured, "vocab": vocabs["ab-data"][:10]},
                       "expected": find_additions(p, structured, vocabs["ab-data"][:10])})
        ocases.append({"fn": "find_drops", "input": {"clean": p, "structured": structured},
                       "expected": find_drops(p, structured)})
    for clean, structured in DROPS_EXTRAS:
        ocases.append({"fn": "find_drops", "input": {"clean": clean, "structured": structured},
                       "expected": find_drops(clean, structured)})
    long_src = "登录页面有个问题，提交按钮点了没反应，你帮我看一下 LoginForm.vue"

    def raw_json(c, s, t="bug"):
        return json.dumps({"clean": c, "structured": s, "template": t}, ensure_ascii=False)

    for text, raw, vocab in [
        (long_src, raw_json(long_src, "## 任务\n修复提交按钮没反应\n\n## 涉及文件\n- @LoginForm.vue\n- @api/auth.ts"), ["LoginForm.vue"]),
        ("改成 async", raw_json("改成 async。", "## 任务\n改成 async", "refactor"), []),
        (long_src, "胡言乱语", []),
        (long_src, raw_json("好的，我来帮你看看这个问题。" * 6, "x"), []),
        (long_src, raw_json("", "x"), []),
        (long_src, raw_json(long_src, "", "bug"), []),
        (long_src, raw_json(long_src, "## 任务\n看一下", ""), []),
        (long_src, json.dumps({"clean": long_src, "structured": "## 任务\n看一下"}, ensure_ascii=False), []),
    ] + [(p, raw_json(p, "## 任务\n" + p, "feature"), vocabs["ab-data"][:20]) for p in all_paras[:15]]:
        o = postprocess_struct(text, raw, vocab)
        ocases.append({"fn": "postprocess_struct", "input": {"text": text, "raw": raw, "vocab": vocab},
                       "expected": {"clean": o.clean, "structured": o.structured, "template": o.template,
                                    "fallback": o.fallback, "additions": o.additions, "drops": o.drops}})
    write_json("output.json", ocases)

    # prompt.build_struct_messages
    pcases = []
    for text in ["帮我把 sidebar 改成可以折叠的", long_src, all_paras[0], all_paras[len(all_paras) // 2]]:
        for lang in ("zh", "en"):
            for vocab in ([], vocabs["ab-data"][:12]):
                pcases.append({"input": {"text": text, "vocab": vocab, "lang": lang},
                               "expected": prompts.build_struct_messages(text, vocab, lang)})
    pcases.append({"input": {"text": "x", "vocab": [], "lang": "fr"}, "error": True})
    write_json("prompt.json", pcases)

    # lang.resolve_output_lang (the OS lookup for ui_langid=None is pinned to "unknown")
    prompts._system_ui_langid = lambda: None
    lcases = []
    for setting in ("auto", "zh", "en", "fr", ""):
        for langid in (0x0409, 0x0804, 0x0809, 0x0411, 0x0009, 0x1009, 0x0C04, 0x0000, None):
            case = {"input": {"setting": setting, "ui_langid": langid}}
            try:
                case["expected"] = prompts.resolve_output_lang(setting, langid)
            except ValueError:
                case["error"] = True
            lcases.append(case)
    write_json("lang.json", lcases)

    # context: fixtures + read_claude_session / terminal_names / context_vocab
    write_json("context.json", context_cases(read_claude_session, terminal_names, context_vocab,
                                             SessionContext, GitContext, all_paras))


# ---------------------------------------------------------------- context fixtures

CWD = "C:\\work\\app"


def entry(kind, content, cwd=CWD):
    return {"type": kind, "cwd": cwd, "message": {"role": kind, "content": content}}


def tool_use(name, inp, tid="t"):
    return {"type": "tool_use", "name": name, "id": tid, "input": inp}


def tool_result(content, is_error=False, tid="t"):
    return {"type": "tool_result", "tool_use_id": tid, "is_error": is_error, "content": content}


def text(t):
    return {"type": "text", "text": t}


def write_fixture(name: str, rows: list, raw_lines: list[str] | None = None) -> str:
    d = GOLDEN / "fixtures"
    d.mkdir(parents=True, exist_ok=True)
    lines = raw_lines if raw_lines is not None else [json.dumps(r, ensure_ascii=False) for r in rows]
    (d / name).write_bytes(("\n".join(lines) + "\n").encode("utf-8"))
    return f"fixtures/{name}"


def context_cases(read_claude_session, terminal_names, context_vocab, SessionContext, GitContext, paras):
    fixtures: dict[str, list] = {}
    fixtures["basic.jsonl"] = [
        entry("user", "加一个导出功能"),
        entry("assistant", [tool_use("Edit", {"file_path": f"{CWD}\\asrbench\\report.py", "old_string": "a", "new_string": "b"}, "1")]),
        entry("assistant", [tool_use("Bash", {"command": "pytest -q"}, "2")]),
        entry("user", [tool_result("FAILED tests/test_cli.py::test_x - UnicodeDecodeError: 'gbk' codec", False, "2")]),
        entry("assistant", [text("有两个方案：1. 改 `write_csv` 加 BOM；2. 新增 `export_csv`。")]),
    ]
    fixtures["edits_dedupe.jsonl"] = [
        {"type": "queue-operation", "operation": "enqueue"},
        entry("user", "改几个文件"),
        entry("assistant", [tool_use("Write", {"file_path": f"{CWD}\\src\\a.ts", "content": "x"}, "1"),
                            tool_use("Edit", {"file_path": f"{CWD}\\src\\b.ts"}, "2"),
                            tool_use("MultiEdit", {"file_path": f"{CWD}/src/a.ts"}, "3"),
                            tool_use("NotebookEdit", {"notebook_path": f"{CWD}\\nb\\x.ipynb"}, "4"),
                            tool_use("Read", {"file_path": f"{CWD}\\src\\ignored.ts"}, "5"),
                            tool_use("Edit", {"file_path": "D:\\other\\place\\c.py"}, "6"),
                            tool_use("Edit", {"file_path": "c:\\WORK\\APP\\Mixed\\Case.rs"}, "7"),
                            tool_use("Edit", {"file_path": "C:\\work\\application\\sibling.rs"}, "8"),
                            tool_use("Edit", {"input": "no file_path"}, "9"),
                            tool_use("Edit", {"file_path": ""}, "10")]),
        entry("assistant", [text("先说一句"), text("最后一句提到 `Alpha.beta` 和 `src/a.ts` 以及 `-bad` 与 `Alpha.beta`")]),
    ]
    fixtures["errors.jsonl"] = [
        entry("user", "跑一下"),
        entry("assistant", [tool_use("Bash", {"command": "cargo test"}, "1")]),
        entry("user", [tool_result("thread 'x' panicked at src/main.rs:1", False, "1")]),
        entry("user", [tool_result([{"type": "text", "text": "Traceback (most recent call last):\n  File x"}, "纯字符串", {"content": "嵌套 Error"}], False, "2")]),
        entry("user", [tool_result("all good", False, "3")]),
        entry("user", [tool_result("完全没有关键字但是 is_error", True, "4")]),
        entry("user", [tool_result("有报错两个字", False, "5")]),
        entry("user", [tool_result("error[E0308]: mismatched types", False, "6")]),
        entry("user", [tool_result("lower-case error here", False, "7")]),
        entry("user", [tool_result("E" * 10 + "Error" + "中" * 3500, False, "8")]),
        entry("user", [tool_result(None, True, "9")]),
        entry("user", [tool_result(123, False, "10")]),
        entry("user", [{"type": "image", "source": {}}]),
        entry("assistant", "plain string content is ignored"),
    ]
    fixtures["no_cwd.jsonl"] = [
        {"type": "user", "message": {"role": "user", "content": [tool_use("Edit", {"file_path": "C:\\x\\y\\z.py"})]}},
        {"type": "assistant", "message": {"role": "assistant", "content": [tool_use("Edit", {"file_path": "/unix/style/path.py"}), text("无 cwd")]}},
        {"type": "summary", "summary": "ignored"},
        {"type": "assistant"},
        {"type": "assistant", "message": {}},
    ]
    many = [entry("user", "start"), entry("assistant", [tool_use("Edit", {"file_path": f"{CWD}\\early.py"}, "e")])]
    for i in range(230):
        many.append(entry("assistant" if i % 2 else "user", [text(f"filler {i} `name{i}`")] if i % 2 else f"msg {i}"))
        if i == 100:
            many.append(entry("assistant", [tool_use("Edit", {"file_path": f"{CWD}\\mid.py"}, "m")]))
        if i == 225:
            many.append(entry("assistant", [tool_use("Edit", {"file_path": f"{CWD}\\late.py"}, "l")]))
    fixtures["many_rows.jsonl"] = many
    fixtures["empty.jsonl"] = []
    # one file with malformed lines mixed in
    bad_lines = ["not json",
                 json.dumps(entry("assistant", [tool_use("Edit", {"file_path": f"{CWD}\\ok.py"}), text("OK `ok_name`")]), ensure_ascii=False),
                 "{", "", "   ", '{"type": "user", "message": {"content": []}}',
                 json.dumps(entry("assistant", [text("中文 `名字` 和 `real_name`")]), ensure_ascii=False)]
    paths = {k: write_fixture(k, v) for k, v in fixtures.items()}
    paths["bad_lines.jsonl"] = write_fixture("bad_lines.jsonl", [], raw_lines=bad_lines)

    out = []
    for name in sorted(paths):
        for last_n in (200, 3, 1, 1000):
            s = read_claude_session(GOLDEN / paths[name], last_n)
            out.append({"fn": "read_claude_session", "input": {"path": paths[name], "last_n": last_n},
                        "expected": {"files_touched": s.files_touched, "errors": s.errors,
                                     "last_reply": s.last_reply, "names": s.names}})

    logs = [
        ("PS E:\\proj> .venv\\Scripts\\python -m asrbench ab report ab\\manual\\log.csv\n"
         "错误：无法读取 ab\\manual\\log.csv：'A_轮次'\n"
         "E   UnicodeDecodeError: 'gbk' codec can't decode byte 0xa7\n"
         "asrbench\\ideal.py:42: in load_ideals\n"),
        "PS> python -m asrbench vocab --repo .\ntest_dot_rule\ntest_cli_main\n",
        "", "   \n", "ab\nxy.rs\nfoo.bar\nTypeError\nMyException\nAB_CD\n_x_y\nfoo_bar.py\nfoo_bar.py\n",
        "\n".join(f"line{i} file{i}.py err_{i}" for i in range(100)),
        "main.rs:10:5 error[E0382]: borrow of moved value `my_var`\n  --> src/lib.rs:3\nIOError ValueError.\n.hidden.py\n",
        "a_b\n中文_名字 x_y 文件.py 日志.log\nCONFIG.TOML config.toml data.JSON\nnode.js x.ts y.tsx z.yaml w.yml q.csv r.md s.txt\n",
        "foo.py.bak bar.pyc baz.pyx\nfile.py2 file.rs-x\n",
    ] + paras[:6]
    for log in logs:
        out.append({"fn": "terminal_names", "input": {"log": log}, "expected": terminal_names(log)})

    ctx_inputs = [
        ({"files_touched": ["asrbench/report.py"], "errors": [], "last_reply": "", "names": ["write_csv"]},
         {"changed_files": ["asrbench/ab.py", "asrbench/report.py"], "functions": ["sign_test_p"], "diff": ""}, ""),
        (None, None, ""), (None, None, logs[0]),
        ({"files_touched": ["a/b.py", "c\\d.py", "e.py", ""], "errors": [], "last_reply": "", "names": ["x", "x", "e.py"]}, None, logs[1]),
        (None, {"changed_files": ["z/y.py", "y.py", "", "dir/sub/"], "functions": ["f", "f", ""], "diff": "d"}, logs[4]),
        ({"files_touched": [], "errors": [], "last_reply": "", "names": []}, {"changed_files": [], "functions": [], "diff": ""}, ""),
    ]
    for sess, git, log in ctx_inputs:
        s = SessionContext(**sess) if sess is not None else None
        g = GitContext(**git) if git is not None else None
        out.append({"fn": "context_vocab", "input": {"session": sess, "git": git, "terminal_log": log},
                    "expected": context_vocab(s, g, log)})
    return out


if __name__ == "__main__":
    main()
