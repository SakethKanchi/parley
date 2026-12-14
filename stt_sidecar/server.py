import ctypes, gc, glob, io, logging, os, sysconfig, threading, time, wave

import av
import numpy as np
from fastapi import FastAPI, UploadFile, File, Form, HTTPException

log = logging.getLogger("stt_sidecar")

# Device selection (audit B2): STT_DEVICE=auto tries cuda/float16 first and falls
# back to cpu/int8 on any init failure. An explicit device uses its own default.
STT_DEVICE = os.environ.get("STT_DEVICE", "auto")
STT_COMPUTE = os.environ.get("STT_COMPUTE", "auto")
# Batched inference (faster-whisper 1.1+) transcribes a clip's VAD segments in
# parallel instead of one 30s window at a time — 1.7-2.6x faster on both GPU and
# CPU with near-identical accuracy in our 2026-07 benchmarks. Batch
# size defaults per device; STT_BATCH_SIZE overrides, STT_BATCH_SIZE=0 disables.
_env_batch = os.environ.get("STT_BATCH_SIZE")
STT_BATCH_SIZE = int(_env_batch) if (_env_batch not in (None, "")) else None
# The model holds gigabytes of RAM/VRAM but is only used when a meeting ends.
# Drop it after this many idle seconds and reload it on the next request (a few
# seconds, once per meeting). STT_IDLE_UNLOAD_SECONDS=0 keeps it loaded forever.
_env_idle = os.environ.get("STT_IDLE_UNLOAD_SECONDS")
STT_IDLE_UNLOAD_SECONDS = float(_env_idle) if (_env_idle not in (None, "")) else 600.0


def _preload_cuda_libs():
    """Load pip-installed NVIDIA runtime libs (cublas/cudnn/cuda_nvrtc/...) into
    the process before ctranslate2 dlopen()s them at inference time.

    The `nvidia-*-cu12` wheels ship their .so files under
    site-packages/nvidia/<pkg>/lib/ instead of on the system loader path, so a
    fresh model *loads* fine on cuda but the first inference call fails with
    'Library libcublas.so.12 is not found or cannot be loaded'. Preloading them
    with RTLD_GLOBAL makes them visible to ctranslate2's later dlopen calls
    without needing LD_LIBRARY_PATH set externally.
    """
    purelib = sysconfig.get_paths()["purelib"]
    pattern = os.path.join(purelib, "nvidia", "*", "lib", "*.so*")
    for path in glob.glob(pattern):
        try:
            ctypes.CDLL(path, mode=ctypes.RTLD_GLOBAL)
        except OSError as err:
            log.debug("Could not preload %s (%s); ignoring", path, err)


if STT_DEVICE in ("auto", "cuda"):
    _preload_cuda_libs()

from faster_whisper import WhisperModel, BatchedInferencePipeline  # noqa: E402 (must follow lib preload above)
from faster_whisper.audio import decode_audio  # noqa: E402

app = FastAPI()
_state = {"model": None, "model_name": None, "device": None, "compute": None, "batched": None}
# Requests in flight and when the last one finished; the idle reaper reads both.
_usage = {"active": 0, "last_used": time.monotonic()}
_usage_lock = threading.Lock()
# Serializes model builds: the bot transcribes several tracks at once, and after
# an unload each would otherwise load its own copy of the model.
_load_lock = threading.Lock()


def _resolve_batch_size():
    """Effective batch size: explicit env wins; else per-device default (GPU can
    hold a bigger batch than CPU). Returns 0 to mean 'disabled' (sequential)."""
    if STT_BATCH_SIZE is not None:
        return max(0, STT_BATCH_SIZE)
    return 8 if _state["device"] == "cuda" else 4

def _candidates():
    """Ordered (device, compute_type) pairs to try when building a model."""
    if _state["device"] is not None:
        # A device already worked once; don't retry cuda on every model rebuild.
        return [(_state["device"], _state["compute"])]
    devices = ["cuda", "cpu"] if STT_DEVICE == "auto" else [STT_DEVICE]
    defaults = {"cuda": "float16", "cpu": "int8"}
    return [
        (device, STT_COMPUTE if STT_COMPUTE != "auto" else defaults.get(device, "default"))
        for device in devices
    ]

def get_model(name: str):
    with _load_lock:
        return _get_model_locked(name)

def _get_model_locked(name: str):
    if _state["model"] is not None and _state["model_name"] == name:
        return _state["model"]  # warm: rebuilds only when the requested model name changes
    candidates = _candidates()
    last_err = None
    for device, compute in candidates:
        try:
            model = WhisperModel(name, device=device, compute_type=compute)
            # Model *construction* can succeed on cuda even when the runtime is
            # broken (e.g. pip nvidia libs not on the loader path): ctranslate2
            # only dlopen()s cublas/cudnn lazily on the first inference call.
            # Do a throwaway inference here so a broken cuda runtime falls back
            # to cpu instead of 500ing every real /transcribe request.
            if device != "cpu":
                warmup_segments, _ = model.transcribe(np.zeros(1600, dtype=np.float32))
                list(warmup_segments)  # transcribe() is lazy; force real inference now
        except Exception as err:  # e.g. no CUDA runtime / missing cuDNN — fall back
            last_err = err
            log.warning("STT device %s/%s unavailable (%s); falling back", device, compute, err)
            continue
        _state.update(model=model, model_name=name, device=device, compute=compute, batched=None)
        if device != "cpu":
            log.info("STT model %s running on %s/%s", name, device, compute)
        return model
    raise last_err


