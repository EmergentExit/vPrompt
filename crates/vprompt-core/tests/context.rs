mod common;

use std::path::Path;
use std::process::Command;

use common::{golden, golden_dir};
use serde_json::Value;
use vprompt_core::context::claude::{SessionContext, read_claude_session};
use vprompt_core::context::git::{GitContext, git_context};
use vprompt_core::context::project_vocab::extract_project_vocab;
use vprompt_core::context::terminal::terminal_names;
use vprompt_core::context::vocab::{context_vocab, prompt_context, prompt_context_local};

fn strs(v: &Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect()
}

fn cases(fn_name: &str) -> Vec<Value> {
    let all = golden("context");
    let v: Vec<Value> = all.as_array().unwrap().iter().filter(|c| c["fn"] == fn_name).cloned().collect();
    assert!(!v.is_empty());
    v
}

#[test]
fn golden_read_claude_session() {
    for c in cases("read_claude_session") {
        let rel = c["input"]["path"].as_str().unwrap();
        let n = c["input"]["last_n"].as_u64().unwrap() as usize;
        let s = read_claude_session(&golden_dir().join(rel), n);
        let e = &c["expected"];
        let what = format!("{rel} last_n={n}");
        assert_eq!(s.files_touched, strs(&e["files_touched"]), "{what}");
        assert_eq!(s.errors, strs(&e["errors"]), "{what}");
        assert_eq!(s.last_reply, e["last_reply"].as_str().unwrap(), "{what}");
        assert_eq!(s.names, strs(&e["names"]), "{what}");
    }
}

#[test]
fn golden_terminal_names() {
    for c in cases("terminal_names") {
        let log = c["input"]["log"].as_str().unwrap();
        assert_eq!(terminal_names(log), strs(&c["expected"]), "log: {log:?}");
    }
}

fn session_of(v: &Value) -> Option<SessionContext> {
    (!v.is_null()).then(|| SessionContext {
        files_touched: strs(&v["files_touched"]),
        errors: strs(&v["errors"]),
        last_reply: v["last_reply"].as_str().unwrap().to_string(),
        names: strs(&v["names"]),
        recent_turns: vec![],
    })
}

fn git_of(v: &Value) -> Option<GitContext> {
    (!v.is_null()).then(|| GitContext {
        changed_files: strs(&v["changed_files"]),
        functions: strs(&v["functions"]),
        diff: v["diff"].as_str().unwrap().to_string(),
    })
}

#[test]
fn golden_context_vocab() {
    for c in cases("context_vocab") {
        let i = &c["input"];
        let got = context_vocab(
            session_of(&i["session"]).as_ref(),
            git_of(&i["git"]).as_ref(),
            i["terminal_log"].as_str().unwrap(),
            &[],
        );
        assert_eq!(got, strs(&c["expected"]), "input: {i}");
    }
}

fn write_session(dir: &Path, name: &str, body: &str) -> std::path::PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, body).unwrap();
    p
}

#[test]
fn truncated_last_line_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let body = concat!(
        r#"{"type":"user","cwd":"C:\\w","message":{"content":"hello"}}"#,
        "\n",
        r#"{"type":"assistant","cwd":"C:\\w","message":{"content":[{"type":"text","text":"ok `real_name`"}]}}"#,
        "\n",
        r#"{"type":"assistant","cwd":"C:\\w","message":{"content":[{"type":"te"#,
    );
    let p = write_session(dir.path(), "s.jsonl", body);
    let s = read_claude_session(&p, 200);
    assert_eq!(s.last_reply, "ok `real_name`");
    assert_eq!(s.names, vec!["real_name"]);
    assert_eq!(s.recent_turns.len(), 2);
}

#[test]
fn crlf_line_endings_are_handled() {
    let dir = tempfile::tempdir().unwrap();
    let rows = [
        r#"{"type":"user","cwd":"C:\\w","message":{"content":"hi"}}"#,
        r#"{"type":"assistant","cwd":"C:\\w","message":{"content":[{"type":"tool_use","name":"Edit","input":{"file_path":"C:\\w\\a.py"}},{"type":"text","text":"done `x_y`"}]}}"#,
    ];
    let p = write_session(dir.path(), "s.jsonl", &(rows.join("\r\n") + "\r\n"));
    let s = read_claude_session(&p, 200);
    assert_eq!(s.files_touched, vec!["a.py"]);
    assert_eq!(s.last_reply, "done `x_y`");
}

#[test]
fn recent_turns_keep_roles_and_text_only() {
    let dir = tempfile::tempdir().unwrap();
    let rows = [
        r#"{"type":"user","message":{"content":"first"}}"#,
        r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{}}]}}"#,
        r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"out"}]}}"#,
        r#"{"type":"assistant","message":{"content":[{"type":"text","text":"a"},{"type":"text","text":"b"}]}}"#,
    ];
    let p = write_session(dir.path(), "s.jsonl", &rows.join("\n"));
    let s = read_claude_session(&p, 200);
    let got: Vec<(&str, &str)> = s.recent_turns.iter().map(|t| (t.role.as_str(), t.text.as_str())).collect();
    assert_eq!(got, vec![("user", "first"), ("assistant", "a\nb")]);
}

