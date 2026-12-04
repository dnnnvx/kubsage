//! The kubsage server. Configuration comes from the environment and is checked at startup: a bad
//! value stops the process here, not on the first alert.
//!
//! | Variable | Default | Meaning |
//! |---|---|---|
//! | `KUBSAGE_LLAMA_URL` | required | llama-server base URL |
//! | `KUBSAGE_DOCS` | required | directory containing `docs/*.md` (and `.revision`), reloaded when it changes |
//! | `KUBSAGE_SEARCH` | `hybrid` | `keyword`, `semantic` or `hybrid` |
//! | `KUBSAGE_POTION` | none | Potion model directory, needed unless `keyword` |
//! | `KUBSAGE_LISTEN` | `0.0.0.0:8080` | address to listen on |
//! | `KUBSAGE_KUBE_CONTEXT` | none | kubeconfig context, for runs outside the cluster |
//!
//! Locally, against the cluster (llama-server through a port-forward):
//!
//! ```sh
//! KUBSAGE_LLAMA_URL=http://localhost:8080 KUBSAGE_DOCS=eval KUBSAGE_POTION=models/potion-base-8M \
//!   KUBSAGE_LISTEN=127.0.0.1:8090 KUBSAGE_KUBE_CONTEXT=homelab cargo run --release
//! ```

use std::env;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kube::config::{KubeConfigOptions, Kubeconfig};
use kubsage::backend::Live;
use kubsage::docs::{self, Search, Slot};
use kubsage::retrieve::Mode;
use kubsage::server;
use kubsage::service::Service;
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};

type Error = Box<dyn std::error::Error + Send + Sync>;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Error> {
    let llama_url = required("KUBSAGE_LLAMA_URL")?;
    let docs_dir = PathBuf::from(required("KUBSAGE_DOCS")?);
    let mode: Mode = optional("KUBSAGE_SEARCH")
        .unwrap_or_else(|| "hybrid".to_owned())
        .parse()?;
    let potion = optional("KUBSAGE_POTION").map(PathBuf::from);
    let listen = optional("KUBSAGE_LISTEN").unwrap_or_else(|| "0.0.0.0:8080".to_owned());
    // The docs may arrive after startup (the sidecar publishes them), the model can't: a missing
    // model is a configuration mistake, so it stops the server now.
    if mode.needs_model() && !potion.as_deref().is_some_and(Path::is_dir) {
        return Err(format!("{mode:?} search needs KUBSAGE_POTION, a model directory").into());
    }
    let kube = kube_client(optional("KUBSAGE_KUBE_CONTEXT")).await?;

    // `/diagnose` works without docs; `/ask` fails as unavailable until the first load.
    let slot = Slot::default();
    tokio::spawn(docs::watch(
        Arc::clone(&slot),
        docs_dir,
        Search { mode, potion },
    ));
    let service = Service::start(Live::new(kube, llama_url, slot));
    let listener = TcpListener::bind(&listen).await?;
    eprintln!("listening on {listen}, search {mode:?}");
    axum::serve(listener, server::router(service))
        .with_graceful_shutdown(terminated())
        .await?;
    Ok(())
}

/// In the cluster: the pod's service account. Outside: the named kubeconfig context, never
/// whichever one happens to be current.
async fn kube_client(context: Option<String>) -> Result<kube::Client, Error> {
    let config = match context {
        Some(context) => {
            let options = KubeConfigOptions {
                context: Some(context),
                ..KubeConfigOptions::default()
            };
            kube::Config::from_custom_kubeconfig(Kubeconfig::read()?, &options).await?
        }
        None => kube::Config::incluster()?,
    };
    Ok(kube::Client::try_from(config)?)
}

/// SIGTERM (a rollout) or Ctrl-C: stop accepting, let answers in progress finish.
async fn terminated() {
    let Ok(mut term) = signal(SignalKind::terminate()) else {
        return;
    };
    tokio::select! {
        _ = term.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
    eprintln!("shutting down");
}

fn required(name: &str) -> Result<String, Error> {
    optional(name).ok_or_else(|| format!("{name} is required").into())
}

fn optional(name: &str) -> Option<String> {
    env::var(name).ok().filter(|value| !value.is_empty())
}
