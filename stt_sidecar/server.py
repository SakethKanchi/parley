import ctypes, gc, glob, io, json, logging, os, shutil, sysconfig, threading, time, wave
from dataclasses import replace
from pathlib import Path
from typing import NamedTuple, Callable

import av
import huggingface_hub as hub
import numpy as np
from fastapi import FastAPI, UploadFile, File, Form, HTTPException
from fastapi.responses import JSONResponse
from huggingface_hub.constants import HF_HOME, HF_HUB_CACHE
from tqdm import tqdm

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
_catalog = {entry["id"]: entry for entry in
            json.loads(Path(__file__).with_name("models.json").read_text())["models"]}
_state = {"model": None, "model_name": None, "device": None, "compute": None, "batched": None}
# Protects the model reservation and download lifecycle without holding it during inference or download.
_usage_lock = threading.Condition()
_usage = {"active": 0, "model_name": None, "last_used": time.monotonic()}
_downloads = {}
_idle_download = {"state": "idle", "progress": None, "error": None}
# Speaker tracks that use the same model share one build.
_load_lock = threading.Lock()

_WHISPER_FILES = ("config.json", "model.bin", "tokenizer.json")
_WHISPER_VOCABS = ("vocabulary.json", "vocabulary.txt")
_WHISPER_PREPROCESSOR = "preprocessor_config.json"
_PARAKEET_REPO = "istupakov/parakeet-tdt-0.6b-v3-onnx"
_PARAKEET_FILES = ("config.json", "encoder-model.int8.onnx", "decoder_joint-model.int8.onnx", "vocab.txt")
_SILERO_REPO = "istupakov/silero-vad-onnx"
_SILERO_FILES = ("config.json", "silero_vad.onnx")


def _cache_root(entry):
    return Path(HF_HUB_CACHE) if entry["engine"] == "whisper" else Path(HF_HOME) / "parley"


def _model_dir(entry):
    if entry["engine"] == "whisper":
        # Use the same cache layout as faster-whisper so existing installs keep their model files.
        return _cache_root(entry) / ("models--" + entry["source"].replace("/", "--"))
    return _cache_root(entry) / entry["id"]


def _is_managed_cache_path(path, root):
    # Refuse the cache root itself and symlinks, including in parent folders.
    if path == root or not path.is_relative_to(root) or path.is_symlink():
        return False
    return path.resolve() == root.resolve() / path.relative_to(root)


def _complete(path, files):
    return all((path / name).is_file() for name in files)


def _cached_whisper(entry):
    cached = hub.try_to_load_from_cache(entry["source"], "model.bin", cache_dir=HF_HUB_CACHE)
    if not isinstance(cached, str):
        return None
    folder = Path(cached).parent
    # Large v3 variants need their 128-bin feature extractor config.
    required = (*_WHISPER_FILES, _WHISPER_PREPROCESSOR) if "large-v3" in entry["id"] else _WHISPER_FILES
    if _complete(folder, required) and any((folder / f).is_file() for f in _WHISPER_VOCABS):
        return folder
    return None


def _moonshine_info(entry):
    from moonshine_voice import string_to_model_arch
    from moonshine_voice.download import find_model_info

    language, arch = entry["source"].split("/")
    return find_model_info(language, string_to_model_arch(arch))


def _cached_moonshine(entry, info=None):
    root = _model_dir(entry)
    if not root.is_dir():
        return None
    from moonshine_voice.download import get_components_for_model_info

    info = _moonshine_info(entry) if info is None else info
    path = root / info["download_url"].removeprefix("https://")
    files = get_components_for_model_info(info)
    return path if files and _complete(path, files) else None


def _cached_parakeet(entry):
    path = _model_dir(entry)
    if _complete(path, _PARAKEET_FILES) and _complete(path / "vad", _SILERO_FILES):
        return path
    return None


def _download_hub(progress, *repos):
    # The Hub updates its snapshot progress total as it discovers files. Count
    # missing bytes first so small files cannot make the bar reach 100% early.
    options = [{"repo_id": repo, "allow_patterns": files, "local_dir": path,
                "cache_dir": HF_HUB_CACHE, "max_workers": 2, "token": False}
               for repo, files, path in repos]
    plans = [hub.snapshot_download(**kwargs, dry_run=True) for kwargs in options]
    sizes = [[file.file_size for file in plan if file.will_download] for plan in plans]
    total = sum(size or 0 for repo_sizes in sizes for size in repo_sizes)
    known_total = total and all(size is not None for repo_sizes in sizes for size in repo_sizes)
    done = 0

    class ByteProgress(tqdm):
        def display(self, msg=None, pos=None):
            # Download bytes may be compressed. Reconstruction tracks actual
            # model bytes, including files prepared through the Hub's Xet transport.
            if known_total and self.unit == "B" and self.desc.startswith("Reconstructing"):
                progress(min(1.0, (done + self.n) / total))

    for kwargs, repo_sizes in zip(options, sizes):
        hub.snapshot_download(**kwargs, tqdm_class=ByteProgress)
        done += sum(size or 0 for size in repo_sizes)
        if known_total:
            progress(min(1.0, done / total))


