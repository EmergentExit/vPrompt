//! Utterance to PipelineEvent stream.

use std::time::Duration;

use futures::StreamExt;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::PromptContext;
use crate::check::output::{
    Fallback, StructOut, enforce_fidelity, parse_output, partial_field, postprocess_struct, postprocess_template, tidy_output,
};
use crate::client::chat_stream::ChatStream;
use crate::client::openai_asr::Asr;
use crate::context::claude::{SessionContext, Turn, backtick_names};
use crate::context::git::GitContext;
use crate::context::vocab::{context_vocab, prompt_context, prompt_context_local, with_file_stems};
use crate::prompt::lang::Lang;
use crate::prompt::schema::{clean_schema, output_schema, struct_schema, template_schema};
use crate::prompt::struct_prompt::build_struct_messages_with;
use crate::prompt::template_prompt::{build_output_messages, build_template_messages};
use crate::template::page_lang;
use crate::redact::{is_secret_like, redact};
use crate::text::matcher::HotwordMatcher;
use crate::text::phonetic::join_mixed_vocab;
use crate::text::rules::spoken_fix;

const LLM_DEADLINE: Duration = Duration::from_secs(60);
const REPLACE_AT: f64 = 0.85;
const SUGGEST_AT: f64 = 0.6;
const PROMPT_VOCAB: usize = 40;
/// Prompt vocabulary of the lean local prompt (`NO_PROMPT_CONTEXT`): each word costs
/// prompt-reading time on a CPU-only Mac (~100 tokens/s); the ASR hotwords keep the full list.
const LEAN_PROMPT_VOCAB: usize = 12;

/// Words of the prompt vocabulary: fewer in the lean local prompt.
fn prompt_vocab_cap(cloud: bool, local_turn_chars: usize) -> usize {
    if !cloud && local_turn_chars == crate::context::vocab::NO_PROMPT_CONTEXT { LEAN_PROMPT_VOCAB } else { PROMPT_VOCAB }
}

#[derive(Debug, Clone, Default)]
pub struct CapturedContext {
    pub session: Option<SessionContext>,
    pub git: Option<GitContext>,
    pub terminal: String,
    pub project_vocab: Vec<String>,
    pub label: String,
}

#[derive(Debug, Clone)]
pub struct Utterance {
    pub wav: Vec<u8>,
    pub context: Option<CapturedContext>,
    pub lang: Lang,
    /// True when text leaves the machine: context strings are redacted first.
    pub cloud: bool,
    /// Chars of each recent agent turn in the prompt when `cloud` is false (the app picks it per
    /// hardware tier: `LOCAL_TURN_CHARS` for GpuSmall/Cpu, `TURN_CHARS` for the GPU tier).
    pub local_turn_chars: usize,
    /// A non-agent template; None is the agent template (today's structured prompt).
    pub template: Option<TemplateJob>,
}

/// What a non-agent utterance generates.
#[derive(Debug, Clone, PartialEq)]
pub struct TemplateJob {
    pub id: String,
    /// Shape instructions; None for plain (clean only).
    pub instructions: Option<String>,
    /// Output language; None: the spoken language (else `Utterance::lang`).
    pub lang: Option<Lang>,
}

/// Template / language switch: one call from the current clean text, only
/// `output` back. Err when the model fails or returns no output.
pub async fn generate_output(
    clean: &str,
    lang: Lang,
    instructions: &str,
    llm: &dyn ChatStream,
) -> Result<String, String> {
    let msgs = build_output_messages(clean, lang, instructions);
    let schema = output_schema(true);
    let deadline = Instant::now() + LLM_DEADLINE;
    let started = tokio::time::timeout_at(deadline, llm.stream(&msgs, &schema, clean.chars().count())).await;
    let Ok(Ok(mut stream)) = started else {
        return Err("switch: model stream failed".into());
    };
    let mut raw = String::new();
    loop {
        let item = tokio::time::timeout_at(deadline, stream.next()).await;
        let Ok(Some(Ok(chunk))) = item else { break };
        raw.push_str(&chunk);
        if looping(&raw) {
            break;
        }
    }
    parse_output(&raw)
        .or_else(|| match partial_field(&raw, "output") {
            Some((o, true)) if !o.trim().is_empty() => Some(o.trim().to_string()),
            _ => None,
        })
        .map(|o| tidy_output(&o, lang))
        .ok_or_else(|| "switch: no output".to_string())
}

/// Output language of a template utterance: pinned, else the spoken language, else `fallback`.
pub fn template_lang(job: &TemplateJob, transcript: &str, fallback: Lang) -> Lang {
    job.lang.unwrap_or_else(|| page_lang(None, transcript, fallback))
}

