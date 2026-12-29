# syntax=docker/dockerfile:1
# ── Parley STT sidecar ──────────────────────────────────────────────────────
# CPU build by default. Models download into /models so they survive restarts.
FROM python:3.12-slim-bookworm

ENV PYTHONUNBUFFERED=1 \
    HF_HOME=/models \
    STT_HOST=0.0.0.0 \
    STT_PORT=8000

WORKDIR /app

# libgomp1 is required by faster-whisper's CTranslate2 backend.
RUN apt-get update && apt-get install -y --no-install-recommends \
      libgomp1 \
    && rm -rf /var/lib/apt/lists/*

# requirements.txt is a hash-locked file compiled from requirements.in, so every
# build installs the same versions. Test tools live in requirements-dev.txt.
# GPU=true adds the CUDA libraries (about 2 GB) from requirements-gpu.txt.
ARG GPU=false
COPY stt_sidecar/requirements.txt stt_sidecar/requirements-gpu.txt ./
RUN if [ "$GPU" = "true" ]; then set -- -r requirements-gpu.txt; fi \
    && pip install --no-cache-dir --require-hashes -r requirements.txt "$@"

COPY stt_sidecar/server.py stt_sidecar/models.json stt_sidecar/entrypoint.sh ./

# The server runs as this unprivileged user. The container starts as root so
# entrypoint.sh can take over a model volume that an older image left root-owned.
RUN groupadd --gid 10001 stt \
    && useradd --uid 10001 --gid stt --no-create-home --home-dir /app --shell /usr/sbin/nologin stt \
    && mkdir -p /models && chown stt:stt /models
VOLUME ["/models"]
EXPOSE 8000

ENTRYPOINT ["sh", "/app/entrypoint.sh"]
CMD ["python", "server.py"]