def unload_if_idle(now=None):
    """Drop the model once no request has run for STT_IDLE_UNLOAD_SECONDS.
    Keeps model_name and the working device, so health still names the model
    and the next get_model() reloads on the known device without a cuda probe.
    Returns True when it unloaded."""
    if STT_IDLE_UNLOAD_SECONDS <= 0:
        return False
    now = time.monotonic() if now is None else now
    # _load_lock first: never drop a model that get_model() is building or returning.
    with _load_lock, _usage_lock:
        if (_state["model"] is None or _usage["active"] > 0
                or now - _usage["last_used"] < STT_IDLE_UNLOAD_SECONDS):
            return False
        _state.update(model=None, batched=None)
    gc.collect()  # ctranslate2 frees the weights when the last reference goes
    _release_freed_heap()
    log.info("STT model unloaded after %.0fs idle", STT_IDLE_UNLOAD_SECONDS)
    return True


def _release_freed_heap():
    """glibc keeps freed blocks in its arenas, so RSS barely drops after the
    weights are freed. malloc_trim(0) hands them back to the OS. No-op where
    libc has no malloc_trim (musl, macOS)."""
    try:
        ctypes.CDLL("libc.so.6").malloc_trim(0)
    except (OSError, AttributeError):
        pass


def _idle_reaper():
    interval = max(1.0, min(60.0, STT_IDLE_UNLOAD_SECONDS / 4))
    while True:
        time.sleep(interval)
        try:
            unload_if_idle()
        except Exception as err:  # the reaper must never die and pin the model
            log.warning("Idle unload failed (%s)", err)


def get_batched(model):
    """Wrap the request's model and cache the pipeline while that model is warm."""
    if _resolve_batch_size() <= 0 or not hasattr(model, "feature_extractor"):
        return None
    with _load_lock:
        cached = _state["batched"]
        if cached is not None and cached[0] is model:
            return cached[1]
        try:
            batched = BatchedInferencePipeline(model=model)
        except Exception as err:  # unsupported — fall back
            log.warning("Batched pipeline unavailable (%s); using sequential", err)
            return None
        if _state["model"] is model:
            _state["batched"] = (model, batched)
        return batched

@app.get("/health")
def health():
    return {
        "status": "ok",
        "model": _state["model_name"],
        "loaded": _state["model"] is not None,
        "device": _state["device"],
        "compute": _state["compute"],
        "batch_size": _resolve_batch_size(),
    }

# Plain `def` (audit B1): FastAPI runs sync endpoints in its threadpool, so the
# event loop — and /health — stay responsive during long transcriptions.
@app.post("/transcribe")
def transcribe(file: UploadFile = File(...), model: str = Form("small"), language: str = Form("auto")):
    # Count the request before touching the model so the reaper cannot unload it mid-use.
    with _usage_lock:
        _usage["active"] += 1
    try:
        return _transcribe(file, model, language)
    finally:
        with _usage_lock:
            _usage["active"] -= 1
            _usage["last_used"] = time.monotonic()

def load_audio(data: bytes, filename: str):
    audio = io.BytesIO(data)
    try:
        with wave.open(audio) as wav:
            if (wav.getframerate(), wav.getnchannels(), wav.getsampwidth()) == (16000, 1, 2):
                raw = wav.readframes(wav.getnframes())
                return np.frombuffer(raw, np.int16, count=len(raw) // 2).astype(np.float32) / 32768.0
    except (wave.Error, EOFError):
        pass

    audio.seek(0)
    audio.name = filename  # PyAV uses the extension to identify headerless audio.
    try:
        return decode_audio(audio)
    except (av.FFmpegError, IndexError) as err:  # IndexError: the file has no audio stream
        raise HTTPException(status_code=422, detail="Could not decode audio.") from err


def _transcribe(file, model, language):
    audio = load_audio(file.file.read(), file.filename or "a.wav")
    m = get_model(model)
    lang = None if language == "auto" else language
    # Prefer the batched pipeline (parallel VAD segments, 1.7-2.6x faster);
    # fall back to the plain model when batching is off/unavailable.
    batched = get_batched(m)
    if batched is not None:
        # Batched mode defaults to without_timestamps=True, which ends every segment at its
        # padded VAD chunk boundary. Model timestamps keep talk time to actual speech.
        segments, info = batched.transcribe(
            audio, language=lang, batch_size=_resolve_batch_size(), without_timestamps=False)
    else:
        segments, info = m.transcribe(audio, language=lang)
    words = [{"word": text, "start": seg.start, "end": seg.end}
             for seg in segments if (text := seg.text.strip())]
    return {"text": " ".join(entry["word"] for entry in words).strip(),
            "words": words,
            "language": getattr(info, "language", language),
            "language_probability": getattr(info, "language_probability", None)}

if __name__ == "__main__":
    import uvicorn
    if STT_IDLE_UNLOAD_SECONDS > 0:
        threading.Thread(target=_idle_reaper, name="stt-idle-reaper", daemon=True).start()
    uvicorn.run(
        app,
        host=os.environ.get("STT_HOST", "127.0.0.1"),
        port=int(os.environ.get("STT_PORT", "8000")),
    )
