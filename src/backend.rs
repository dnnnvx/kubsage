//! The real work behind the API: collect evidence or search the docs, ask llama-server, and return
//! a sanitized answer. Blocking parts (the search, the model's HTTP call) run on tokio's blocking
//! pool so they never stall the HTTP server.

use std::sync::Arc;
use std::time::Instant as StdInstant;

use k8s_openapi::jiff::Timestamp;
use tokio::task::spawn_blocking;
use tokio::time::Instant;

use crate::chunk::Chunk;
use crate::collect;
use crate::diagnosis::{self, Evidence, Problem};
use crate::docs::{self, Slot};
use crate::llm::{Answer, Llm};
use crate::prompt::{self, Message};
use crate::service::{Backend, BackendError, Progress, Step};

/// Sources per question, as in the docs eval (task 3).
const K: usize = 3;

pub struct Live(Arc<Inner>);

struct Inner {
    kube: kube::Client,
    llama_url: String,
    /// Swapped by `docs::watch` when new docs are published.
    docs: Slot,
}

impl Live {
    pub fn new(kube: kube::Client, llama_url: String, docs: Slot) -> Self {
        Self(Arc::new(Inner {
            kube,
            llama_url,
            docs,
        }))
    }
}

impl Backend for Live {
    async fn diagnose(
        &self,
        problem: Problem,
        deadline: Instant,
        progress: &Progress,
    ) -> Result<String, BackendError> {
        let started = StdInstant::now();
        // Only container problems have a pod to inspect; the others (policy report, Cilium,
        // Flux) carry their message, which is the evidence for now.
        let evidence = match &problem {
            Problem::Container {
                namespace,
                pod,
                container,
                ..
            } => {
                progress.step(Step::Inspecting);
                collect::collect(
                    &self.0.kube,
                    Timestamp::now(),
                    namespace,
                    pod,
                    Some(container),
                    || progress.step(Step::ReadingLogs),
                )
                .await?
                .evidence
            }
            _ => Evidence::default(),
        };
        let collected = started.elapsed();
        let blocks = diagnosis::blocks(&problem, &evidence);
        progress.step(Step::Thinking);
        let answer = self
            .complete(prompt::diagnosis_messages(&blocks), deadline)
            .await?;
        log(
            "diagnose",
            collected.as_millis(),
            started.elapsed().as_millis(),
            &answer,
        );
        Ok(prompt::render_diagnosis(&answer.text, blocks.len()))
    }

    async fn ask(
        &self,
        question: String,
        deadline: Instant,
        progress: &Progress,
    ) -> Result<String, BackendError> {
        let started = StdInstant::now();
        // One snapshot for the whole question: the search results index into these chunks, so
        // a reload in the middle must not swap them.
        let docs = docs::current(&self.0.docs).ok_or("docs not loaded yet")?;
        progress.step(Step::Searching);
        let snapshot = Arc::clone(&docs);
        let (found, question) = spawn_blocking(move || {
            let found = snapshot
                .retriever
                .lock()
                .map_err(|_| "retriever lock poisoned")?
                .top(&question, K)?;
            Ok::<_, BackendError>((found, question))
        })
        .await??;
        let searched = started.elapsed();
        progress.step(Step::Thinking);
        let llama_url = self.0.llama_url.clone();
        let timeout = remaining(deadline)?;
        let (answer, posted) = spawn_blocking(move || {
            let sources: Vec<&Chunk> = found.iter().filter_map(|&i| docs.chunks.get(i)).collect();
            let llm = Llm::new(&llama_url, timeout);
            let (messages, sources) = llm.fit(&question, sources)?;
            let answer = llm.complete(&messages)?;
            let posted = prompt::render(&answer.text, &sources);
            Ok::<_, BackendError>((answer, posted))
        })
        .await??;
        log(
            "ask",
            searched.as_millis(),
            started.elapsed().as_millis(),
            &answer,
        );
        Ok(posted)
    }
}

impl Live {
    async fn complete(
        &self,
        messages: Vec<Message>,
        deadline: Instant,
    ) -> Result<Answer, BackendError> {
        let llama_url = self.0.llama_url.clone();
        let timeout = remaining(deadline)?;
        Ok(spawn_blocking(move || Llm::new(&llama_url, timeout).complete(&messages)).await??)
    }
}

/// The model's HTTP timeout: whatever is left before the caller stops waiting, so the blocking
/// call ends by the deadline instead of holding llama-server for a request nobody wants.
fn remaining(deadline: Instant) -> Result<std::time::Duration, BackendError> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err("deadline passed before the model call".into());
    }
    Ok(left)
}

/// Timings and token counts, never the question, evidence or answer.
fn log(endpoint: &str, prepare_ms: u128, total_ms: u128, answer: &Answer) {
    eprintln!(
        "work endpoint={endpoint} prepare_ms={prepare_ms} model_ms={} prompt_tokens={} answer_tokens={} cut_off={}",
        total_ms - prepare_ms,
        answer.prompt_tokens,
        answer.answer_tokens,
        answer.cut_off
    );
}
