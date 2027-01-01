//! Ask Juno in the panel: questions answered from the user's files with juno-core::ask, streamed into the chat,
//! with a live model/provider picker, inline cloud consent (`cloud_ok`), per-file scoping, copy answer,
//! chat history search/rename/delete, and visually separated "Beyond your files" section.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

use juno_core::ask::{self, Answer, Citation, Event, Question};
use juno_core::chats::{self, Chat, ChatStore};
use juno_core::embed::{Embedder, QueryVectors};
use juno_core::index::{scope_label, SharedMatrix};
use juno_core::providers::{self, AskError, Message};
use juno_core::runtime::Runtime;
use juno_core::settings::save_changes;
use juno_core::{LiveIndex, Settings};
use serde_json::{json, Map, Value};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::{badge, ChatRow, ModelOption, Panel, SourceChip, TurnData};

pub struct Job {
    generation: u64,
    turn: usize,
    question: String,
    history: Vec<Message>,
    scope: Option<String>,
    cancel: Arc<AtomicBool>,
}

enum Change {
    Status(String),
    Token(String),
    Cite(Citation),
    Done(Result<Answer, (String, bool)>),
}

pub struct AskState {
    home: PathBuf,
    runtime: Arc<Runtime>,
    generation: u64,
    turns: Rc<VecModel<TurnData>>,
    /// Each turn's cited files, in the order its source rows show them: (path, number).
    cited: Vec<Vec<(String, usize)>>,
    streamed: String,
    history: Vec<Message>,
    chat: Option<Chat>,
    cancel: Option<Arc<AtomicBool>>,
    scope: Option<String>,
    store: ChatStore,
    saving: bool,
    model_name: String,
    provider_kind: String,
    chat_filter: String,
    pending_consent_question: Option<String>,
    pending_consent_provider: Option<String>,
    model_options: Vec<(String, String, String, String)>, // (provider, model, label, group)
    jobs: Option<mpsc::Sender<Job>>,
    pub other_text: String,
}

thread_local! {
    pub static ASK: RefCell<Option<AskState>> = const { RefCell::new(None) };
}

fn with<T>(f: impl FnOnce(&mut AskState) -> T) -> Option<T> {
    ASK.with_borrow_mut(|a| a.as_mut().map(f))
}

fn provider_short_name(kind: &str) -> &'static str {
    match kind {
        "local" => "On this PC",
        "claude_code" => "Claude plan",
        "codex" => "ChatGPT plan",
        "anthropic" => "Claude API",
        "openai" => "OpenAI API",
        "compatible" => "Custom",
        _ => "Model",
    }
}

fn refresh_header(ui: &Panel, settings: &Settings, runtime: &Arc<Runtime>) {
    let provider = providers::for_settings(settings, runtime.clone(), None, None);
    let info = provider.describe();
    let model = info["name"].as_str().or(info["model"].as_str()).unwrap_or("").to_string();
    let label = if model.is_empty() {
        "Choose model".to_string()
    } else {
        model.chars().take(22).collect()
    };
    ui.set_ask_status(info["summary"].as_str().unwrap_or("").into());
    ui.set_ask_ready(info["configured"].as_bool().unwrap_or(false));
    ui.set_ask_model_label(label.into());
    with(|a| {
        a.model_name = model;
        a.provider_kind = provider.kind().to_string();
        a.saving = settings.save_chat_history;
        a.store = ChatStore::new(settings.chats_dir());
    });
}