def _download_whisper(entry, progress):
    files = (*_WHISPER_FILES, *_WHISPER_VOCABS, _WHISPER_PREPROCESSOR)
    _download_hub(progress, (entry["source"], files, None))


def _download_moonshine(entry, progress):
    from moonshine_voice.download import download_model_from_info

    info = _moonshine_info(entry)
    download_model_from_info(info, cache_root=_model_dir(entry),
                             on_progress=lambda fraction, _file: progress(fraction))
    current = _cached_moonshine(entry, info)
    root = Path(HF_HOME)
    if current is None or not _is_managed_cache_path(current, root):
        return

    # The CDN puts releases in dated sibling folders. Keep the old files
    # until the new release has all of its required model files.
    for previous in current.parent.glob("quantized_[0-9][0-9]_[0-9][0-9]_[0-9][0-9]"):
        if previous == current or not _is_managed_cache_path(previous, root) or not previous.is_dir():
            continue
        try:
            shutil.rmtree(previous)
        except OSError as err:
            log.warning("STT model %s old cache cleanup failed (%s)", entry["id"], type(err).__name__)


def _download_parakeet(entry, progress):
    path = _model_dir(entry)
    _download_hub(progress, (_PARAKEET_REPO, _PARAKEET_FILES, path),
                  (_SILERO_REPO, _SILERO_FILES, path / "vad"))


def _run_download(entry, status):
    def update(progress):
        with _usage_lock:
            status["progress"] = max(status["progress"] or 0.0, progress)

    engine = _engines[entry["engine"]]
    try:
        engine.download(entry, update)
        if engine.cached(entry) is None:
            raise FileNotFoundError("incomplete model")
    except Exception as err:
        log.warning("STT model %s download failed (%s)", entry["id"], type(err).__name__)
        with _usage_lock:
            status.update(state="failed", progress=None, error="Could not download model.")
            _usage_lock.notify_all()
    else:
        with _usage_lock:
            status.update(state="idle", progress=None, error=None)
            _downloads.pop(entry["id"])
            _usage_lock.notify_all()


def _installed_model(entry):
    cached = _engines[entry["engine"]].cached
    with _usage_lock:
        status = _downloads.get(entry["id"], _idle_download)
        if status["state"] == "downloading":
            _usage_lock.wait_for(lambda: status["state"] != "downloading")
            if status["state"] == "failed":
                raise HTTPException(status_code=503, detail=status["error"])
        if path := cached(entry):
            return path
        status = _downloads[entry["id"]] = {**_idle_download, "state": "downloading"}

    _run_download(entry, status)
    if status["state"] == "failed":
        raise HTTPException(status_code=503, detail=status["error"])
    return cached(entry)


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
    entry = _catalog[name]
    with _load_lock:
        with _usage_lock:
            if _state["model"] is not None and _state["model_name"] == name:
                return _state["model"]
        path = _installed_model(entry)
        with _usage_lock:
            _unload_model()
        model = _engines[entry["engine"]].load(path, entry)
        with _usage_lock:
            _state.update(model=model, model_name=name)
        return model


def _load_whisper(path, entry):
    last_err = None
    for device, compute in _candidates():
        try:
            model = WhisperModel(str(path), device=device, compute_type=compute)
            # Model *construction* can succeed on cuda even when the runtime is
            # broken (e.g. pip nvidia libs not on the loader path): ctranslate2
            # only dlopen()s cublas/cudnn lazily on the first inference call.
            # Do a throwaway inference here so a broken cuda runtime falls back
            # to cpu instead of 500ing every real /transcribe request.
            if device != "cpu":
                list(model.transcribe(np.zeros(1600, dtype=np.float32))[0])
        except Exception as err:  # e.g. no CUDA runtime / missing cuDNN — fall back
            last_err = err.with_traceback(None)
            log.warning("STT device %s/%s unavailable (%s); falling back", device, compute, err)
            model = None
            continue
        with _usage_lock:
            _state.update(device=device, compute=compute)
        if device != "cpu":
            log.info("STT model %s running on %s/%s", entry["id"], device, compute)
        return model
    raise last_err


