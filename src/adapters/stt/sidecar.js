import { transcribeFile } from '../stt-client.js';

// Set by the bot when it runs the sidecar itself (bare installs): each request
// holds a lease so the controller can start the sidecar on demand and stop it
// when idle. Unset in Docker and in standalone scripts.
let lease = null;
export function useSidecarLease(l) { lease = l; }

// The local faster-whisper sidecar provider. Thin wrapper over the existing
// stt-client so the resolver can treat every provider uniformly as
// `(filePath, { model, language }) => { text, words }`.
export function createSidecarSTT({ baseUrl }, deps = {}) {
  return async function transcribe(filePath, opts = {}) {
    const run = () => transcribeFile(filePath, { model: opts.model, language: opts.language }, { ...deps, baseUrl });
    if (!lease) return run();
    await lease.acquire();
    try { return await run(); } finally { lease.release(); }
  };
}
