import io, wave, struct
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from threading import Event
from types import SimpleNamespace

import numpy as np
import pytest
from fastapi.testclient import TestClient

import server
from server import app, _candidates, _state


@pytest.fixture(autouse=True)
def isolate_state(monkeypatch, tmp_path):
    hub_cache = tmp_path / "existing-hub"
    monkeypatch.setattr(server, "HF_HUB_CACHE", hub_cache)
    monkeypatch.setattr(server, "HF_HOME", tmp_path)
    monkeypatch.setattr(server, "_downloads", {})
    for name in ("small", "medium", "large-v3"):
        cache_whisper(hub_cache, name)

    def no_network(*args, **kwargs):
        pytest.fail("Unexpected model download")

    monkeypatch.setattr("huggingface_hub.snapshot_download", no_network)
    for key in _state:
        monkeypatch.setitem(_state, key, None)
    for key, value in server._usage.items():
        monkeypatch.setitem(server._usage, key, value)


def make_wav(samples, rate=16000):
    buf = io.BytesIO()
    with wave.open(buf, "wb") as w:
        w.setnchannels(1); w.setsampwidth(2); w.setframerate(rate)
        w.writeframes(samples)
    buf.seek(0)
    return buf


def make_silent_wav(seconds=1, rate=16000):
    return make_wav(bytes(2 * rate * seconds), rate)


class FakeModel:
    def transcribe(self, audio, **kwargs):
        assert isinstance(audio, np.ndarray) and audio.dtype == np.float32
        assert "word_timestamps" not in kwargs
        return [
            SimpleNamespace(text="  hello  ", start=0.0, end=0.6),
            SimpleNamespace(text=" world ", start=0.7, end=1.0),
        ], SimpleNamespace(language="en", language_probability=0.95)


def test_16_khz_wav_bypasses_pyav_and_keeps_only_whole_samples(monkeypatch):
    def unexpected_decode(*args):
        pytest.fail("16 kHz mono s16le WAV should bypass PyAV")

    monkeypatch.setattr(server, "decode_audio", unexpected_decode)
    wav = make_wav(struct.pack("<3h", 0, 16384, -32768)).getvalue()
    samples = server.load_audio(wav, "audio.wav")
    assert samples.dtype == np.float32
    np.testing.assert_array_equal(samples, [0.0, 0.5, -1.0])
    np.testing.assert_array_equal(server.load_audio(wav[:-1], "audio.wav"), [0.0, 0.5])


def test_8_khz_wav_is_resampled():
    samples = server.load_audio(make_silent_wav(rate=8000).getvalue(), "audio.wav")
    assert len(samples) == pytest.approx(16000, abs=32)


def test_headerless_sln_upload_uses_filename():
    _state.update(model=FakeModel(), model_name="small")
    response = TestClient(app).post(
        "/transcribe", files={"file": ("audio.sln", bytes(16000), "application/octet-stream")}
    )
    assert response.status_code == 200
    assert response.json()["text"] == "hello world"


def test_undecodable_upload_returns_422():
    _state.update(model=FakeModel(), model_name="small")
    response = TestClient(app).post(
        "/transcribe", files={"file": ("audio.wav", b"not audio", "audio/wav")}
    )
    assert response.status_code == 422


def test_health():
    client = TestClient(app)
    body = client.get("/health").json()
    assert body["status"] == "ok"
    assert body["engine"] is None


def model_status(client, model_id):
    return next(model for model in client.get("/models").json()["models"]
                if model["id"] == model_id)


def cache_whisper(tmp_path, model_id="small"):
    repo = f"Systran/faster-whisper-{model_id}"
    root = tmp_path / f"models--{repo.replace('/', '--')}"
    snapshot = root / "snapshots" / ("a" * 40)
    snapshot.mkdir(parents=True)
    (root / "refs").mkdir()
    (root / "refs" / "main").write_text(snapshot.name)
    for name in ("config.json", "model.bin", "tokenizer.json", "vocabulary.txt"):
        (snapshot / name).write_text("fixture")
    if "large-v3" in model_id:
        (snapshot / "preprocessor_config.json").write_text("fixture")
    return snapshot