fn git(repo: &Path, args: &[&str], date: Option<&str>) {
    let mut cmd = Command::new("git");
    cmd.args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).current_dir(repo);
    if let Some(d) = date {
        cmd.env("GIT_COMMITTER_DATE", d).env("GIT_AUTHOR_DATE", d);
    }
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn git_context_changed_files_and_hunk_functions() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path();
    git(repo, &["init", "-q"], None);
    std::fs::write(repo.join("stats.py"), "def sign_test_p(b, w):\n    n = b + w\n    return n\n").unwrap();
    git(repo, &["add", "."], None);
    git(repo, &["commit", "-q", "-m", "a"], None);
    std::fs::write(
        repo.join("stats.py"),
        "def sign_test_p(b, w):\n    n = b + w\n    return None if n == 0 else n\n",
    )
    .unwrap();
    std::fs::write(repo.join("new_tool.py"), "def helper():\n    pass\n").unwrap();
    let g = git_context(repo);
    assert_eq!(g.changed_files, vec!["new_tool.py", "stats.py"]);
    assert!(g.functions.contains(&"sign_test_p".to_string()));
    assert!(g.diff.contains("return None if n == 0"));
    assert!(git_context(&repo.join("not-a-repo")).changed_files.is_empty());
}

#[test]
fn project_vocab_ranks_by_git_commit_time_and_skips_test_functions() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path();
    git(repo, &["init", "-q"], None);
    std::fs::write(repo.join("a.py"), "def make_clip(x): pass\ndef test_dot(): pass\n").unwrap();
    std::fs::write(repo.join("test_rules.py"), "").unwrap();
    git(repo, &["add", "a.py", "test_rules.py"], None);
    git(repo, &["commit", "-q", "-m", "1"], Some("2020-01-01T00:00:00Z"));
    std::fs::write(repo.join("b.rs"), "pub fn hotkey_loop() {}\n").unwrap();
    git(repo, &["add", "b.rs"], None);
    git(repo, &["commit", "-q", "-m", "2"], Some("2024-01-01T00:00:00Z"));
    // Working-tree mtimes are all "now"; only commit time may decide the order.
    let v = extract_project_vocab(repo, 150);
    let pos = |n: &str| v.iter().position(|x| x == n).unwrap_or_else(|| panic!("{n} missing in {v:?}"));
    assert!(pos("hotkey_loop") < pos("make_clip"), "{v:?}");
    assert!(!v.contains(&"test_dot".to_string()));
    assert!(v.contains(&"test_rules.py".to_string()));
    assert_eq!(extract_project_vocab(repo, 2), v[..2].to_vec());
}

#[test]
fn project_vocab_skips_ignored_dirs_and_python_symbols() {
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    std::fs::create_dir_all(r.join("node_modules")).unwrap();
    std::fs::create_dir_all(r.join("pkgdir")).unwrap();
    std::fs::write(r.join("node_modules").join("x.js"), "function hidden_fn() {}").unwrap();
    std::fs::write(
        r.join("pkgdir").join("m.py"),
        "MAX_RETRY = 3\nclass AppError(Exception):\n    async def to_dict(self): pass\n_priv = 1\ndef _private_fn(): pass\n",
    )
    .unwrap();
    let v = extract_project_vocab(r, 150);
    for n in ["MAX_RETRY", "AppError", "to_dict", "pkgdir"] {
        assert!(v.contains(&n.to_string()), "{n} missing in {v:?}");
    }
    assert!(!v.contains(&"hidden_fn".to_string()));
    assert!(!v.contains(&"_private_fn".to_string()));
}

#[test]
fn context_vocab_includes_project_last_and_dedupes() {
    let s = SessionContext { names: vec!["alpha_fn".into()], ..Default::default() };
    let project = vec!["alpha_fn".to_string(), "proj_name".to_string()];
    assert_eq!(context_vocab(Some(&s), None, "", &project), vec!["alpha_fn", "proj_name"]);
}

#[test]
fn prompt_context_truncates() {
    let turn = |role: &str, text: String| vprompt_core::context::claude::Turn { role: role.into(), text };
    let s = SessionContext {
        errors: vec!["old error".into(), "E".repeat(5000)],
        recent_turns: vec![
            turn("user", "oldest-turn".into()),
            turn("assistant", "B".repeat(3000)),
            turn("user", "second".into()),
            turn("assistant", "third".into()),
        ],
        ..Default::default()
    };
    let g = GitContext {
        changed_files: vec!["a.py".into(), "b.py".into()],
        functions: vec!["fx".into()],
        diff: String::new(),
    };
    let terminal: String = (0..100).map(|i| format!("line{i}\n")).collect();
    let c = prompt_context(Some(&s), Some(&g), &terminal);
    assert!(!c.agent_recent.contains("oldest-turn"));
    assert!(c.agent_recent.contains("second") && c.agent_recent.contains("third"));
    assert_eq!(c.agent_recent.matches('B').count(), 1500);
    assert_eq!(c.agent_recent.matches('E').count(), 3000);
    assert!(!c.agent_recent.contains("old error"));
    assert_eq!(c.terminal_tail.lines().count(), 60);
    assert!(c.terminal_tail.ends_with("line99") && c.terminal_tail.starts_with("line40"));
    assert!(c.git_summary.contains("a.py") && c.git_summary.contains("b.py") && c.git_summary.contains("fx"));
    let empty = prompt_context(None, None, "");
    assert_eq!(empty, Default::default());
}