def _load_moonshine(path, entry):
    from moonshine_voice import Transcriber

    # The pipeline already has speaker attribution and never needs audio echoed back.
    return Transcriber(path, _moonshine_info(entry)["model_arch"],
                       options={"return_audio_data": "false"})


def _load_parakeet(path, entry):
    from onnx_asr import load_model, load_vad

    vad = load_vad("silero", path=path / "vad")
    return load_model(entry["source"], path=path, quantization="int8").with_vad(vad)


def _unload_model():
    if _state["model"] is None:
        return
    if _catalog[_state["model_name"]]["engine"] == "moonshine":
        _state["model"].close()
    _state.update(model=None, batched=None)
    gc.collect()
    _release_freed_heap()


def unload_if_idle(now=None):
    """Drop the model once no request has run for STT_IDLE_UNLOAD_SECONDS.
    Keeps model_name and the working device, so health still names the model
    and the next get_model() reloads on the known device without a cuda probe.
    Returns True when it unloaded."""
    if STT_IDLE_UNLOAD_SECONDS <= 0:
        return False
    now = time.monotonic() if now is None else now
    with _usage_lock:
        if (_state["model"] is None or _usage["active"] > 0
                or now - _usage["last_used"] < STT_IDLE_UNLOAD_SECONDS):
            return False
        _unload_model()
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
    with _usage_lock:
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
    with _usage_lock:
        name = _state["model_name"]
        engine = _catalog[name]["engine"] if name is not None else None
        whisper = engine in (None, "whisper")
        return {
            "status": "ok",
            "model": name,
            "engine": engine,
            "loaded": _state["model"] is not None,
            "device": _state["device"] if whisper else "cpu",
            "compute": _state["compute"] if whisper else "int8" if engine == "parakeet" else None,
            "batch_size": _resolve_batch_size() if whisper else 0,
        }


@app.get("/models")
def list_models():
    with _usage_lock:
        models = []
        for entry in _catalog.values():
            state = _downloads.get(entry["id"], _idle_download)
            downloaded = state["state"] != "downloading" and _engines[entry["engine"]].cached(entry) is not None
            models.append({**{k: v for k, v in entry.items() if k != "source"},
                           "downloaded": downloaded, "download": state.copy()})
        return {"active": _state["model_name"] if _state["model"] is not None else None,
                "models": models}


@app.post("/models/{id}/download", status_code=202)
def download_model(id: str):
    entry = _catalog.get(id)
    if entry is None:
        raise HTTPException(status_code=404, detail="Unknown model.")
    with _usage_lock:
        if _downloads.get(id, _idle_download)["state"] != "downloading":
            if _engines[entry["engine"]].cached(entry) is not None:
                return JSONResponse(status_code=200, content={"state": "idle", "downloaded": True})
            status = _downloads[id] = {**_idle_download, "state": "downloading"}
            worker = threading.Thread(target=_run_download, args=(entry, status),
                                      name=f"stt-download-{id}", daemon=True)
            try:
                worker.start()
            except RuntimeError as err:
                message = "Could not start model download."
                status.update(state="failed", error=message)
                raise HTTPException(status_code=503, detail=message) from err
    return {"state": "downloading"}


def _delete_whisper_cache(source, path, root):
    cache = hub.scan_cache_dir(root)
    target = root.resolve() / path.name
    for repo in cache.repos:
        if repo.repo_id == source and repo.repo_path == target:
            # Forks can share a commit hash. Scope revision deletion to this repo;
            # the Hub still checks shared blob references across the whole cache.
            scoped_cache = replace(cache, repos=frozenset({repo}))
            scoped_cache.delete_revisions(*(rev.commit_hash for rev in repo.revisions)).execute()
            break


@app.delete("/models/{id}")
def delete_model(id: str):
    entry = _catalog.get(id)
    if entry is None:
        raise HTTPException(status_code=404, detail="Unknown model.")
    with _usage_lock:
        if _usage["active"] and _usage["model_name"] == id:
            raise HTTPException(status_code=409, detail="Model is in use.")
        if _downloads.get(id, _idle_download)["state"] == "downloading":
            raise HTTPException(status_code=409, detail="Model is downloading.")
        path = _model_dir(entry)
        # Only allow this exact catalog model directory, never the cache root or a symlink target.
        root = Path(HF_HUB_CACHE if entry["engine"] == "whisper" else HF_HOME)
        if not _is_managed_cache_path(path, root):
            raise HTTPException(status_code=409, detail="Model cache path is not managed by Parley.")
        if _state["model_name"] == id:
            _unload_model()
            _state["model_name"] = None
        if entry["engine"] == "whisper" and path.is_dir():
            _delete_whisper_cache(entry["source"], path, root)
        if path.exists():
            shutil.rmtree(path)
        _downloads.pop(id, None)
    return {"deleted": True}