def test_model_list_distinguishes_complete_caches_from_partial_downloads(tmp_path, monkeypatch):
    monkeypatch.setattr(server, "HF_HUB_CACHE", tmp_path, raising=False)
    small = cache_whisper(tmp_path)
    (cache_whisper(tmp_path, "tiny") / "model.bin").unlink()
    (cache_whisper(tmp_path, "large-v3") / "preprocessor_config.json").unlink()
    client = TestClient(app)
    body = client.get("/models").json()
    assert body["active"] is None
    assert {model["engine"] for model in body["models"]} == {"whisper", "moonshine", "parakeet"}
    assert all("source" not in model for model in body["models"])
    assert model_status(client, "small")["downloaded"] is True
    assert model_status(client, "tiny")["downloaded"] is False
    assert model_status(client, "large-v3")["downloaded"] is False
    assert model_status(client, "moonshine-small-en")["downloaded"] is False
    small.joinpath("tokenizer.json").unlink()
    assert model_status(client, "small")["downloaded"] is False


def test_download_returns_progress_and_deduplicates_requests(monkeypatch, tmp_path):
    from huggingface_hub import DryRunFileInfo

    monkeypatch.setattr(server, "HF_HUB_CACHE", tmp_path, raising=False)
    started, finish = Event(), Event()

    def snapshot(repo_id, **kwargs):
        assert repo_id == "Systran/faster-whisper-small"
        if kwargs.get("dry_run"):
            return [DryRunFileInfo("a" * 40, 100, "model.bin", "", False, True)]
        with kwargs["tqdm_class"](total=100, unit="B", desc="Reconstructing") as progress:
            progress.update(25)
            progress.refresh()
            started.set()
            assert finish.wait(3)
        return str(cache_whisper(tmp_path))

    monkeypatch.setattr("huggingface_hub.snapshot_download", snapshot)
    with TestClient(app) as client:
        try:
            response = client.post("/models/small/download")
            assert response.status_code == 202 and response.json() == {"state": "downloading"}
            assert started.wait(3)
            assert model_status(client, "small")["download"] == {
                "state": "downloading", "progress": 0.25, "error": None,
            }
            assert client.post("/models/small/download").status_code == 202
            assert client.delete("/models/small").status_code == 409
        finally:
            finish.set()
        assert wait_for_download(client, "small")["downloaded"] is True
        response = client.post("/models/small/download")
        assert response.status_code == 200
        assert response.json() == {"state": "idle", "downloaded": True}
        assert client.get("/models").json()["active"] is None


def wait_for_download(client, model_id):
    import time
    deadline = time.monotonic() + 3
    while True:
        status = model_status(client, model_id)
        if status["download"]["state"] != "downloading":
            return status
        assert time.monotonic() < deadline, status


def test_download_failure_is_visible_and_retryable(monkeypatch, tmp_path):
    monkeypatch.setattr(server, "HF_HUB_CACHE", tmp_path, raising=False)

    def download_failure(*args, **kwargs):
        raise OSError("download unavailable")

    monkeypatch.setattr("huggingface_hub.snapshot_download", download_failure)
    client = TestClient(app)
    assert client.post("/models/small/download").status_code == 202
    status = wait_for_download(client, "small")
    assert status["downloaded"] is False
    assert status["download"]["state"] == "failed"
    assert status["download"]["error"]
    monkeypatch.setattr("huggingface_hub.snapshot_download", lambda *a, **kw: []
                        if kw.get("dry_run") else str(cache_whisper(tmp_path)))
    assert client.post("/models/small/download").status_code == 202
    assert wait_for_download(client, "small")["downloaded"] is True


def test_unknown_model_is_rejected_by_every_action():
    client = TestClient(app)
    assert client.post("/models/not-a-model/download").status_code == 404
    assert client.delete("/models/not-a-model").status_code == 404
    response = client.post("/transcribe", files={"file": ("a.wav", make_silent_wav())},
                           data={"model": "not-a-model"})
    assert response.status_code == 400