/// Starts the answer thread sharing `shared` vector matrix with search & MCP daemon.
pub fn setup(ui: &Panel, settings: &Settings, runtime: Arc<Runtime>, shared: SharedMatrix) {
    let (jobs, inbox) = mpsc::channel();
    let turns = Rc::new(VecModel::<TurnData>::default());
    ui.set_turns(ModelRc::from(turns.clone()));
    ASK.with_borrow_mut(|a| {
        *a = Some(AskState {
            home: settings.home.clone(),
            runtime: runtime.clone(),
            generation: 0,
            turns,
            cited: vec![],
            streamed: String::new(),
            history: vec![],
            chat: None,
            cancel: None,
            scope: None,
            store: ChatStore::new(settings.chats_dir()),
            saving: settings.save_chat_history,
            model_name: String::new(),
            provider_kind: settings.provider.clone(),
            chat_filter: String::new(),
            pending_consent_question: None,
            pending_consent_provider: None,
            model_options: vec![],
            jobs: Some(jobs),
            other_text: String::new(),
        })
    });
    refresh_header(ui, settings, &runtime);
    let home = settings.home.clone();
    let weak = ui.as_weak();
    std::thread::Builder::new()
        .name("ask".into())
        .spawn(move || worker(home, runtime, shared, inbox, weak))
        .expect("ask thread");
}

fn worker(home: PathBuf, runtime: Arc<Runtime>, shared: SharedMatrix, jobs: mpsc::Receiver<Job>, ui: slint::Weak<Panel>) {
    let mut index = LiveIndex::new_shared(&home, shared);
    while let Ok(job) = jobs.recv() {
        let (generation, turn) = (job.generation, job.turn);
        let post = |change: Change| {
            let _ = ui.upgrade_in_event_loop(move |ui| apply(&ui, generation, turn, change));
        };
        // Reload settings live per job so Settings changes take effect immediately without restart!
        let settings = Settings::load(&home);
        let embedder = Embedder::from_settings(&settings, runtime.clone()).filter(|e| e.available().is_none());
        let index = match index.get() {
            Ok(index) => index,
            Err(error) => {
                post(Change::Done(Err((error.to_string(), false))));
                continue;
            }
        };
        let provider = providers::for_settings(&settings, runtime.clone(), None, None);
        if let Err(err) = providers::ensure_cloud_consent(provider.as_ref(), &settings.cloud_ok) {
            post(Change::Done(Err((err.to_string(), true))));
            continue;
        }
        let question = Question {
            question: &job.question,
            history: &job.history,
            only_path: job.scope.as_deref(),
            beyond: settings.answer_beyond_files,
        };
        let mut on_event = |event: Event| match event {
            Event::Status(text) => post(Change::Status(text)),
            Event::Token(text) => post(Change::Token(text)),
            Event::Cite(citation) => post(Change::Cite(citation)),
            Event::Sources(_) => {}
        };
        let cancel = job.cancel.clone();
        let meaning = embedder.as_ref().map(|e| e as &dyn QueryVectors);
        let result = ask::ask(index, provider.as_ref(), meaning, &question, &mut on_event, &|| cancel.load(Ordering::Relaxed));
        post(Change::Done(result.map_err(|e| (e.to_string(), matches!(e, AskError::NotConfigured(_))))));
    }
}

/// Puts an answer in its turn: its text and its "Beyond your files" part, each plain (for copying) and formatted.
fn show_answer(row: &mut TurnData, text: &str) {
    let (main, beyond) = split_beyond(text);
    (row.answer, row.answer_rich) = (display(&main).into(), crate::rich::answer(&main));
    (row.beyond, row.beyond_rich) = (display(&beyond).into(), crate::rich::answer(&beyond));
}

/// Splits main answer text from any "Beyond your files" section so it renders cleanly separated.
fn split_beyond(text: &str) -> (String, String) {
    let marker = juno_core::proof::BEYOND;
    let lines: Vec<&str> = text.lines().collect();
    for (idx, line) in lines.iter().enumerate() {
        let stripped = line.trim().trim_start_matches(['#', '*', '>', '_', ' ']).trim_end_matches(['*', '_', ':']);
        if stripped.eq_ignore_ascii_case(marker) {
            return (lines[..idx].join("\n"), lines[idx + 1..].join("\n"));
        }
    }
    (text.to_string(), String::new())
}

