use std::{
    fs,
    net::Ipv4Addr,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    task::JoinHandle,
};

use super::models::download_from;
use super::*;
use crate::{SttConfig, SttEnv, available_stt_providers, get_stt, resolve_stt_model};

const TEST_MODEL: WhisperModel = WhisperModel {
    id: "test",
    file_name: "test.bin",
    size_bytes: 11,
    sha256: "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9",
    description: "Local download verification fixture.",
};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "parley-whisper-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[tokio::test]
async fn wav_requires_mono_16_khz_and_empty_audio_skips_model_loading() {
    let dir = TempDir::new();
    let wav = dir.0.join("track.wav");
    let write_wav = |channels, sample_rate, samples: &[i16]| {
        let mut writer = hound::WavWriter::create(
            &wav,
            hound::WavSpec {
                channels,
                sample_rate,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for &sample in samples {
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
    };

    for (channels, rate, samples) in [(1, 8_000, &[0][..]), (2, 16_000, &[0, 0][..])] {
        write_wav(channels, rate, samples);
        assert_eq!(
            read_audio(&wav).unwrap_err().to_string(),
            "Local Whisper requires 16 kHz mono 16-bit PCM WAV."
        );
    }
    write_wav(1, 16_000, &[i16::MIN]);
    assert_eq!(read_audio(&wav).unwrap(), [-1.0]);

    // An installed-size file with no model weights can pass lookup but cannot load.
    let model = whisper_model("tiny").unwrap();
    fs::File::create(dir.0.join(model.file_name))
        .unwrap()
        .set_len(model.size_bytes)
        .unwrap();
    let stt = WhisperTranscriber::new(&dir.0, model.id).unwrap();
    write_wav(1, 16_000, &[]);
    assert_eq!(
        stt.transcribe(&wav, TranscribeOptions::default())
            .await
            .unwrap(),
        Transcript::default()
    );
}

#[test]
fn catalog_lists_only_complete_models_and_removes_them() {
    let dir = TempDir::new();
    let model = whisper_model("tiny").unwrap();
    assert!(whisper_model("../tiny").is_none());
    let file = dir.0.join(model.file_name);
    fs::File::create(file.with_extension("bin.part"))
        .unwrap()
        .set_len(model.size_bytes)
        .unwrap();
    fs::write(&file, b"incomplete").unwrap();
    assert!(list_whisper_models(&dir.0).unwrap().is_empty());

    fs::File::create(&file)
        .unwrap()
        .set_len(model.size_bytes)
        .unwrap();
    assert_eq!(list_whisper_models(&dir.0).unwrap(), [model]);
    remove_whisper_model(&dir.0, "tiny").unwrap();
    remove_whisper_model(&dir.0, "tiny").unwrap();
    assert!(!file.exists());
    assert!(list_whisper_models(&dir.0).unwrap().is_empty());
}

#[test]
fn provider_requires_a_model_but_no_api_key() {
    let dir = TempDir::new();
    let env = SttEnv {
        whisper_models_dir: Some(&dir.0),
        ..Default::default()
    };
    let provider = || {
        available_stt_providers(&env)
            .into_iter()
            .find(|provider| provider.provider == "whisper")
            .unwrap()
    };
    assert!(!provider().ok);
    assert_eq!(provider().label, "Local Whisper (built in)");
    assert!(provider().models.contains(&"tiny"));

    let cfg = SttConfig {
        stt_provider: Some("whisper"),
        stt_model: Some("tiny"),
        ..Default::default()
    };
    assert_eq!(resolve_stt_model(&cfg, None), Some("tiny"));
    assert!(get_stt(&cfg, &env).is_err());
    let model = whisper_model("tiny").unwrap();
    fs::File::create(dir.0.join(model.file_name))
        .unwrap()
        .set_len(model.size_bytes)
        .unwrap();
    assert!(provider().ok);
    assert!(get_stt(&cfg, &env).is_ok());
}

async fn serve(body: &'static [u8], expected_len: usize) -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = BufReader::new(socket);
        let mut line = String::new();
        loop {
            line.clear();
            assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                break;
            }
        }
        socket
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {expected_len}\r\nConnection: close\r\n\r\n"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        socket.write_all(body).await.unwrap();
        if body.len() < expected_len {
            std::future::pending::<()>().await;
        }
    });
    (url, task)
}

#[tokio::test]
async fn verifies_a_streamed_download_before_publishing_it() {
    let dir = TempDir::new();
    let (url, server) = serve(b"hello world", 11).await;
    let mut progress = Vec::new();
    download_from(
        &dir.0,
        &TEST_MODEL,
        &url,
        &CancellationToken::new(),
        |done, total| {
            assert!(!dir.0.join(TEST_MODEL.file_name).exists());
            progress.push((done, total));
        },
    )
    .await
    .unwrap();
    server.await.unwrap();
    assert_eq!(
        fs::read(dir.0.join(TEST_MODEL.file_name)).unwrap(),
        b"hello world"
    );
    assert_eq!(progress.first(), Some(&(0, 11)));
    assert_eq!(progress.last(), Some(&(11, 11)));
    assert!(!dir.0.join("test.bin.part").exists());
}