def test_delete_refuses_an_in_use_model_then_unloads_and_removes_only_it(monkeypatch, tmp_path):
    monkeypatch.setattr(server, "HF_HUB_CACHE", tmp_path, raising=False)
    target, other = cache_whisper(tmp_path), cache_whisper(tmp_path, "tiny")
    started, finish = Event(), Event()

    class BlockingModel(FakeModel):
        def transcribe(self, audio, **kwargs):
            started.set()
            assert finish.wait(3)
            return super().transcribe(audio, **kwargs)

    _state.update(model=BlockingModel(), model_name="small")
    with ThreadPoolExecutor(max_workers=1) as pool:
        response = pool.submit(TestClient(app).post, "/transcribe",
                               files={"file": ("a.wav", make_silent_wav())})
        client = TestClient(app)
        try:
            assert started.wait(3)
            assert client.get("/models").json()["active"] == "small"
            assert client.delete("/models/small").status_code == 409
            assert target.is_dir()
        finally:
            finish.set()
        assert response.result(timeout=3).status_code == 200
    assert client.delete("/models/small").status_code == 200
    assert client.get("/health").json()["loaded"] is False
    assert client.get("/models").json()["active"] is None
    assert model_status(client, "small")["downloaded"] is False
    assert not target.exists() and other.is_dir()


def test_delete_whisper_reclaims_only_unreferenced_shared_blobs(tmp_path, monkeypatch):
    from huggingface_hub.utils import _shared_blobs

    monkeypatch.setattr(server, "HF_HUB_CACHE", tmp_path)
    removed = cache_whisper(tmp_path, "tiny")
    kept = cache_whisper(tmp_path, "small")

    def publish(snapshot, name, xet_hash, data):
        blob_dir = snapshot.parents[1] / "blobs"
        blob_dir.mkdir(exist_ok=True)
        blob = blob_dir / name
        blob.write_bytes(data)
        assert _shared_blobs.publish_blob_to_shared_store(
            blob_path=str(blob), xet_hash=xet_hash, cache_dir=tmp_path, expected_size=len(data))
        (snapshot / name).unlink()
        (snapshot / name).symlink_to(Path("../../blobs") / blob.name)
        return _shared_blobs.shared_blob_path(tmp_path, xet_hash)

    exclusive = publish(removed, "model.bin", "1" * 64, b"tiny weights")
    shared = publish(removed, "tokenizer.json", "2" * 64, b"tokenizer")
    publish(kept, "tokenizer.json", "2" * 64, b"tokenizer")

    client = TestClient(app)
    assert client.delete("/models/tiny").status_code == 200
    assert not removed.exists()
    assert not exclusive.exists()
    assert shared.is_file()
    assert (kept / "tokenizer.json").read_bytes() == b"tokenizer"


def test_delete_refuses_a_cache_root_redirect(tmp_path, monkeypatch):
    monkeypatch.setattr(server, "HF_HUB_CACHE", tmp_path)
    redirected = tmp_path / "models--Systran--faster-whisper-small"
    other = tmp_path / "other-cache"
    other.mkdir()
    (other / "keep").touch()
    redirected.symlink_to(other, target_is_directory=True)
    assert TestClient(app).delete("/models/small").status_code == 409
    assert (other / "keep").is_file()


@pytest.mark.parametrize("complete", [True, False])
def test_moonshine_download_only_prunes_stale_versions_after_success(tmp_path, monkeypatch, complete):
    from moonshine_voice import ModelArch
    from moonshine_voice import download

    model_id = "moonshine-tiny-en"
    model_dir = tmp_path / "parley" / model_id
    info = download.find_model_info("en", ModelArch.TINY_STREAMING)
    current = model_dir / info["download_url"].removeprefix("https://")
    previous = current.with_name("quantized_00_00_00")
    previous.mkdir(parents=True)
    unrelated = current.with_name("keep")
    unrelated.mkdir()
    outside = tmp_path / "other-model"
    outside.mkdir()
    redirected = current.with_name("quantized_00_00_01")
    redirected.symlink_to(outside, target_is_directory=True)

    def fake_download(info, cache_root, on_progress):
        assert cache_root == model_dir
        current.mkdir()
        files = download.get_components_for_model_info(info)
        for name in files if complete else files[:1]:
            (current / name).write_text("fixture")
        return str(current), info["model_arch"]

    monkeypatch.setattr(download, "download_model_from_info", fake_download)
    client = TestClient(app)
    assert model_status(client, model_id)["downloaded"] is False
    assert client.post(f"/models/{model_id}/download").status_code == 202
    status = wait_for_download(client, model_id)
    assert status["downloaded"] == complete
    assert status["download"]["state"] == ("idle" if complete else "failed")
    assert previous.exists() != complete
    assert current.is_dir() and unrelated.is_dir()
    assert redirected.is_symlink() and outside.is_dir()