fn display(text: &str) -> String {
    text.lines()
        .map(|line| {
            let trimmed = line.trim_start();
            let line = if trimmed.starts_with('#') { trimmed.trim_start_matches('#').trim_start() } else { line };
            let line = line.replace("**", "").replace("__", "");
            match line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
                Some(rest) => format!("•  {rest}"),
                None => line,
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

fn chip(number: usize, filename: &str, place: &str) -> SourceChip {
    let kind = filename.rsplit_once('.').map(|x| x.1.to_lowercase()).unwrap_or_default();
    let (label, tint) = badge(&kind);
    SourceChip { number: number as i32, title: filename.into(), place: place.into(), badge: label, badge_color: tint }
}

fn place(citation: &Citation) -> &str {
    if citation.location.is_empty() { &citation.label } else { &citation.location }
}

fn apply(ui: &Panel, generation: u64, turn: usize, change: Change) {
    let Some(Some(model)) = with(|a| (a.generation == generation).then(|| a.turns.clone())) else { return };
    let Some(mut row) = model.row_data(turn) else { return };
    let near_bottom = ui.get_thread_near_bottom();
    let mut finished = None;
    match change {
        Change::Status(text) => row.status = text.into(),
        Change::Token(text) => {
            let so_far = with(|a| {
                a.streamed.push_str(&text);
                a.streamed.clone()
            })
            .unwrap_or_default();
            show_answer(&mut row, &so_far);
            row.status = SharedString::default();
        }
        Change::Cite(citation) => {
            let number = citation.number.or(citation.marker).unwrap_or(citation.n);
            let sources = row.sources.clone();
            let inserted = with(|a| {
                let Some(cited) = a.cited.get_mut(turn) else { return false };
                let key = (citation.path.clone(), number);
                if cited.contains(&key) {
                    return false;
                }
                cited.push(key);
                true
            })
            .unwrap_or(false);
            if inserted {
                let mut list: Vec<SourceChip> = sources.iter().collect();
                list.push(chip(number, &citation.filename, place(&citation)));
                row.sources = ModelRc::new(VecModel::from(list));
            }
        }
        Change::Done(result) => {
            row.status = SharedString::default();
            match &result {
                Ok(answer) => {
                    show_answer(&mut row, &answer.answer);
                    let list: Vec<SourceChip> = answer
                        .citations
                        .iter()
                        .map(|c| chip(c.number.or(c.marker).unwrap_or(c.n), &c.filename, place(c)))
                        .collect();
                    with(|a| {
                        if let Some(cited) = a.cited.get_mut(turn) {
                            *cited = answer
                                .citations
                                .iter()
                                .map(|c| (c.path.clone(), c.number.or(c.marker).unwrap_or(c.n)))
                                .collect();
                        }
                    });
                    row.sources = ModelRc::new(VecModel::from(list));
                    let flagged = answer.flags.len();
                    row.note = if answer.cancelled {
                        "Stopped".into()
                    } else if flagged > 0 {
                        format!("{flagged} sentence{} could not be matched to the sources", if flagged == 1 { "" } else { "s" }).into()
                    } else {
                        SharedString::default()
                    };
                }
                Err((message, _)) => row.error = message.as_str().into(),
            }
            finished = Some(result);
        }
    }
    model.set_row_data(turn, row);
    if near_bottom {
        ui.invoke_scroll_thread_bottom();
    }
    if let Some(result) = finished {
        ui.set_busy(false);
        record(ui, turn, result);
    }
}

fn record(ui: &Panel, turn: usize, result: Result<Answer, (String, bool)>) {
    let title = with(|a| {
        a.cancel = None;
        let settings = Settings::load(&a.home);
        a.saving = settings.save_chat_history;
        a.store = ChatStore::new(settings.chats_dir());

        let question = a.turns.row_data(turn).map(|t| t.question.to_string()).unwrap_or_default();
        let scope = a.scope.clone();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);

        // Do not push empty cancelled turns into conversation history or saved chats.
        if let Ok(ref answer) = result {
            if answer.cancelled && answer.answer.trim().is_empty() {
                return a.chat.as_ref().map(|c| c.title().to_string()).unwrap_or_else(|| "New chat".into());
            }
        }

        let reply = match &result {
            Ok(answer) => {
                if !answer.answer.trim().is_empty() {
                    a.history.push(Message::new("user", &question));
                    a.history.push(Message::new("assistant", &answer.answer));
                }
                let sources: Vec<Value> = answer
                    .citations
                    .iter()
                    .map(|c| {
                        let all = serde_json::to_value(c).unwrap_or(Value::Null);
                        let keys = ["marker", "path", "filename", "folder", "kind", "location", "label", "segment_id", "text", "highlight"];
                        Value::Object(keys.iter().map(|k| (k.to_string(), all.get(*k).cloned().unwrap_or(Value::Null))).collect())
                    })
                    .collect();
                json!({"content": answer.answer, "sources": sources, "error": null, "beyond": answer.beyond,
                       "small_talk": answer.small_talk, "query": answer.query})
            }
            Err((message, setup)) => json!({"content": "", "sources": [], "error": message, "setup": setup}),
        };
        let chat = a.chat.get_or_insert_with(|| Chat::new(&question, &a.model_name));
        chat.data.insert("model".into(), json!(a.model_name));
        chat.data.insert("provider".into(), json!(a.provider_kind));
        chat.push(json!({"role": "user", "content": question, "time": now, "scope": scope}));
        let mut reply = reply;
        reply["role"] = json!("assistant");
        reply["time"] = json!(now);
        reply["model"] = json!(a.model_name);
        reply["provider"] = json!(a.provider_kind);
        chat.push(reply);
        if a.saving {
            let _ = a.store.save(chat, true);
        }
        chat.title().to_string()
    });
    if let Some(title) = title {
        ui.set_chat_title(title.into());
    }
    if ui.get_history_open() {
        refresh_chats(ui);
    }
}

/// Checks `cloud_ok` before sending a question to a cloud provider. Returns true if consent prompt was shown.
fn maybe_ask_consent(ui: &Panel, question: &str) -> bool {
    let info = with(|a| {
        let settings = Settings::load(&a.home);
        let provider = providers::for_settings(&settings, a.runtime.clone(), None, None);
        if providers::ensure_cloud_consent(provider.as_ref(), &settings.cloud_ok).is_err() {
            let kind = provider.kind().to_string();
            let label = format!(
                "Allow sending your question and matched passages to {}?",
                provider_short_name(&kind)
            );
            a.pending_consent_question = Some(question.to_string());
            a.pending_consent_provider = Some(kind.clone());
            Some((kind, label))
        } else {
            None
        }
    })
    .flatten();
    if let Some((kind, label)) = info {
        ui.set_consent_provider(kind.into());
        ui.set_consent_label(label.into());
        true
    } else {
        false
    }
}

pub fn consent_reply(ui: &Panel, allow: bool) {
    let next = with(|a| {
        let question = a.pending_consent_question.take();
        let kind = a.pending_consent_provider.take();
        if allow {
            if let Some(kind) = kind {
                let mut settings = Settings::load(&a.home);
                if !settings.cloud_ok.contains(&kind) {
                    settings.cloud_ok.push(kind);
                    let mut changes = Map::new();
                    changes.insert("cloud_ok".into(), json!(settings.cloud_ok));
                    let _ = save_changes(&a.home, &changes);
                }
            }
            question
        } else {
            None
        }
    })
    .flatten();
    ui.set_consent_provider("".into());
    ui.set_consent_label("".into());
    if let Some(q) = next {
        submit(ui, &q);
    }
}

pub fn submit(ui: &Panel, question: &str) {
    if ui.get_busy() {
        stop();
        return;
    }
    let question = question.trim();
    if question.is_empty() {
        return;
    }
    if maybe_ask_consent(ui, question) {
        return;
    }
    if let Some((home, runtime)) = with(|a| (a.home.clone(), a.runtime.clone())) {
        let settings = Settings::load(&home);
        refresh_header(ui, &settings, &runtime);
    }
    let job = with(|a| {
        let cancel = Arc::new(AtomicBool::new(false));
        a.cancel = Some(cancel.clone());
        a.streamed.clear();
        a.cited.push(vec![]);
        let scope = a.scope.clone();
        a.turns.push(TurnData {
            question: question.into(),
            scope: scope.as_deref().map(|s| format!("Only from {}", scope_label(s))).unwrap_or_default().into(),
            status: "Searching your files…".into(),
            ..TurnData::default()
        });
        Job {
            generation: a.generation,
            turn: a.turns.row_count() - 1,
            question: question.to_string(),
            history: a.history.clone(),
            scope,
            cancel,
        }
    });
    let Some(job) = job else { return };
    ui.set_query(SharedString::default());
    ui.set_busy(true);
    ui.set_history_open(false);
    ui.set_model_picker_open(false);
    with(|a| a.jobs.as_ref().map(|j| j.send(job)));
    ui.invoke_scroll_thread_bottom();
}

pub fn stop() {
    with(|a| {
        if let Some(cancel) = &a.cancel {
            cancel.store(true, Ordering::Relaxed);
        }
    });
}

pub fn set_scope(ui: &Panel, path: &str) {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        clear_scope(ui);
        return;
    }
    with(|a| a.scope = Some(trimmed.to_string()));
    ui.set_ask_scope_label(scope_label(trimmed).into());
}

pub fn clear_scope(ui: &Panel) {
    with(|a| a.scope = None);
    ui.set_ask_scope_label("".into());
}

pub fn copy_answer(ui: &Panel, turn: i32) {
    let text = with(|a| {
        let row = a.turns.row_data(usize::try_from(turn).ok()?)?;
        let mut out = row.answer.to_string();
        if !row.beyond.is_empty() {
            out.push_str("\n\nBeyond your files:\n");
            out.push_str(&row.beyond);
        }
        let sources: Vec<SourceChip> = row.sources.iter().collect();
        if !sources.is_empty() {
            out.push_str("\n\nSources:");
            for (i, src) in sources.iter().enumerate() {
                let path = a
                    .cited
                    .get(turn as usize)
                    .and_then(|v| v.get(i))
                    .map(|(p, _)| p.as_str())
                    .unwrap_or("");
                if path.is_empty() {
                    out.push_str(&format!("\n[{}] {} ({})", src.number, src.title, src.place));
                } else {
                    out.push_str(&format!("\n[{}] {} ({}) — {}", src.number, src.title, src.place, path));
                }
            }
        }
        Some(out)
    })
    .flatten();
    if let Some(text) = text {
        if crate::tools_ui::copy_text(&text).is_ok() {
            ui.set_status("Copied answer to clipboard".into());
        }
    }
}

pub fn toggle_model_picker(ui: &Panel) {
    let open = !ui.get_model_picker_open();
    ui.set_model_picker_open(open);
    if open {
        ui.set_history_open(false);
        load_model_options(ui);
    }
}

fn load_model_options(ui: &Panel) {
    let Some((home, runtime, cur_provider, cur_model)) = with(|a| {
        (a.home.clone(), a.runtime.clone(), a.provider_kind.clone(), a.model_name.clone())
    }) else {
        return;
    };
    let weak = ui.as_weak();
    let _ = std::thread::Builder::new().name("model picker".into()).spawn(move || {
        let settings = Settings::load(&home);
        let mut options: Vec<(String, String, String, String)> = vec![];
        for kind in providers::ORDER {
            let p = providers::for_settings(&settings, runtime.clone(), Some(kind), Some(""));
            let group = provider_short_name(kind).to_string();
            let models = p.models();
            if models.is_empty() {
                if kind == "claude_code" {
                    for (id, label) in providers::CLAUDE_PLAN_MODELS {
                        options.push((kind.into(), id.into(), label.into(), group.clone()));
                    }
                } else if kind == "codex" {
                    options.push((kind.into(), String::new(), "Codex default".into(), group.clone()));
                } else if kind == "local" {
                    options.push((kind.into(), "gemma3:4b".into(), "gemma3:4b".into(), group.clone()));
                }
            } else {
                for (id, label) in models {
                    options.push((kind.into(), id, label, group.clone()));
                }
            }
        }
        let mut seen = HashSet::new();
        options.retain(|(p, m, _, _)| seen.insert((p.clone(), m.clone())));
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let rows: Vec<ModelOption> = options
                .iter()
                .map(|(p, m, label, group)| ModelOption {
                    provider: p.as_str().into(),
                    model: m.as_str().into(),
                    label: label.as_str().into(),
                    group: group.as_str().into(),
                    current: *p == cur_provider && (*m == cur_model || (m.is_empty() && cur_model == "Codex default")),
                })
                .collect();
            with(|a| a.model_options = options);
            ui.set_model_options(ModelRc::new(VecModel::from(rows)));
        });
    });
}

