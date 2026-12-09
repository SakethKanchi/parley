import io, wave, struct
from fastapi.testclient import TestClient
from server import app, _candidates, _state

def make_silent_wav(seconds=1, rate=16000):
    buf = io.BytesIO()
    with wave.open(buf, "wb") as w:
        w.setnchannels(1); w.setsampwidth(2); w.setframerate(rate)
        w.writeframes(struct.pack("<" + "h" * rate * seconds, *([0] * rate * seconds)))
    buf.seek(0)
    return buf

class FakeModel:
    def transcribe(self, path, **kwargs):
        seg = type("S", (), {"text": "hello world", "start": 0.0, "end": 1.0,
                             "words": [type("W", (), {"word": "hello", "start": 0.0, "end": 0.5})()]})()
        info = type("I", (), {"language": "en"})()
        return [seg], info

def test_health():
    client = TestClient(app)
    assert client.get("/health").json()["status"] == "ok"

def test_transcribe_returns_text(monkeypatch):
    _state["model"] = FakeModel()
    _state["model_name"] = "small"  # match the default so get_model() reuses the fake, never builds a real model
    client = TestClient(app)
    wav = make_silent_wav()
    r = client.post("/transcribe", files={"file": ("a.wav", wav, "audio/wav")})
    body = r.json()
    assert body["text"] == "hello world"
    assert body["words"][0]["word"] == "hello"

def reset_state():
    _state.update(model=None, model_name=None, device=None, compute=None, batched=None)

def test_explicit_device_uses_its_default_compute_unless_overridden(monkeypatch):
    reset_state()
    monkeypatch.setattr("server.STT_COMPUTE", "auto")
    for device, compute in [("cpu", "int8"), ("cuda", "float16")]:
        monkeypatch.setattr("server.STT_DEVICE", device)
        assert _candidates() == [(device, compute)]
    monkeypatch.setattr("server.STT_COMPUTE", "float32")
    assert _candidates() == [("cuda", "float32")]

def test_auto_falls_back_to_cpu_when_cuda_fails(monkeypatch):
    reset_state()
    attempts = []
    def fake_ctor(name, device, compute_type):
        attempts.append((device, compute_type))
        if device == "cuda":
            raise RuntimeError("no CUDA runtime")
        return FakeModel()
    monkeypatch.setattr("server.WhisperModel", fake_ctor)
    import server
    server.get_model("small")
    assert attempts == [("cuda", "float16"), ("cpu", "int8")]
    assert _state["device"] == "cpu" and _state["compute"] == "int8"

def test_working_device_is_cached_across_rebuilds(monkeypatch):
    reset_state()
    attempts = []
    def fake_ctor(name, device, compute_type):
        attempts.append(device)
        if device == "cuda":
            raise RuntimeError("no CUDA runtime")
        return FakeModel()
    monkeypatch.setattr("server.WhisperModel", fake_ctor)
    import server
    server.get_model("small")
    server.get_model("large")  # model-name change forces a rebuild
    assert attempts == ["cuda", "cpu", "cpu"]  # cuda tried exactly once

def test_health_reports_device_and_compute(monkeypatch):
    reset_state()
    monkeypatch.setattr("server.WhisperModel", lambda name, device, compute_type: FakeModel())
    import server
    server.get_model("small")
    body = TestClient(app).get("/health").json()
    assert body["device"] == "cuda" and body["compute"] == "float16"

def test_warmup_inference_failure_falls_back_to_cpu(monkeypatch):
    # Model construction can succeed on a broken cuda runtime (e.g. pip nvidia
    # libs missing from the loader path); the failure only surfaces on the
    # first real inference. get_model's warm-up call must catch that and fall
    # back to cpu instead of leaving a broken cuda model cached.
    reset_state()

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
    import server
    server.get_model("small")
    assert attempts == [("cuda", "float16"), ("cpu", "int8")]
    assert _state["device"] == "cpu" and _state["compute"] == "int8"

def test_transcribe_rebuilds_model_on_name_change(monkeypatch):
    # A model is warm under a different name; a request for "small" must rebuild.
    _state["model"] = FakeModel()
    _state["model_name"] = "large"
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
    assert built["name"] == "small"  # rebuilt with the requested model, not stale "large"


def test_health_reports_batch_size(monkeypatch):
    reset_state()
    monkeypatch.setattr("server.WhisperModel", lambda name, device, compute_type: FakeModel())
    import server
    server.get_model("small")  # device becomes 'cuda' (fake ctor never raises)
    body = TestClient(app).get("/health").json()
    assert "batch_size" in body
    assert body["batch_size"] == 8  # cuda default


def test_batch_size_disabled_uses_sequential(monkeypatch):
    # STT_BATCH_SIZE=0 disables batching; a FakeModel (no feature_extractor)
    # would also force the sequential path. Either way transcribe still works.
    reset_state()
    monkeypatch.setattr("server.STT_BATCH_SIZE", 0)
    _state["model"] = FakeModel()
    _state["model_name"] = "small"
    import server
    assert server.get_batched(_state["model"]) is None  # disabled
    r = TestClient(app).post("/transcribe",
                             files={"file": ("a.wav", make_silent_wav(), "audio/wav")})
    assert r.json()["text"] == "hello world"


def test_fake_model_falls_back_to_sequential(monkeypatch):
    # A model without feature_extractor (the test fake) must not be wrapped in the
    # batched pipeline — get_batched returns None so transcribe stays sequential.
    reset_state()
    monkeypatch.setattr("server.STT_BATCH_SIZE", None)  # per-device default (>0)
    _state.update(model=FakeModel(), model_name="small", device="cpu", compute="int8")
    import server
    assert server.get_batched(_state["model"]) is None


def test_batched_transcription_uses_the_requests_model_after_a_model_switch(monkeypatch):
    import server
    reset_state()
    monkeypatch.setattr("server.STT_BATCH_SIZE", 4)
    small, medium = FakeModel(), FakeModel()
    small.feature_extractor = medium.feature_extractor = object()
    models = {"small": small, "medium": medium}
    monkeypatch.setattr("server.WhisperModel", lambda name, **kwargs: models[name])

    get_model = server.get_model

    def load_then_switch(name):
        model = get_model(name)
        get_model("medium")
        return model

    batched_models = []

    def transcribe_batch(pipeline, path, **kwargs):
        batched_models.append(pipeline.model)
        return pipeline.model.transcribe(path, **kwargs)

    monkeypatch.setattr("server.get_model", load_then_switch)
    monkeypatch.setattr(server.BatchedInferencePipeline, "transcribe", transcribe_batch)
    response = TestClient(app).post(
        "/transcribe", files={"file": ("a.wav", make_silent_wav(), "audio/wav")}
    )
    assert response.status_code == 200
    assert batched_models == [small]
    medium_pipeline = server.get_batched(medium)
    assert medium_pipeline.model is medium
    assert server.get_batched(small).model is small
    assert server.get_batched(medium) is medium_pipeline


# --- idle unload: free the model's RAM/VRAM between meetings ---

def loaded_on_cpu(idle_since=0.0):
    _state.update(model=FakeModel(), model_name="small", device="cpu", compute="int8", batched=None)
    import server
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
    assert built == ["small"]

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