@pytest.mark.parametrize("model_id,engine", [
    ("moonshine-tiny-es", "moonshine"),
    ("parakeet-tdt-0.6b-v3", "parakeet"),
])
def test_transcribe_downloads_for_the_selected_engine_and_reports_segment_times(
        monkeypatch, tmp_path, model_id, engine):
    from contextlib import contextmanager
    import moonshine_voice
    from moonshine_voice import download as moonshine_download
    import onnx_asr

    monkeypatch.setattr(server, "HF_HOME", tmp_path, raising=False)
    monkeypatch.setattr(server, "HF_HUB_CACHE", tmp_path / "hub", raising=False)

    def fake_moonshine_download(info, cache_root, on_progress):
        root = cache_root / info["download_url"].removeprefix("https://")
        root.mkdir(parents=True)
        for name in moonshine_download.get_components_for_model_info(info):
            (root / name).write_text("fixture")
        return str(root), info["model_arch"]

    class MoonshineStream:
        def start(self):
            pass

        def add_audio(self, audio, sample_rate):
            assert len(audio) == sample_rate == 16000

        def stop(self):
            return SimpleNamespace(lines=[SimpleNamespace(text=" hola ", start_time=0.25, duration=0.5)])

    class MoonshineModel:
        def __init__(self, model_path, model_arch, **kwargs):
            assert (model_path / "encoder.ort").is_file()

        @contextmanager
        def create_stream(self, **kwargs):
            yield MoonshineStream()

        def close(self):
            pass

    def fake_parakeet_download(repo_id, dry_run=False, **kwargs):
        assert repo_id in ("istupakov/parakeet-tdt-0.6b-v3-onnx", "istupakov/silero-vad-onnx")
        if dry_run:
            return []
        path = kwargs["local_dir"]
        path.mkdir(parents=True, exist_ok=True)
        for name in kwargs["allow_patterns"]:
            (path / name).write_text("fixture")
        return str(path)

    class ParakeetModel:
        def with_vad(self, vad):
            assert vad.is_file()
            return self

        def recognize(self, audio, **kwargs):
            assert audio.dtype == np.float32 and len(audio) == 16000
            return iter([SimpleNamespace(text=" hallo ", start=0.25, end=0.75)])

    def fake_parakeet_load(model, path, quantization):
        assert model == "nemo-parakeet-tdt-0.6b-v3" and quantization == "int8"
        assert (path / "encoder-model.int8.onnx").is_file()
        return ParakeetModel()

    if engine == "moonshine":
        monkeypatch.setattr(moonshine_download, "download_model_from_info", fake_moonshine_download)
        monkeypatch.setattr(moonshine_voice, "Transcriber", MoonshineModel)
    else:
        monkeypatch.setattr("huggingface_hub.snapshot_download", fake_parakeet_download)
        monkeypatch.setattr(onnx_asr, "load_model", fake_parakeet_load)
        monkeypatch.setattr(onnx_asr, "load_vad", lambda model, path: path / "silero_vad.onnx")

    client = TestClient(app)
    response = client.post("/transcribe", files={"file": ("a.wav", make_silent_wav())},
                           data={"model": model_id, "language": "de"})
    word, lang = ("hola", "es") if engine == "moonshine" else ("hallo", "de")
    assert response.status_code == 200
    assert response.json() == {"text": word, "language": lang, "language_probability": None,
                               "words": [{"word": word, "start": 0.25, "end": 0.75}]}
    assert model_status(client, model_id)["downloaded"] is True
    assert client.get("/health").json()["engine"] == engine
    assert client.get("/models").json()["active"] == model_id
    if engine == "parakeet":
        response = client.post("/transcribe", files={"file": ("a.wav", make_wav(bytes(640)))},
                               data={"model": model_id})
        assert response.status_code == 200 and response.json()["words"] == []
    assert client.delete(f"/models/{model_id}").status_code == 200
    assert not (tmp_path / "parley" / model_id).exists()
    assert client.get("/models").json()["active"] is None

