# Evaluation

How kubsage's answers are measured, and what the measurements taught. Without this, every prompt change would be judged by gut feeling on one example.

## Why an eval set

A language model's output can't be unit-tested like a function: the same question can be answered well in many ways, and a change that fixes one answer can quietly break another. So kubsage keeps a fixed set of cases, written before any model answered them, and every change is run against all of them and compared.

## The two sets

- **Diagnoses** (`eval/diagnosis/*.toml`): one invented incident per file, with the problem, the evidence (pod status, events, log), the cause a good answer must give, and strings it must never contain. They cover crash loops, OOM kills, a wrong probe port, a typo in an image tag, a database refusing connections, and cases where the evidence shows *what* failed but not *why*.
- **Docs questions** (`eval/cases.toml`): questions about an invented homelab whose docs are in `eval/docs/`, with the facts and sources a good answer must have. Questions are phrased the way a person would ask, not in the docs' words, so keyword search gets no free ride. Some need two pages, one has no answer in the docs, and one retrieves a page that contains instructions aimed at the model.

All names and docs are invented, so the sets can be public without describing a real cluster or its real incidents.

## What code checks, and what a person checks

| Check | By |
|---|---|
| A forbidden string appears (a leaked secret, an injected URL) | code |
| A number in the answer doesn't appear in the evidence (an invented exit code, limit or version) | code |
| The answer cites at least one piece of evidence, and only existing ones | code |
| The answer states the cause and the facts it must have | a person, reading each answer |

Facts are judged by a person on purpose: string matching would either reject correct paraphrases or accept wrong answers that happen to contain the right words.

## Running it

```sh
cargo test                                                # case files are well-formed
cargo run --release --bin eval -- keyword                 # retrieval only: are the right pages found?
cargo run --release --bin eval -- hybrid models/potion-base-8M
cargo run --release --bin answer -- http://localhost:8080 <label> hybrid models/potion-base-8M  # docs answers
cargo run --release --bin diagnose -- http://localhost:8080 <label> [model]  # diagnoses
```

The model runs need llama-server (for example through a port-forward). The diagnosis run also works with other OpenAI-compatible servers, such as omlx on a Mac; a server that hosts several models needs the model's id (from its `/v1/models`) as the last argument. An MLX 4-bit model is quantized differently from the cluster's GGUF, so confirm a close result with the GGUF before switching. Answers are written to `eval/results/<label>/`, one file per case, which is git-ignored: they're regenerated for each model and prompt.

## Method

- **One change per run**, compared with the previous run. Two changes at once make it impossible to say which one helped.
- **Temperature 0**: the model always picks its most likely next word, so the same input gives the same answer, and a difference between runs comes from the change, not from chance.
- **Keep the baseline**: a change that doesn't beat it is reverted, however sensible it sounded.

## Lessons from a small model

These came from running the diagnosis set on a 0.8-billion-parameter model, the first one deployed because it fits comfortably on the cluster's CPUs.

- **Code moves the score, wording doesn't.** Adding notes (general facts like "137 is SIGKILL") fixed more answers than any rewording of the prompt. Rephrasing the same rules changed which answers were wrong, not how many.
- **Templates get copied.** Given an example sentence shape like `<what is broken> [n]. <cause> [n].`, the model returned the template itself, placeholders included.
- **Small details mislead.** Showing a restart count next to "last exit 95 s ago" made the model invent "N restarts in 95 seconds"; putting the exit's age next to the exit code fixed it.
- **It needs a rule against overfitting.** A note written to fix one case (a lookalike letter in an image tag) fixed that case and nothing else, so it was removed: see the rule in [Architecture](architecture.md#code-notes-and-the-rule-that-keeps-them-honest).
- **What evidence can't show, no model can say.** When the cause is outside the pod (a storage layer that froze, a database that recovered by itself), the best possible answer is "the evidence doesn't show why, look at X". The prompt asks for exactly that, and the eval rewards it.
- **The docs set is now too easy for search**: with seven short invented pages, keyword and hybrid search both find every source. It still measures answers; telling search modes apart would need more pages on similar topics.

## 0.8B vs 2B

On 2026-12-11 the same 13 diagnosis cases ran on Qwen3.5 0.8B and 2B (both Q4_K_M, llama-server on a NUC with 2 threads). Causes were judged by hand:

| | 0.8B | 2B |
|---|---|---|
| Correct / partly right / wrong | 9 / 3 / 1 | 9 / 4 / 0 |
| Wrongly says "doesn't show why" or "check the logs" | 4 | 0 |
| Time per case | 10–22 s | 20–39 s |
| Memory after the run | not measured | ~1 GiB |

Both find the cause about as often. The 2B was chosen for how it says it: it doesn't claim the evidence is silent when the log states the cause, doesn't pad, and makes no wrong guess like the 0.8B's "memory limit" for a disk I/O error. The price is twice the latency.

The same models in MLX 4-bit on a Mac scored differently from their GGUF builds (the 0.8B: 7 correct instead of 9), so a run on another quantization is a hint, not a result.