/// Only the project vocabulary is kept for non-agent templates: no session,
/// terminal or git context is used or sent.
fn vocab_only(c: &CapturedContext) -> CapturedContext {
    CapturedContext { project_vocab: c.project_vocab.clone(), ..Default::default() }
}

#[derive(Debug, Clone)]
pub enum PipelineEvent {
    Transcript(String),
    CleanPartial(String),
    CleanDone(String),
    StructuredPartial(String),
    Done(StructOut),
    Failed(String),
}

fn keep_clean(words: &[String]) -> Vec<String> {
    words.iter().filter(|w| !is_secret_like(w)).cloned().collect()
}

/// Prompt inputs for a re-structuring pass after a structural edit, mirroring
/// what `run` builds from the captured context.
pub fn prompt_inputs(
    context: Option<&CapturedContext>,
    cloud: bool,
    local_turn_chars: usize,
) -> (Vec<String>, PromptContext, Vec<String>, bool) {
    let ctx = context.map(|c| if cloud { redact_context(c) } else { c.clone() });
    let mut hotwords = match &ctx {
        Some(c) => context_vocab(c.session.as_ref(), c.git.as_ref(), &c.terminal, &c.project_vocab),
        None => vec![],
    };
    if cloud {
        hotwords.retain(|w| !is_secret_like(w));
    }
    let mut pc = match &ctx {
        Some(c) if cloud => prompt_context(c.session.as_ref(), c.git.as_ref(), &c.terminal),
        Some(c) => prompt_context_local(c.session.as_ref(), c.git.as_ref(), &c.terminal, local_turn_chars),
        None => PromptContext::default(),
    };
    if cloud {
        pc = PromptContext {
            agent_recent: redact(&pc.agent_recent),
            terminal_tail: redact(&pc.terminal_tail),
            git_summary: redact(&pc.git_summary),
        };
    }
    let cap = prompt_vocab_cap(cloud, local_turn_chars);
    let mut vocab: Vec<String> = hotwords.iter().take(cap).cloned().collect();
    if cloud {
        vocab.retain(|w| !is_secret_like(w));
    }
    (vocab, pc, hotwords, context.is_some())
}

/// Re-runs the structuring pass for an edited clean text (structural edit).
/// Same structuring stage as `run`, without ASR.
pub async fn restructure(
    text: &str,
    vocab: &[String],
    lang: Lang,
    pc: &PromptContext,
    has_context: bool,
    strict_context: bool,
    llm: &dyn ChatStream,
) -> Result<StructOut, String> {
    let msgs = build_struct_messages_with(text, vocab, lang, has_context.then_some(pc), strict_context);
    let schema = struct_schema(true);
    let deadline = Instant::now() + LLM_DEADLINE;
    let mut raw = String::new();
    let started = tokio::time::timeout_at(deadline, llm.stream(&msgs, &schema, text.chars().count())).await;
    let Ok(Ok(mut stream)) = started else {
        return Err("restructure: model stream failed".into());
    };
    loop {
        let item = tokio::time::timeout_at(deadline, stream.next()).await;
        let Ok(Some(Ok(chunk))) = item else { break };
        raw.push_str(&chunk);
        if looping(&raw) {
            break;
        }
    }
    let mut out = postprocess_struct(text, &raw, vocab, pc);
    if out.fallback == Some(Fallback::BadJson) {
        if let Some(salvaged) = salvage(&raw) {
            out = postprocess_struct(text, &salvaged, vocab, pc);
        }
    }
    Ok(out)
}

/// The context as it may leave the machine: every text redacted, every name list
/// stripped of secret-like entries.
pub fn redact_context(c: &CapturedContext) -> CapturedContext {
    let session = c.session.as_ref().map(|s| {
        let last_reply = redact(&s.last_reply);
        // Names were taken from the raw reply. Keep only those the redacted reply still has in
        // backticks (a reply like "password: `x`" is masked and loses the name), then drop secret-looking ones.
        let surviving = backtick_names(&last_reply);
        let names: Vec<String> = s.names.iter().filter(|n| surviving.contains(n)).cloned().collect();
        SessionContext {
            files_touched: keep_clean(&s.files_touched),
            errors: s.errors.iter().map(|e| redact(e)).collect(),
            last_reply,
            names: keep_clean(&names),
            recent_turns: s.recent_turns.iter().map(|t| Turn { role: t.role.clone(), text: redact(&t.text) }).collect(),
        }
    });
    let git = c.git.as_ref().map(|g| GitContext {
        changed_files: keep_clean(&g.changed_files),
        functions: keep_clean(&g.functions),
        diff: redact(&g.diff),
    });
    CapturedContext {
        session,
        git,
        terminal: redact(&c.terminal),
        project_vocab: keep_clean(&c.project_vocab),
        label: c.label.clone(),
    }
}