#[test]
fn local_prompt_context_uses_the_callers_turn_budget() {
    // Small local models copy the names they see in the agent reply into the task body; a shorter
    // turn keeps fewer context-only names in front of them (GpuSmall: suspect 3/12 -> 2/12).
    // The >= 8 GB GPU tier keeps the cloud-sized budget, so the value is the caller's choice.
    use vprompt_core::context::vocab::{LOCAL_TURN_CHARS, TURN_CHARS};
    let turn = vprompt_core::context::claude::Turn { role: "assistant".into(), text: "B".repeat(3000) };
    let s = SessionContext { recent_turns: vec![turn], ..Default::default() };
    let c = prompt_context_local(Some(&s), None, "", LOCAL_TURN_CHARS);
    assert_eq!(c.agent_recent.matches('B').count(), 400);
    let c = prompt_context_local(Some(&s), None, "", TURN_CHARS);
    assert_eq!(c.agent_recent.matches('B').count(), 1500);
    let d = prompt_context(Some(&s), None, "");
    assert_eq!(d.agent_recent.matches('B').count(), 1500);
}

#[test]
fn zero_turn_budget_puts_no_context_in_the_local_prompt() {
    // A CPU-only Mac reads ~115 prompt tokens/s: 3-4k tokens of agent/terminal/git
    // context took 20-37 s per utterance, so that tier sends none (hotwords still use it).
    use vprompt_core::context::vocab::NO_PROMPT_CONTEXT;
    let turn = vprompt_core::context::claude::Turn { role: "assistant".into(), text: "B".repeat(300) };
    let s = SessionContext { recent_turns: vec![turn], errors: vec!["boom".into()], ..Default::default() };
    let g = GitContext { changed_files: vec!["src/a.rs".into()], functions: vec!["parse".into()], diff: "+x".into() };
    let c = prompt_context_local(Some(&s), Some(&g), "line 1\nline 2", NO_PROMPT_CONTEXT);
    assert!(c.agent_recent.is_empty() && c.terminal_tail.is_empty() && c.git_summary.is_empty(), "{c:?}");
    // Any other budget still carries all three parts.
    let c = prompt_context_local(Some(&s), Some(&g), "line 1\nline 2", 400);
    assert!(!c.agent_recent.is_empty() && !c.terminal_tail.is_empty() && !c.git_summary.is_empty(), "{c:?}");
}

#[test]
fn git_context_caps_many_untracked_files_keeping_the_newest() {
    use vprompt_core::context::git::MAX_CHANGED_FILES;
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path();
    git(repo, &["init", "-q"], None);
    std::fs::create_dir_all(repo.join("venv")).unwrap();
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(86_400);
    for i in 0..(MAX_CHANGED_FILES + 150) {
        let p = repo.join("venv").join(format!("f{i:04}.py"));
        std::fs::write(&p, "x").unwrap();
        std::fs::File::options().write(true).open(&p).unwrap().set_modified(old).unwrap();
    }
    std::fs::write(repo.join("zz_just_edited.py"), "y").unwrap();
    let g = git_context(repo);
    assert_eq!(g.changed_files.len(), MAX_CHANGED_FILES);
    assert!(g.changed_files.contains(&"zz_just_edited.py".to_string()));
    assert!(g.changed_files.windows(2).all(|w| w[0] <= w[1]), "still sorted by name");
}

#[test]
fn git_summary_and_git_hotwords_are_bounded() {
    use vprompt_core::context::vocab::{GIT_FILE_WORDS, GIT_SUMMARY_CHARS};
    let g = GitContext {
        changed_files: (0..2000).map(|i| format!("data/very/long/folder/name/file_{i:05}.json")).collect(),
        functions: (0..500).map(|i| format!("function_number_{i}")).collect(),
        diff: String::new(),
    };
    let c = prompt_context(None, Some(&g), "");
    assert!(c.git_summary.chars().count() <= GIT_SUMMARY_CHARS, "{}", c.git_summary.chars().count());
    assert!(c.git_summary.starts_with("changed files: data/very/long/folder/name/file_00000.json"));
    let s = SessionContext { names: vec!["the_function_we_discuss".into()], ..Default::default() };
    let words = context_vocab(Some(&s), Some(&g), "", &[]);
    let git_files = words.iter().filter(|w| w.starts_with("file_")).count();
    assert_eq!(git_files, GIT_FILE_WORDS);
    // The session's names still make the 60-word ASR prompt.
    let pos = words.iter().position(|w| w == "the_function_we_discuss").unwrap();
    assert!(pos < 60, "{pos}");
}