pub fn pick_model(ui: &Panel, provider: &str, model: &str) {
    ui.set_model_picker_open(false);
    let Some((home, runtime)) = with(|a| (a.home.clone(), a.runtime.clone())) else { return };
    let mut changes = Map::new();
    changes.insert("provider".into(), json!(provider));
    changes.insert("model".into(), json!(model));
    let _ = save_changes(&home, &changes);
    let settings = Settings::load(&home);
    refresh_header(ui, &settings, &runtime);
    if ui.get_in_settings() {
        crate::settings_ui::fill(ui);
    }
}

pub fn new_chat(ui: &Panel) {
    stop();
    with(|a| {
        a.generation += 1;
        a.turns.set_vec(vec![]);
        a.cited.clear();
        a.history.clear();
        a.chat = None;
        a.cancel = None;
    });
    ui.set_busy(false);
    ui.set_chat_title("New chat".into());
    ui.set_consent_provider("".into());
    ui.set_consent_label("".into());
    if ui.get_history_open() {
        refresh_chats(ui);
    }
}

pub fn toggle_history(ui: &Panel) {
    let open = !ui.get_history_open();
    if open {
        ui.set_model_picker_open(false);
        refresh_chats(ui);
    }
    ui.set_history_open(open);
    ui.set_rename_chat_id("".into());
}