def test_transcribe_returns_segment_timings_and_language_confidence():
    _state["model"] = FakeModel()
    _state["model_name"] = "small"  # match the default so get_model() reuses the fake, never builds a real model
    client = TestClient(app)
    wav = make_silent_wav()
    r = client.post("/transcribe", files={"file": ("a.wav", wav, "audio/wav")})
    assert r.status_code == 200
    assert r.json() == {
        "text": "hello world",
        "words": [
            {"word": "hello", "start": 0.0, "end": 0.6},
            {"word": "world", "start": 0.7, "end": 1.0},
        ],
        "language": "en",
        "language_probability": 0.95,
    }

def test_explicit_device_uses_its_default_compute_unless_overridden(monkeypatch):
    monkeypatch.setattr("server.STT_COMPUTE", "auto")
    for device, compute in [("cpu", "int8"), ("cuda", "float16")]:
        monkeypatch.setattr("server.STT_DEVICE", device)
        assert _candidates() == [(device, compute)]
    monkeypatch.setattr("server.STT_COMPUTE", "float32")
    assert _candidates() == [("cuda", "float32")]

def test_auto_falls_back_to_cpu_when_cuda_fails(monkeypatch):
    attempts = []
    def fake_ctor(name, device, compute_type):
        attempts.append((device, compute_type))
        if device == "cuda":
            raise RuntimeError("no CUDA runtime")
        return FakeModel()
    monkeypatch.setattr("server.WhisperModel", fake_ctor)
    server.get_model("small")
    assert attempts == [("cuda", "float16"), ("cpu", "int8")]
    assert _state["device"] == "cpu" and _state["compute"] == "int8"

def test_working_device_is_cached_across_rebuilds(monkeypatch):
    attempts = []
    def fake_ctor(name, device, compute_type):
        attempts.append(device)
        if device == "cuda":
            raise RuntimeError("no CUDA runtime")
        return FakeModel()
    monkeypatch.setattr("server.WhisperModel", fake_ctor)
    server.get_model("small")
    server.get_model("large-v3")  # model-name change forces a rebuild
    assert attempts == ["cuda", "cpu", "cpu"]  # cuda tried exactly once

def test_health_reports_device_and_compute(monkeypatch):
    monkeypatch.setattr("server.WhisperModel", lambda name, device, compute_type: FakeModel())
    server.get_model("small")
    body = TestClient(app).get("/health").json()
    assert body["device"] == "cuda" and body["compute"] == "float16"
    assert body["engine"] == "whisper"

def test_warmup_inference_failure_falls_back_to_cpu(monkeypatch):
    # Model construction can succeed on a broken cuda runtime (e.g. pip nvidia
    # libs missing from the loader path); the failure only surfaces on the
    # first real inference. get_model's warm-up call must catch that and fall
    # back to cpu instead of leaving a broken cuda model cached.
    class BrokenCudaModel:
        def __init__(self, device):
            self.device = device
        def transcribe(self, audio, **kwargs):
            if self.device == "cuda":
                raise RuntimeError("Library libcublas.so.12 is not found or cannot be loaded")
            return [], type("I", (), {"language": "en"})()

    attempts = []
    def fake_ctor(name, device, compute_type):
        attempts.append((device, compute_type))
        return BrokenCudaModel(device)
    monkeypatch.setattr("server.WhisperModel", fake_ctor)
    server.get_model("small")
    assert attempts == [("cuda", "float16"), ("cpu", "int8")]
    assert _state["device"] == "cpu" and _state["compute"] == "int8"

def test_transcribe_rebuilds_model_on_name_change(monkeypatch):
    # A model is warm under a different name; a request for "small" must rebuild.
    _state["model"] = FakeModel()
    _state["model_name"] = "large-v3"
    built = {}
    def fake_ctor(name, **kwargs):
        built["name"] = name
        return FakeModel()
    monkeypatch.setattr("server.WhisperModel", fake_ctor)
    client = TestClient(app)
    r = client.post("/transcribe",
                    files={"file": ("a.wav", make_silent_wav(), "audio/wav")},
                    data={"model": "small"})
    assert r.status_code == 200
    assert "models--Systran--faster-whisper-small" in Path(built["name"]).parts