/// Runs one utterance. Always ends with `Done` or `Failed` unless the receiver was dropped,
/// in which case it returns as soon as that is noticed.
/// Warms freshly started local servers: one transcription of `wav`, then one agent
/// cleanup of a fixed short sentence (no context, local rules), drained and dropped.
/// The first real utterance then finds the encoders warm and the system prompt and
/// examples already in the LLM server's prompt cache (on a CPU-only Mac VM the first
/// request took 12.5 s cold vs 4.2 s warm). Errors are ignored; bounded by `LLM_DEADLINE`.
pub async fn warm_up(asr: &dyn Asr, llm: &dyn ChatStream, wav: &[u8], lang: Lang) {
    let deadline = Instant::now() + LLM_DEADLINE;
    let _ = tokio::time::timeout_at(deadline, asr.transcribe(wav, &[])).await;
    let text = match lang {
        Lang::Zh => "你好。",
        Lang::En => "Hello.",
    };
    let msgs = build_struct_messages_with(text, &[], lang, None, true);
    let Ok(Ok(mut stream)) = tokio::time::timeout_at(deadline, llm.stream(&msgs, &struct_schema(true), text.chars().count())).await
    else {
        return;
    };
    while let Ok(Some(Ok(_))) = tokio::time::timeout_at(deadline, stream.next()).await {}
}

pub async fn run(mut u: Utterance, asr: &dyn Asr, llm: &dyn ChatStream, tx: mpsc::Sender<PipelineEvent>) {
    if u.template.is_some() {
        u.context = u.context.as_ref().map(vocab_only);
    }
    if u.cloud {
        // Mask the source text first, so names are extracted from masked text only.
        u.context = u.context.as_ref().map(redact_context);
    }
    let mut hotwords = match &u.context {
        Some(c) => context_vocab(c.session.as_ref(), c.git.as_ref(), &c.terminal, &c.project_vocab),
        None => vec![],
    };
    if u.cloud {
        // Drop (never mask) anything that still looks like a secret on its own.
        hotwords.retain(|w| !is_secret_like(w));
    }
    let raw_text = tokio::select! {
        r = asr.transcribe(&u.wav, &hotwords) => r,
        _ = tx.closed() => return,
    };
    let raw_text = match raw_text {
        Ok(t) => t,
        Err(e) => {
            let _ = tx.send(PipelineEvent::Failed(e.to_string())).await;
            return;
        }
    };

    let fixed = spoken_fix(&raw_text);
    let m = HotwordMatcher::new(&with_file_stems(&hotwords), REPLACE_AT, SUGGEST_AT).apply(&fixed);
    let text = join_mixed_vocab(&m.text, &hotwords);
    if tx.send(PipelineEvent::Transcript(text.clone())).await.is_err() {
        return;
    }

    let mut pc = match &u.context {
        Some(c) if u.cloud => prompt_context(c.session.as_ref(), c.git.as_ref(), &c.terminal),
        Some(c) => prompt_context_local(c.session.as_ref(), c.git.as_ref(), &c.terminal, u.local_turn_chars),
        None => PromptContext::default(),
    };
    if u.cloud {
        pc = PromptContext {
            agent_recent: redact(&pc.agent_recent),
            terminal_tail: redact(&pc.terminal_tail),
            git_summary: redact(&pc.git_summary),
        };
    }
    let mut vocab = m.candidates;
    let cap = prompt_vocab_cap(u.cloud, u.local_turn_chars);
    for h in hotwords.iter().take(cap) {
        if !vocab.contains(h) {
            vocab.push(h.clone());
        }
    }
    if cap == LEAN_PROMPT_VOCAB {
        // Matcher candidates first, then hotwords; the lean prompt keeps the first few.
        vocab.truncate(cap);
    }
    if u.cloud {
        vocab.retain(|w| !is_secret_like(w));
    }
    let has_ctx = u.context.is_some();
    let (msgs, schema, out_key) = match &u.template {
        None => (
            build_struct_messages_with(&text, &vocab, u.lang, has_ctx.then_some(&pc), !u.cloud),
            struct_schema(true),
            "structured",
        ),
        Some(job) => {
            let lang = template_lang(job, &text, u.lang);
            let ins = job.instructions.as_deref();
            let schema = if ins.is_some() { template_schema(true) } else { clean_schema(true) };
            (build_template_messages(&text, &vocab, lang, ins, !u.cloud), schema, "output")
        }
    };

    let deadline = Instant::now() + LLM_DEADLINE;
    let mut raw = String::new();
    let (mut last_clean, mut clean_done, mut last_struct) = (String::new(), false, String::new());
    let started = tokio::select! {
        r = tokio::time::timeout_at(deadline, llm.stream(&msgs, &schema, text.chars().count())) => r,
        _ = tx.closed() => return,
    };
    if let Ok(Ok(mut stream)) = started {
        loop {
            let item = tokio::select! {
                i = tokio::time::timeout_at(deadline, stream.next()) => i,
                _ = tx.closed() => return,
            };
            let chunk = match item {
                Ok(Some(Ok(c))) => c,
                // Stream error, end of stream or deadline: use what we have.
                _ => break,
            };
            raw.push_str(&chunk);
            if !clean_done {
                if let Some((c, closed)) = partial_field(&raw, "clean") {
                    if c != last_clean {
                        last_clean = c.clone();
                        if tx.send(PipelineEvent::CleanPartial(c)).await.is_err() {
                            return;
                        }
                    }
                    if closed {
                        clean_done = true;
                        if tx.send(PipelineEvent::CleanDone(last_clean.clone())).await.is_err() {
                            return;
                        }
                    }
                }
            }
            if let Some((s, _)) = partial_field(&raw, out_key) {
                if s != last_struct {
                    last_struct = s.clone();
                    if tx.send(PipelineEvent::StructuredPartial(s)).await.is_err() {
                        return;
                    }
                }
            }
            if looping(&raw) {
                // Degenerate repetition (small local models at temperature 0): it would run to the
                // token cap. Stop now and keep what is complete.
                break;
            }
        }
    }

    if let Some(job) = &u.template {
        // No refs and no fidelity check: greetings, a subject and similar are expected.
        let mut out = postprocess_template(&text, &raw, &job.id);
        if out.fallback == Some(Fallback::BadJson) {
            if let Some(salvaged) = salvage_template(&raw) {
                out = postprocess_template(&text, &salvaged, &job.id);
            }
        }
        if job.instructions.is_some() && out.fallback.is_none() && out.structured != out.clean {
            out.structured = tidy_output(&out.structured, template_lang(job, &text, u.lang));
        }
        let _ = tx.send(PipelineEvent::Done(out)).await;
        return;
    }
    let mut out = postprocess_struct(&text, &raw, &hotwords, &pc);
    if out.fallback == Some(Fallback::BadJson) {
        if let Some(salvaged) = salvage(&raw) {
            out = postprocess_struct(&text, &salvaged, &hotwords, &pc);
        }
    }
    let out = enforce_fidelity(out, &text, &hotwords);
    let _ = tx.send(PipelineEvent::Done(out)).await;
}

