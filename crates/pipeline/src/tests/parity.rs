use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use serde_json::{Value, json};
use store::{Store, UtteranceContent};
use stt_client::SttEnv;
use summarizers::Env;

use crate::{RetryOptions, build_transcript, compute_talk_time, retry_meeting, wav_header};

use super::{SYNTHETIC_AUTH, TestDir, TestServer};

fn node(script: &str, dir: &Path, args: &[&str]) -> Output {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = Command::new("node")
        .arg(root.join("test/fixtures/pipeline").join(script))
        .args(args)
        .env_clear()
        .envs(std::env::var_os("PATH").map(|path| ("PATH", path)))
        .current_dir(dir)
        .output()
        .expect("run Node pipeline fixture");
    assert!(
        output.status.success(),
        "{script} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

#[test]
fn transcript_and_talk_time_match_node_goldens_byte_for_byte() {
    let dir = TestDir::new();
    node(
        "generate-goldens",
        dir.path(),
        &[dir.path().to_str().unwrap()],
    );
    let input: Vec<Vec<Value>> =
        serde_json::from_slice(&fs::read(dir.path().join("utterances.json")).unwrap()).unwrap();
    let utterances: Vec<Vec<_>> = input
        .iter()
        .map(|set| {
            set.iter()
                .map(|u| UtteranceContent {
                    user_id: u["userId"].as_str().map(str::to_owned),
                    display_name: u["displayName"].as_str().map(str::to_owned),
                    start_ms: u["startMs"].as_i64(),
                    end_ms: u["endMs"].as_i64(),
                    text: u["text"].as_str().map(str::to_owned),
                })
                .collect()
        })
        .collect();
    let transcripts: Vec<_> = utterances.iter().map(|set| build_transcript(set)).collect();
    let talk_time: Vec<_> = utterances
        .iter()
        .map(|set| compute_talk_time(set))
        .collect();
    assert_eq!(
        serde_json::to_string(&transcripts).unwrap(),
        fs::read_to_string(dir.path().join("transcripts.json")).unwrap()
    );
    assert_eq!(
        serde_json::to_string(&talk_time).unwrap(),
        fs::read_to_string(dir.path().join("talk-time.json")).unwrap()
    );
}

#[tokio::test]
async fn rust_retries_a_node_meeting_and_node_reads_the_completed_meeting() {
    let dir = TestDir::new();
    let dir_str = dir.path().to_str().unwrap();
    let fixture = node("cross-runtime-retry", dir.path(), &["seed", dir_str]);
    let id: i64 = String::from_utf8(fixture.stdout).unwrap().parse().unwrap();
    let pcm_name = "123456789012345678_1796688000123.pcm";
    let pcm = fs::read(dir.path().join("audio").join(id.to_string()).join(pcm_name)).unwrap();
    let mut server = TestServer::transcriptions(json!({
        "text": "synthetic fixture speech",
        "words": [{ "word": "speech", "start": 0.01, "end": 0.02 }],
    }))
    .await;
    let store = Store::open(dir.path().join("retry-fixture.db")).unwrap();
    let result = retry_meeting(
        &store,
        id,
        RetryOptions {
            data_dir: dir.path(),
            env: &Env::default(),
            stt_env: &SttEnv {
                openai_base_url: Some(&server.base_url),
                openai_api_key: Some(SYNTHETIC_AUTH),
                ..SttEnv::default()
            },
            deliver: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        json!(result),
        json!({"ok": true, "action": "retranscribe", "status": "done", "empty": false})
    );
    let upload = server.uploads.try_recv().unwrap();
    assert_eq!(upload.filename, "123456789012345678_1796688000123.wav");
    assert_eq!(upload.fields["model"], "whisper-1");
    assert_eq!(upload.fields["language"], "en");
    assert_eq!(upload.wav[..44], wav_header(pcm.len() as u64).unwrap());
    assert_eq!(upload.wav[44..], pcm);
    drop(store);
    node(
        "cross-runtime-retry",
        dir.path(),
        &["verify", dir_str, &id.to_string()],
    );
}
