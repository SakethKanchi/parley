// Process the capture-only recorder's finalized tracks through the production pipeline.
use std::{env, path::PathBuf, sync::Arc};

use anyhow::{Context, Result, bail, ensure};
use pipeline::{RetryAction, RetryOptions, retry_meeting};
use store::Store;
use stt_client::{SidecarController, SttEnv, use_sidecar_lease};
use summarizers::Env;

#[tokio::main]
async fn main() -> Result<()> {
    let id = env::args()
        .nth(1)
        .context("expected a meeting ID")?
        .parse()?;
    let data_dir = PathBuf::from(env::var_os("DATA_DIR").context("DATA_DIR is required")?);
    let stt_url = env::var("STT_URL").context("STT_URL is required")?;
    let store = Store::open(data_dir.join("meetings.db"))?;
    ensure!(store.get_meeting(id)?.is_some(), "unknown meeting {id}");
    let sidecar = Arc::new(
        SidecarController::new(&env::current_dir()?, Some(&stt_url)).map_err(anyhow::Error::msg)?,
    );
    use_sidecar_lease(Some(&sidecar));
    let result = retry_meeting(
        &store,
        id,
        RetryOptions {
            data_dir: &data_dir,
            env: &Env::default(),
            stt_env: &SttEnv {
                stt_url: Some(&stt_url),
                ..Default::default()
            },
            deliver: None,
        },
    )
    .await;
    let stopped = sidecar.stop().await;
    let result = result?;
    stopped.map_err(anyhow::Error::msg)?;

    if result.action == RetryAction::None {
        // Score missing audio as a capture failure.
        store.set_meeting_status(id, "empty", None)?;
    } else if !result.ok {
        bail!(
            "transcribe meeting {id}: {}",
            result.reason.as_deref().unwrap_or("transcription failed")
        );
    }
    Ok(())
}