# Plain `def` (audit B1): FastAPI runs sync endpoints in its threadpool, so the
# event loop — and /health — stay responsive during long transcriptions.
@app.post("/transcribe")
def transcribe(file: UploadFile = File(...), model: str = Form("small"), language: str = Form("auto")):
    entry = _catalog.get(model)
    if entry is None:
        raise HTTPException(status_code=400, detail="Unknown model.")
    # Different models must not share RAM. Keep Whisper's parallel tracks, but
    # serialize Moonshine requests since its streams share native decoder state.
    with _usage_lock:
        _usage_lock.wait_for(lambda: not _usage["active"] or (
            _usage["model_name"] == model and entry["engine"] != "moonshine"))
        _usage.update(active=_usage["active"] + 1, model_name=model)
    try:
        return _transcribe(file, model, language)
    finally:
        with _usage_lock:
            _usage["active"] -= 1
            _usage["last_used"] = time.monotonic()
            if not _usage["active"]:
                _usage_lock.notify_all()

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


def _recognize_whisper(m, audio, language, entry):
    lang = None if language == "auto" else language
    # Prefer the batched pipeline (parallel VAD segments, 1.7-2.6x faster);
    # fall back to the plain model when batching is off/unavailable.
    batched = get_batched(m)
    if batched is not None:
        # Batched model timestamps (without_timestamps=False) drop the text after a chunk's last
        # timestamp token, and plain batched segments end at the padded VAD chunk boundary.
        # Word timestamps keep every word and end each segment at its last spoken word.
        segments, info = batched.transcribe(
            audio, language=lang, batch_size=_resolve_batch_size(), word_timestamps=True)
    else:
        segments, info = m.transcribe(audio, language=lang)
    # Word timestamps are numpy floats, which the JSON response cannot encode.
    return ((s.text, float(s.start), float(s.end)) for s in segments), getattr(
        info, "language", language), getattr(info, "language_probability", None)


def _recognize_moonshine(model, audio, language, entry):
    # Keep the library's ctypes conversion bounded without cutting speech at chunk boundaries.
    with model.create_stream(update_interval=10.0) as stream:
        stream.start()
        for offset in range(0, len(audio), 80000):
            stream.add_audio(audio[offset:offset + 80000], 16000)
        transcript = stream.stop()
        if transcript is None:
            raise RuntimeError("Moonshine could not finish transcription.")
    return ((line.text, line.start_time, line.start_time + line.duration)
            for line in transcript.lines), entry["languages"][0], None


def _recognize_parakeet(model, audio, language, entry):
    if len(audio) < 576:  # Shorter than a Silero VAD window (512 samples plus 64 of context).
        return (), language, None
    # Silero supplies speech intervals relative to the original recording.
    segments = model.recognize(audio, sample_rate=16000)
    return ((s.text, float(s.start), float(s.end)) for s in segments), language, None


class Engine(NamedTuple):
    cached: Callable
    download: Callable
    load: Callable
    recognize: Callable


_engines = {
    "whisper": Engine(_cached_whisper, _download_whisper, _load_whisper, _recognize_whisper),
    "moonshine": Engine(_cached_moonshine, _download_moonshine, _load_moonshine, _recognize_moonshine),
    "parakeet": Engine(_cached_parakeet, _download_parakeet, _load_parakeet, _recognize_parakeet),
}


def _transcribe(file, model, language):
    entry = _catalog[model]
    audio = load_audio(file.file.read(), file.filename or "a.wav")
    segments, detected, confidence = _engines[entry["engine"]].recognize(
        get_model(model), audio, language, entry)
    words = [{"word": text, "start": start, "end": end}
             for segment, start, end in segments if (text := segment.strip())]
    return {"text": " ".join(word["word"] for word in words),
            "words": words, "language": detected, "language_probability": confidence}

if __name__ == "__main__":
    import uvicorn
    if STT_IDLE_UNLOAD_SECONDS > 0:
        threading.Thread(target=_idle_reaper, name="stt-idle-reaper", daemon=True).start()
    uvicorn.run(
        app,
        host=os.environ.get("STT_HOST", "127.0.0.1"),
        port=int(os.environ.get("STT_PORT", "8000")),
    )