#[tokio::test]
async fn a_part_file_left_by_a_crash_does_not_block_the_download() {
    let dir = TempDir::new();
    fs::write(dir.0.join("test.bin.part"), b"left by a crash").unwrap();
    let (url, server) = serve(b"hello world", 11).await;
    download_from(
        &dir.0,
        &TEST_MODEL,
        &url,
        &CancellationToken::new(),
        |_, _| {},
    )
    .await
    .unwrap();
    server.await.unwrap();
    assert_eq!(
        fs::read(dir.0.join(TEST_MODEL.file_name)).unwrap(),
        b"hello world"
    );
    assert!(!dir.0.join("test.bin.part").exists());
}

#[tokio::test]
async fn a_checksum_mismatch_preserves_the_installed_model_and_leaves_no_partial() {
    let dir = TempDir::new();
    let existing = dir.0.join(TEST_MODEL.file_name);
    fs::write(&existing, b"previous model").unwrap();
    let (url, server) = serve(b"hello there", 11).await;
    let error = download_from(
        &dir.0,
        &TEST_MODEL,
        &url,
        &CancellationToken::new(),
        |_, _| {},
    )
    .await
    .unwrap_err();
    server.await.unwrap();
    assert!(error.to_string().contains("SHA-256"));
    assert_eq!(fs::read(existing).unwrap(), b"previous model");
    assert!(!dir.0.join("test.bin.part").exists());
}

#[tokio::test]
async fn cancels_while_the_http_body_is_stalled_and_leaves_no_partial() {
    let dir = TempDir::new();
    let (url, server) = serve(b"hello", 11).await;
    let cancel = CancellationToken::new();
    let received = tokio::sync::Notify::new();
    let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            download_from(&dir.0, &TEST_MODEL, &url, &cancel, |done, _| {
                if done > 0 {
                    received.notify_one();
                }
            }),
            async {
                received.notified().await;
                cancel.cancel();
            }
        )
    })
    .await
    .unwrap();
    server.abort();
    assert!(result.unwrap_err().to_string().contains("cancelled"));
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
}

/// Put `ggml-tiny.bin` in `target/local-whisper/models/` and install `ffmpeg`.
/// Run `cargo test -p stt-client --features whisper-model-tests --locked tiny_transcribes_fixture`.
#[cfg(feature = "whisper-model-tests")]
#[tokio::test]
async fn tiny_transcribes_fixture() {
    use std::process::Command;

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let models = root.join("target/local-whisper/models");
    let cfg = SttConfig {
        stt_provider: Some("whisper"),
        stt_model: Some("tiny"),
        ..Default::default()
    };
    let stt = get_stt(
        &cfg,
        &SttEnv {
            whisper_models_dir: Some(&models),
            ..Default::default()
        },
    )
    .unwrap_or_else(|error| panic!("{error} Expected ggml-tiny.bin under {}.", models.display()));
    let dir = TempDir::new();
    let speech = dir.0.join("speech.wav");
    let output = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(root.join("e2e/voice/clips/feeder1-seg0.ogg"))
        .args(["-ar", "16000", "-ac", "1", "-c:a", "pcm_s16le"])
        .arg(&speech)
        .output()
        .expect("ffmpeg is required to convert the speech fixture to the pipeline WAV format");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let transcript = stt
        .transcribe(&speech, TranscribeOptions::default())
        .await
        .unwrap();
    assert_eq!(transcript.language.as_deref(), Some("en"));
    assert!(
        transcript
            .language_probability
            .is_some_and(|p| (0.8..=1.0).contains(&p))
    );
    assert!(
        transcript.text.to_lowercase().contains("decorative art"),
        "{}",
        transcript.text
    );
    let first = transcript.words.first().unwrap();
    let last = transcript.words.last().unwrap();
    assert!(last.end.unwrap() > first.end.unwrap() + 10.0);
    for word in &transcript.words {
        let (start, end) = (word.start.unwrap(), word.end.unwrap());
        assert!(start >= 0.0 && end >= start && end <= 22.8);
    }

    let pcm = include_bytes!(
        "../../../../test/fixtures/capture-spike/123456789012345678_1796688000123.pcm"
    );
    let capture = dir.0.join("capture.wav");
    let mut writer = hound::WavWriter::create(
        &capture,
        hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for sample in pcm.chunks_exact(2) {
        writer
            .write_sample(i16::from_le_bytes([sample[0], sample[1]]))
            .unwrap();
    }
    writer.finalize().unwrap();
    let short = stt
        .transcribe(
            &capture,
            TranscribeOptions {
                model: None,
                language: Some("en"),
            },
        )
        .await
        .unwrap();
    assert!(short.text.is_empty());
    assert!(short.words.is_empty());
    assert_eq!(short.language.as_deref(), Some("en"));
    assert_eq!(short.language_probability, None);

    // The model stays loaded for the next track, and only the latest use's timer unloads it.
    let last_use = LOADED.lock().await.as_ref().unwrap().last_use;
    unload_when_idle(last_use - 1, Duration::ZERO).await;
    assert!(LOADED.lock().await.is_some());
    unload_when_idle(last_use, Duration::ZERO).await;
    assert!(LOADED.lock().await.is_none());
}
