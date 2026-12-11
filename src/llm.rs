//! The llama-server client: one chat completion, within the context budget.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::chunk::Chunk;
use crate::prompt::{self, Message};

/// llama-server's `-c`: the prompt and the answer together must fit.
pub const CONTEXT_TOKENS: usize = 4096;
/// About 5 sentences; also caps generation time (~14-20 tokens/s on an Intel NUC).
pub const MAX_ANSWER_TOKENS: usize = 300;

pub struct Llm {
    base: String,
    agent: ureq::Agent,
    model: Option<String>,
}

#[derive(Debug)]
pub struct Answer {
    pub text: String,
    pub prompt_tokens: usize,
    pub answer_tokens: usize,
    /// Stopped at `MAX_ANSWER_TOKENS` rather than by the model.
    pub cut_off: bool,
}

#[derive(Serialize)]
struct Request<'a> {
    /// llama-server serves one model and ignores this; multi-model servers (omlx) require it.
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<&'a str>,
    messages: &'a [Message],
    max_tokens: usize,
    /// Greedy decoding: the same prompt gives the same answer, so eval runs compare.
    temperature: f32,
}

#[derive(Serialize)]
struct CountRequest<'a> {
    messages: &'a [Message],
}

#[derive(Deserialize)]
struct Count {
    input_tokens: usize,
}

#[derive(Deserialize)]
struct Response {
    choices: Vec<Choice>,
    usage: Usage,
}

#[derive(Deserialize)]
struct Choice {
    message: Reply,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct Reply {
    content: Option<String>,
}

#[derive(Deserialize)]
struct Usage {
    prompt_tokens: usize,
    completion_tokens: usize,
}

impl Llm {
    /// `timeout` covers the whole request: a sleeping model loads first, and prefill is slow on CPU.
    pub fn new(base: &str, timeout: Duration) -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(timeout))
            .build()
            .into();
        Self {
            base: base.trim_end_matches('/').to_owned(),
            agent,
            model: None,
        }
    }

    #[must_use]
    pub fn with_model(mut self, model: &str) -> Self {
        self.model = Some(model.to_owned());
        self
    }

    /// The prompt for `question`, dropping the lowest-ranked sources until the prompt and the
    /// longest answer fit in the context. Returns the sources it kept, for the citations.
    pub fn fit<'a>(
        &self,
        question: &str,
        mut sources: Vec<&'a Chunk>,
    ) -> Result<(Vec<Message>, Vec<&'a Chunk>), ureq::Error> {
        loop {
            let messages = prompt::messages(question, &sources);
            if sources.is_empty() || self.count(&messages)? + MAX_ANSWER_TOKENS <= CONTEXT_TOKENS {
                return Ok((messages, sources));
            }
            sources.pop();
        }
    }

    pub fn complete(&self, messages: &[Message]) -> Result<Answer, ureq::Error> {
        let request = Request {
            model: self.model.as_deref(),
            messages,
            max_tokens: MAX_ANSWER_TOKENS,
            temperature: 0.0,
        };
        let response: Response = self
            .agent
            .post(format!("{}/v1/chat/completions", self.base))
            .send_json(&request)?
            .body_mut()
            .read_json()?;
        let choice = response.choices.into_iter().next();
        Ok(Answer {
            cut_off: choice
                .as_ref()
                .is_some_and(|choice| choice.finish_reason.as_deref() == Some("length")),
            text: choice
                .and_then(|choice| choice.message.content)
                .unwrap_or_default(),
            prompt_tokens: response.usage.prompt_tokens,
            answer_tokens: response.usage.completion_tokens,
        })
    }

    /// Tokens of the prompt as the server's chat template renders it.
    fn count(&self, messages: &[Message]) -> Result<usize, ureq::Error> {
        let count: Count = self
            .agent
            .post(format!("{}/v1/chat/completions/input_tokens", self.base))
            .send_json(CountRequest { messages })?
            .body_mut()
            .read_json()?;
        Ok(count.input_tokens)
    }
}