/// Tail length checked for repetition, and the longest repeating unit looked for. The unit limit
/// must cover multi-line list blocks: Qwen3.5-2B repeated a 154-char block and the old 80-char
/// limit missed it (the reply ran to the token cap).
pub const LOOP_TAIL: usize = 900;
const LOOP_UNIT: usize = 200;

/// True when the last `LOOP_TAIL` chars are one unit of at most `LOOP_UNIT` chars repeated
/// (at least 4.5 times at the 200-char limit, more for shorter units): the model is stuck in a loop.
/// A punctuation-only unit is never a loop: a Markdown table separator row repeated across the tail
/// is legitimate content.
pub fn looping(raw: &str) -> bool {
    let tail: Vec<char> = raw.chars().rev().take(LOOP_TAIL).collect();
    if tail.len() < LOOP_TAIL {
        return false;
    }
    (1..=LOOP_UNIT).any(|p| {
        tail[..p].iter().any(|c| c.is_alphanumeric())
            && (0..LOOP_TAIL - p).all(|i| tail[i] == tail[i + p])
    })
}

/// Broken JSON whose `clean` and `structured` strings are both complete (the reply broke later, in
/// `refs`): those two fields, the template if complete, and no refs. None otherwise.
fn salvage(raw: &str) -> Option<String> {
    let (clean, true) = partial_field(raw, "clean")? else { return None };
    let (structured, true) = partial_field(raw, "structured")? else { return None };
    let template = match partial_field(raw, "template") {
        Some((t, true)) => t,
        _ => String::new(),
    };
    Some(serde_json::json!({"clean": clean, "structured": structured, "template": template, "refs": []}).to_string())
}

/// Broken template JSON whose `clean` string is complete: clean plus the output if complete.
fn salvage_template(raw: &str) -> Option<String> {
    let (clean, true) = partial_field(raw, "clean")? else { return None };
    let output = match partial_field(raw, "output") {
        Some((o, true)) => o,
        _ => String::new(),
    };
    Some(serde_json::json!({"clean": clean, "output": output}).to_string())
}