def test_health_reports_batch_size(monkeypatch):
    monkeypatch.setattr("server.WhisperModel", lambda name, device, compute_type: FakeModel())
    server.get_model("small")  # device becomes 'cuda' (fake ctor never raises)
    body = TestClient(app).get("/health").json()
    assert "batch_size" in body
    assert body["batch_size"] == 8  # cuda default


def test_batch_size_disabled_uses_sequential(monkeypatch):
    # STT_BATCH_SIZE=0 disables batching; a FakeModel (no feature_extractor)
    # would also force the sequential path. Either way transcribe still works.
    monkeypatch.setattr("server.STT_BATCH_SIZE", 0)
    _state["model"] = FakeModel()
    _state["model_name"] = "small"
    assert server.get_batched(_state["model"]) is None  # disabled
    r = TestClient(app).post("/transcribe",
                             files={"file": ("a.wav", make_silent_wav(), "audio/wav")})
    assert r.json()["text"] == "hello world"


def test_fake_model_falls_back_to_sequential(monkeypatch):
    # A model without feature_extractor (the test fake) must not be wrapped in the
    # batched pipeline — get_batched returns None so transcribe stays sequential.
    monkeypatch.setattr("server.STT_BATCH_SIZE", None)  # per-device default (>0)
    _state.update(model=FakeModel(), model_name="small", device="cpu", compute="int8")
    assert server.get_batched(_state["model"]) is None


def test_batched_transcription_finishes_before_loading_a_different_model(monkeypatch):
    monkeypatch.setattr("server.STT_BATCH_SIZE", 4)
    small, medium = FakeModel(), FakeModel()
    small.feature_extractor = medium.feature_extractor = object()
    small_running, small_finish, medium_requested, medium_loaded = Event(), Event(), Event(), Event()
    batched_models = []

    def load(name, **kwargs):
        if "models--Systran--faster-whisper-small" in Path(name).parts:
            return small
        assert "models--Systran--faster-whisper-medium" in Path(name).parts
        medium_loaded.set()
        return medium

    def transcribe_batch(pipeline, audio, **kwargs):
        batched_models.append(pipeline.model)
        if pipeline.model is small:
            small_running.set()
            assert small_finish.wait(3)
        return pipeline.model.transcribe(audio)

    def request(name):
        if name == "medium":
            medium_requested.set()
        return TestClient(app).post("/transcribe", data={"model": name},
                                    files={"file": ("a.wav", make_silent_wav(), "audio/wav")})

    monkeypatch.setattr("server.WhisperModel", load)
    monkeypatch.setattr(server.BatchedInferencePipeline, "transcribe", transcribe_batch)
    with ThreadPoolExecutor(max_workers=2) as pool:
        first = pool.submit(request, "small")
        try:
            assert small_running.wait(3)
            second = pool.submit(request, "medium")
            assert medium_requested.wait(3)
            assert not medium_loaded.wait(0.1)
        finally:
            small_finish.set()
        assert first.result(timeout=3).status_code == 200
        assert second.result(timeout=3).status_code == 200
    assert medium_loaded.is_set()
    assert batched_models == [small, medium]


def test_batched_transcription_ends_at_spoken_words_and_drops_blank_segments(monkeypatch):
    monkeypatch.setattr("server.STT_BATCH_SIZE", 4)
    model = FakeModel()
    model.feature_extractor = object()
    _state.update(model=model, model_name="small")
    seen = {}

    def transcribe_batch(pipeline, audio, **kwargs):
        seen.update(kwargs)
        # Word-timestamped segments carry numpy floats.
        return [
            SimpleNamespace(text=" hello world ", start=np.float64(0.2), end=np.float64(1.0)),
            SimpleNamespace(text="  ", start=np.float64(1.0), end=np.float64(1.4)),
        ], SimpleNamespace(language="en", language_probability=0.95)

    monkeypatch.setattr(server.BatchedInferencePipeline, "transcribe", transcribe_batch)
    response = TestClient(app).post("/transcribe", files={"file": ("a.wav", make_silent_wav(), "audio/wav")})
    assert seen["word_timestamps"] is True and "without_timestamps" not in seen
    assert response.json()["words"] == [{"word": "hello world", "start": 0.2, "end": 1.0}]


