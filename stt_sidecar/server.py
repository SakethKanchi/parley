import ctypes, glob, io, logging, os, sysconfig, wave

import av
import numpy as np
from fastapi import FastAPI, UploadFile, File, Form, HTTPException

log = logging.getLogger("stt_sidecar")

# Device selection (audit B2): STT_DEVICE=auto tries cuda/float16 first and falls
# back to cpu/int8 on any init failure. Explicit values are used as-is.
STT_DEVICE = os.environ.get("STT_DEVICE", "auto")
STT_COMPUTE = os.environ.get("STT_COMPUTE", "auto")
# Batched inference (faster-whisper 1.1+) transcribes a clip's VAD segments in
# parallel instead of one 30s window at a time — 1.7-2.6x faster on both GPU and
# CPU with near-identical accuracy (see docs/stt-research-2026-07-06.md). Batch
# size defaults per device; STT_BATCH_SIZE overrides, STT_BATCH_SIZE=0 disables.
_env_batch = os.environ.get("STT_BATCH_SIZE")
STT_BATCH_SIZE = int(_env_batch) if (_env_batch not in (None, "")) else None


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
    if STT_DEVICE != "auto":
        compute = STT_COMPUTE if STT_COMPUTE != "auto" else "default"
        return [(STT_DEVICE, compute)]
    return [
        ("cuda", STT_COMPUTE if STT_COMPUTE != "auto" else "float16"),
        ("cpu", STT_COMPUTE if STT_COMPUTE != "auto" else "int8"),
    ]

def get_model(name: str):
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


def get_batched():
    """Lazily wrap the warm model in a BatchedInferencePipeline, cached until the
    model rebuilds. Returns None if batching is disabled or the model can't be
    wrapped (e.g. a fake test model), so the caller falls back to sequential."""
    if _resolve_batch_size() <= 0:
        return None
    if _state["batched"] is not None:
        return _state["batched"]
    # A real faster-whisper model exposes feature_extractor; the batched pipeline
    # needs it. Guard so fakes/unsupported models fall back cleanly instead of
    # raising deep inside transcribe().
    if not hasattr(_state["model"], "feature_extractor"):
        return None
    try:
        _state["batched"] = BatchedInferencePipeline(model=_state["model"])
    except Exception as err:  # unsupported — fall back
        log.warning("Batched pipeline unavailable (%s); using sequential", err)
        _state["batched"] = None
    return _state["batched"]

def load_audio(data: bytes, filename: str):
    """Decode an upload to 16 kHz mono float32 samples. The bot always sends
    s16le/16 kHz/mono WAV, which maps straight onto numpy, bit-identical to
    decode_audio. decode_audio runs PyAV plus gc.collect() on every call
    (~30 ms per clip in a warm server), so it handles only other formats."""
    try:
        with wave.open(io.BytesIO(data)) as w:
            if (w.getframerate(), w.getnchannels(), w.getsampwidth()) == (16000, 1, 2):
                raw = w.readframes(w.getnframes())
                # A truncated upload can end mid-sample; keep whole samples like PyAV does.
                return np.frombuffer(raw, np.int16, count=len(raw) // 2).astype(np.float32) / 32768.0
    except (wave.Error, EOFError):
        pass  # not a plain PCM WAV; let PyAV decode it
    buf = io.BytesIO(data)
    buf.name = filename  # PyAV guesses headerless formats (.sln, .pcm) from the name
    try:
        return decode_audio(buf)
    except av.FFmpegError as err:
        # 422, not 500: the bot's client retries 5xx, and re-sending bad audio cannot help.
        raise HTTPException(status_code=422, detail=f"Could not decode audio: {err}")

@app.get("/health")
def health():
    return {
        "status": "ok",
        "model": _state["model_name"],
        "device": _state["device"],
        "compute": _state["compute"],
        "batch_size": _resolve_batch_size(),
    }

# Plain `def` (audit B1): FastAPI runs sync endpoints in its threadpool, so the
# event loop — and /health — stay responsive during long transcriptions.
@app.post("/transcribe")
def transcribe(file: UploadFile = File(...), model: str = Form("small"), language: str = Form("auto")):
    m = get_model(model)
    audio = load_audio(file.file.read(), file.filename or "a.wav")
    lang = None if language == "auto" else language
    # Word timestamps are off: they cost ~36% of CPU time, and the bot only
    # needs where speech ends. Segment ends give that (in batched mode they
    # are VAD speech boundaries), returned as `words` the same way the OpenAI
    # adapter derives them from segments.
    # Prefer the batched pipeline (parallel VAD segments, 1.7-2.6x faster);
    # fall back to the plain model when batching is off/unavailable.
    batched = get_batched()
    if batched is not None:
        segments, info = batched.transcribe(audio, language=lang, batch_size=_resolve_batch_size())
    else:
        segments, info = m.transcribe(audio, language=lang)
    words = [{"word": seg.text.strip(), "start": seg.start, "end": seg.end} for seg in segments]
    return {"text": " ".join(w["word"] for w in words).strip(),
            "words": words,
            "language": getattr(info, "language", language),
            # Lets the bot pin a speaker's language once detection is confident.
            "language_probability": getattr(info, "language_probability", None)}

if __name__ == "__main__":
    import uvicorn
    uvicorn.run(
        app,
        host=os.environ.get("STT_HOST", "127.0.0.1"),
        port=int(os.environ.get("STT_PORT", "8000")),
    )
