import io, wave, struct
import pytest
from fastapi.testclient import TestClient
from server import app, _state

def make_silent_wav(seconds=1, rate=16000):
    buf = io.BytesIO()
    with wave.open(buf, "wb") as w:
        w.setnchannels(1); w.setsampwidth(2); w.setframerate(rate)
        w.writeframes(struct.pack("<" + "h" * rate * seconds, *([0] * rate * seconds)))
    buf.seek(0)
    return buf

class FakeModel:
    def transcribe(self, audio, **kwargs):
        self.audio = audio
        seg = type("S", (), {"text": " hello world ", "start": 0.0, "end": 1.0})()
        info = type("I", (), {"language": "en", "language_probability": 0.97})()
        return [seg], info

@pytest.fixture(autouse=True)
def clean_state():
    reset_state()
    yield
    reset_state()

def test_health():
    client = TestClient(app)
    assert client.get("/health").json()["status"] == "ok"

def test_transcribe_returns_text_and_detected_language(monkeypatch):
    _state["model"] = FakeModel()
    _state["model_name"] = "small"  # match the default so get_model() reuses the fake, never builds a real model
    client = TestClient(app)
    wav = make_silent_wav()
    r = client.post("/transcribe", files={"file": ("a.wav", wav, "audio/wav")})
    assert r.json() == {"text": "hello world", "language": "en", "language_probability": 0.97,
                        "words": [{"word": "hello world", "start": 0.0, "end": 1.0}]}

def test_transcribe_rejects_undecodable_audio_with_422():
    # 4xx tells the bot's client not to retry: re-sending the same bytes cannot work.
    _state.update(model=FakeModel(), model_name="small")
    r = TestClient(app).post("/transcribe", files={"file": ("a.wav", b"not audio", "audio/wav")})
    assert r.status_code == 422

def test_transcribe_passes_16k_wav_samples_without_pyav(monkeypatch):
    def no_pyav(_):
        raise AssertionError("16 kHz mono WAV must not go through PyAV")
    monkeypatch.setattr("server.decode_audio", no_pyav)
    _state.update(model=FakeModel(), model_name="small")
    buf = io.BytesIO()
    with wave.open(buf, "wb") as w:
        w.setnchannels(1); w.setsampwidth(2); w.setframerate(16000)
        w.writeframes(struct.pack("<3h", 0, 16384, -32768))
    r = TestClient(app).post("/transcribe", files={"file": ("a.wav", buf.getvalue(), "audio/wav")})
    assert r.status_code == 200
    audio = _state["model"].audio
    assert audio.dtype.name == "float32" and audio.tolist() == [0.0, 0.5, -1.0]

def test_transcribe_resamples_other_formats_via_pyav():
    # An 8 kHz WAV takes the PyAV path; this fails if PyAV and faster-whisper's
    # decode_audio drift apart again (av 19 removed an argument it passes).
    _state.update(model=FakeModel(), model_name="small")
    r = TestClient(app).post("/transcribe", files={"file": ("a.wav", make_silent_wav(rate=8000), "audio/wav")})
    assert r.status_code == 200
    assert abs(len(_state["model"].audio) - 16000) < 400  # 1s resampled to 16 kHz

def test_transcribe_keeps_whole_samples_of_truncated_wav():
    # Header promises 3 samples, body is cut mid-way through the second one.
    buf = io.BytesIO()
    with wave.open(buf, "wb") as w:
        w.setnchannels(1); w.setsampwidth(2); w.setframerate(16000)
        w.writeframes(struct.pack("<3h", 0, 16384, -32768))
    _state.update(model=FakeModel(), model_name="small")
    r = TestClient(app).post("/transcribe", files={"file": ("a.wav", buf.getvalue()[:-3], "audio/wav")})
    assert r.status_code == 200
    assert _state["model"].audio.tolist() == [0.0]

def test_transcribe_decodes_headerless_format_by_filename():
    # Raw s16le has no header; PyAV only knows how to read it from the .sln name.
    _state.update(model=FakeModel(), model_name="small")
    raw = struct.pack("<" + "h" * 8000, *([1000] * 8000))  # 1s at 8 kHz
    r = TestClient(app).post("/transcribe", files={"file": ("a.sln", raw, "application/octet-stream")})
    assert r.status_code == 200
    assert abs(len(_state["model"].audio) - 16000) < 400

def reset_state():
    _state.update(model=None, model_name=None, device=None, compute=None, batched=None)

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
    assert server.get_batched() is None  # disabled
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
    assert server.get_batched() is None