# --- idle unload: free the model's RAM/VRAM between meetings ---

def loaded_on_cpu(idle_since=0.0):
    _state.update(model=FakeModel(), model_name="small", device="cpu", compute="int8", batched=None)
    server._usage.update(active=0, last_used=idle_since)
    return server

def test_idle_model_is_unloaded_after_timeout(monkeypatch):
    monkeypatch.setattr("server.STT_IDLE_UNLOAD_SECONDS", 60)
    server = loaded_on_cpu(idle_since=0.0)
    assert server.unload_if_idle(now=61.0) is True
    assert _state["model"] is None and _state["batched"] is None
    # The working device is kept so the reload skips the cuda probe.
    assert _state["device"] == "cpu" and _state["compute"] == "int8"

def test_model_stays_loaded_before_timeout(monkeypatch):
    monkeypatch.setattr("server.STT_IDLE_UNLOAD_SECONDS", 60)
    server = loaded_on_cpu(idle_since=0.0)
    assert server.unload_if_idle(now=59.0) is False
    assert _state["model"] is not None

def test_model_stays_loaded_while_a_request_is_in_flight(monkeypatch):
    monkeypatch.setattr("server.STT_IDLE_UNLOAD_SECONDS", 60)
    server = loaded_on_cpu(idle_since=0.0)
    server._usage["active"] = 1
    assert server.unload_if_idle(now=1000.0) is False
    assert _state["model"] is not None

def test_zero_idle_timeout_disables_unload(monkeypatch):
    monkeypatch.setattr("server.STT_IDLE_UNLOAD_SECONDS", 0)
    server = loaded_on_cpu(idle_since=0.0)
    assert server.unload_if_idle(now=10_000.0) is False
    assert _state["model"] is not None

def test_transcribe_after_unload_reloads_on_the_known_device(monkeypatch):
    monkeypatch.setattr("server.STT_IDLE_UNLOAD_SECONDS", 60)
    server = loaded_on_cpu(idle_since=0.0)
    server.unload_if_idle(now=61.0)
    attempts = []
    def fake_ctor(name, device, compute_type):
        attempts.append((device, compute_type))
        return FakeModel()
    monkeypatch.setattr("server.WhisperModel", fake_ctor)
    r = TestClient(app).post("/transcribe", files={"file": ("a.wav", make_silent_wav(), "audio/wav")})
    assert r.json()["text"] == "hello world"
    assert attempts == [("cpu", "int8")]
    assert server._usage["active"] == 0  # released after the request

def test_concurrent_requests_after_unload_build_the_model_once(monkeypatch):
    # The bot transcribes two speaker tracks at once. Both must share one
    # rebuilt model instead of each loading a copy (double RAM).
    import threading, time
    server = loaded_on_cpu()
    _state["model"] = None
    built = []
    def slow_ctor(name, device, compute_type):
        built.append(name)
        time.sleep(0.2)
        return FakeModel()
    monkeypatch.setattr("server.WhisperModel", slow_ctor)
    threads = [threading.Thread(target=server.get_model, args=("small",)) for _ in range(2)]
    for t in threads: t.start()
    for t in threads: t.join()
    assert len(built) == 1
    assert "models--Systran--faster-whisper-small" in Path(built[0]).parts

def test_health_reports_whether_the_model_is_loaded(monkeypatch):
    monkeypatch.setattr("server.STT_IDLE_UNLOAD_SECONDS", 60)
    server = loaded_on_cpu(idle_since=0.0)
    assert TestClient(app).get("/health").json()["loaded"] is True
    server.unload_if_idle(now=61.0)
    body = TestClient(app).get("/health").json()
    assert body["loaded"] is False and body["model"] == "small"


def test_faster_whisper_can_decode_a_wav_with_the_installed_av(tmp_path):
    # Real decode, no fake model: PyAV 19 dropped the `metadata_errors` argument
    # that faster-whisper 1.2.1 passes, which made every /transcribe return 500.
    from faster_whisper.audio import decode_audio
    path = tmp_path / "a.wav"
    path.write_bytes(make_silent_wav(seconds=1).getvalue())
    audio = decode_audio(str(path), sampling_rate=16000)
    assert len(audio) == 16000