pub fn filter_chats(ui: &Panel, query: &str) {
    with(|a| a.chat_filter = query.to_string());
    refresh_chats(ui);
}

pub fn rename_chat(ui: &Panel, id: &str, title: &str) {
    let trimmed = title.trim();
    if !trimmed.is_empty() {
        with(|a| {
            let settings = Settings::load(&a.home);
            a.store = ChatStore::new(settings.chats_dir());
            if let Some(updated) = a.store.rename(id, trimmed) {
                if a.chat.as_ref().is_some_and(|c| c.id() == id) {
                    let new_title = updated.title().to_string();
                    a.chat = Some(updated);
                    ui.set_chat_title(new_title.into());
                }
            }
        });
    }
    ui.set_rename_chat_id("".into());
    refresh_chats(ui);
}

pub fn delete_chat(ui: &Panel, id: &str) {
    let was_current = with(|a| {
        let settings = Settings::load(&a.home);
        a.store = ChatStore::new(settings.chats_dir());
        let _ = a.store.delete(id);
        a.chat.as_ref().is_some_and(|c| c.id() == id)
    })
    .unwrap_or(false);
    if was_current {
        new_chat(ui);
    } else {
        refresh_chats(ui);
    }
}

fn refresh_chats(ui: &Panel) {
    let rows = with(|a| {
        let settings = Settings::load(&a.home);
        a.store = ChatStore::new(settings.chats_dir());
        let current = a.chat.as_ref().map(|c| c.id().to_string()).unwrap_or_default();
        let mut rows = vec![];
        for (name, items) in chats::group(&a.store.list(&a.chat_filter)) {
            rows.push(ChatRow { header: true, title: name.to_uppercase().into(), ..ChatRow::default() });
            for chat in items {
                rows.push(ChatRow { header: false, current: chat.id == current, title: chat.title.into(), id: chat.id.into() });
            }
        }
        rows
    })
    .unwrap_or_default();
    ui.set_chat_rows(ModelRc::new(VecModel::from(rows)));
}

pub fn open_chat(ui: &Panel, id: &str) {
    stop();
    let Some(Some(chat)) = with(|a| {
        let settings = Settings::load(&a.home);
        a.store = ChatStore::new(settings.chats_dir());
        a.store.load(id)
    }) else {
        return;
    };
    let (mut turns, mut cited, mut history) = (vec![], vec![], vec![]);
    let messages = chat.messages().to_vec();
    let mut at = 0;
    while at < messages.len() {
        let message = &messages[at];
        if message["role"] != "user" {
            at += 1;
            continue;
        }
        let question = message["content"].as_str().unwrap_or("").to_string();
        let reply = messages.get(at + 1).filter(|m| m["role"] == "assistant");
        let mut turn = TurnData { question: question.as_str().into(), ..TurnData::default() };
        if let Some(scope) = message["scope"].as_str() {
            turn.scope = format!("Only from {}", scope_label(scope)).into();
        }
        let mut paths = vec![];
        if let Some(reply) = reply {
            let content = reply["content"].as_str().unwrap_or("");
            show_answer(&mut turn, content);
            turn.error = reply["error"].as_str().unwrap_or("").into();
            let sources: Vec<SourceChip> = reply["sources"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .map(|(i, s)| {
                    let num = s["marker"].as_u64().map(|m| m as usize).unwrap_or(i + 1);
                    paths.push((s["path"].as_str().unwrap_or("").to_string(), num));
                    let location = s["location"].as_str().filter(|l| !l.is_empty()).or(s["label"].as_str()).unwrap_or("");
                    chip(num, s["filename"].as_str().unwrap_or(""), location)
                })
                .collect();
            turn.sources = ModelRc::new(VecModel::from(sources));
            if !content.is_empty() && reply["error"].is_null() {
                history.push(Message::new("user", &question));
                history.push(Message::new("assistant", content));
            }
        }
        turns.push(turn);
        cited.push(paths);
        at += if reply.is_some() { 2 } else { 1 };
    }
    let title = chat.title().to_string();
    with(|a| {
        a.generation += 1;
        a.turns.set_vec(turns);
        a.cited = cited;
        a.history = history;
        a.chat = Some(chat);
        a.cancel = None;
    });
    ui.set_busy(false);
    ui.set_chat_title(title.into());
    ui.set_history_open(false);
    ui.invoke_scroll_thread_bottom();
}

/// The file a citation's link ("juno:3") stands for.
pub fn cited_path(turn: i32, link: &str) -> Option<String> {
    let number: usize = link.strip_prefix(crate::rich::CITATION)?.parse().ok()?;
    with(|a| a.cited.get(turn as usize)?.iter().find(|(_, n)| *n == number).map(|(p, _)| p.clone())).flatten()
}

pub fn source_path(turn: i32, source: i32) -> Option<String> {
    with(|a| a.cited.get(turn as usize)?.get(source as usize).map(|(p, _)| p.clone())).flatten()
}

pub fn demo(ui: &Panel) {
    let mut row = TurnData {
        question: "What did we decide about working from home?".into(),
        sources: ModelRc::new(VecModel::from(vec![
            chip(1, "remote_work_policy.docx", "paragraphs 3\u{2013}5"),
            chip(2, "meeting_notes_march.md", "lines 12\u{2013}18"),
        ])),
        ..TurnData::default()
    };
    show_answer(
        &mut row,
        "**Decision**\n- Staff may work from home up to two days a week [1].\n- Core hours are 10:00 to 15:00, wherever people work [1][2].\n- The policy is reviewed after **six months** [2].",
    );
    with(|a| a.turns.set_vec(vec![row]));
    ui.set_chat_title("What did we decide about working from home?".into());
}

pub fn open_saved(ui: &Panel) {
    if let Some(Some(id)) = with(|a| a.store.list("").first().map(|c| c.id.clone())) {
        open_chat(ui, &id);
    }
}

pub fn clear_demo(ui: &Panel) {
    with(|a| a.turns.set_vec(vec![]));
    ui.set_chat_title("New chat".into());
}
