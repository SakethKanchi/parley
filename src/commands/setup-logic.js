import { SUPPORTED_PROVIDERS } from '../adapters/summarizer/index.js';
import { DEFAULT_MODELS } from '../adapters/summarizer/models.js';
import { LANGUAGE_CODES, SUMMARY_LANGUAGE_VALUES } from '../adapters/summarizer/languages.js';
import { STT_PROVIDERS, STT_MODELS, sttProviderReady } from '../adapters/stt/index.js';

const WHISPER_MODELS = ['tiny', 'base', 'small', 'medium', 'large-v3', 'large-v3-turbo'];
export const RECORDING_RETENTION_OPTIONS = ['immediately', '1d', '3d', '7d', '14d', '30d', '90d', 'never'];

export function providerKeyPresent(provider, env) {
  if (provider === 'gemini') return { ok: !!env.gemini.apiKey, missing: 'GEMINI_API_KEY' };
  if (provider === 'openai') return { ok: !!env.openai.apiKey, missing: 'OPENAI_API_KEY' };
  if (provider === 'opencode') return { ok: !!env.opencode.apiKey, missing: 'OPENCODE_API_KEY' };
  if (provider === 'openrouter') return { ok: !!env.openrouter.apiKey, missing: 'OPENROUTER_API_KEY' };
  if (provider === 'ollama') return { ok: !!env.ollama.url, missing: 'OLLAMA_URL' };
  return { ok: false, missing: null };
}

export function validateSetup(input, env) {
  const patch = {};

  if (input.provider !== undefined) {
    if (!SUPPORTED_PROVIDERS.includes(input.provider)) {
      return { ok: false, error: `Unknown provider "${input.provider}". Use one of: ${SUPPORTED_PROVIDERS.join(', ')}.` };
    }
    const key = providerKeyPresent(input.provider, env);
    if (!key.ok) return { ok: false, error: `Cannot use ${input.provider}: ${key.missing} is not set in .env.` };
    patch.summarizerProvider = input.provider;
    if (input.model) patch.summarizerModel = input.model;
  }

  // Optional second summarizer, tried only when the primary throws. 'none' (or
  // an empty value) clears it and restores single-provider behaviour.
  if (input.fallbackProvider !== undefined) {
    const fb = input.fallbackProvider;
    if (fb === null || fb === '' || fb === 'none') {
      patch.summarizerFallbackProvider = null;
      patch.summarizerFallbackModel = null;
    } else {
      if (!SUPPORTED_PROVIDERS.includes(fb)) {
        return { ok: false, error: `Unknown fallback provider "${fb}". Use one of: ${SUPPORTED_PROVIDERS.join(', ')}, none.` };
      }
      const key = providerKeyPresent(fb, env);
      if (!key.ok) return { ok: false, error: `Cannot use ${fb} as fallback: ${key.missing} is not set in .env.` };
      patch.summarizerFallbackProvider = fb;
      // Default to this provider's own default model rather than inheriting the
      // outgoing provider's model id, which would be meaningless to it.
      patch.summarizerFallbackModel = input.fallbackModel || DEFAULT_MODELS[fb] || null;
    }
  } else if (input.fallbackModel !== undefined) {
    patch.summarizerFallbackModel = input.fallbackModel || null;
  }

  if (input.whisperModel !== undefined) {
    if (!WHISPER_MODELS.includes(input.whisperModel)) {
      return { ok: false, error: `Invalid whisper model. Use one of: ${WHISPER_MODELS.join(', ')}.` };
    }
    patch.whisperModel = input.whisperModel;
  }

  // Speech-to-text provider (sidecar | openai). Selecting a cloud
  // provider requires its API key to be set, mirroring the summarizer checks.
  if (input.sttProvider !== undefined) {
    if (!STT_PROVIDERS.includes(input.sttProvider)) {
      return { ok: false, error: `Unknown STT provider "${input.sttProvider}". Use one of: ${STT_PROVIDERS.join(', ')}.` };
    }
    const ready = sttProviderReady(input.sttProvider, env);
    if (!ready.ok) return { ok: false, error: `Cannot use ${input.sttProvider} STT: ${ready.missing} is not set in .env.` };
    patch.sttProvider = input.sttProvider;
    // A model supplied alongside the provider must belong to that provider.
    if (input.sttModel !== undefined && input.sttModel !== null && input.sttProvider !== 'sidecar') {
      if (!STT_MODELS[input.sttProvider].includes(input.sttModel)) {
        return { ok: false, error: `Invalid ${input.sttProvider} model. Use one of: ${STT_MODELS[input.sttProvider].join(', ')}.` };
      }
      patch.sttModel = input.sttModel;
    }
  } else if (input.sttModel !== undefined && input.sttModel !== null) {
    // Model changed without naming a provider: validate against the current one.
    const provider = env.sttProvider || (typeof input.currentSttProvider === 'string' ? input.currentSttProvider : 'sidecar');
    if (provider !== 'sidecar' && !STT_MODELS[provider]?.includes(input.sttModel)) {
      return { ok: false, error: `Invalid ${provider} model. Use one of: ${(STT_MODELS[provider] || []).join(', ')}.` };
    }
    patch.sttModel = input.sttModel;
  }

  if (input.notesChannelId !== undefined) patch.notesChannelId = input.notesChannelId;
  if (input.useThread !== undefined) patch.useThread = !!input.useThread;
  if (input.autoJoin !== undefined) patch.autoJoin = !!input.autoJoin;
  if (input.language !== undefined) {
    if (!LANGUAGE_CODES.has(input.language)) {
      return { ok: false, error: `Invalid language. Use one of: ${[...LANGUAGE_CODES].join(', ')}.` };
    }
    patch.language = input.language;
  }

  if (input.summary_language !== undefined) {
    if (!SUMMARY_LANGUAGE_VALUES.has(input.summary_language)) {
      return { ok: false, error: `Invalid summary language. Use one of: ${[...SUMMARY_LANGUAGE_VALUES].join(', ')}.` };
    }
    patch.summaryLanguage = input.summary_language;
  }

  if (input.summaryPrompt === null) {
    patch.summaryPrompt = null; // restore the built-in prompt
  } else if (input.summaryPrompt !== undefined) {
    const prompt = typeof input.summaryPrompt === 'string' ? input.summaryPrompt.trim() : '';
    if (!prompt || prompt.length > 20000) {
      return { ok: false, error: 'Summary prompt must be non-empty text of at most 20,000 characters.' };
    }
    patch.summaryPrompt = prompt;
  }

  const retentionInput = input.recordingRetention !== undefined ? input.recordingRetention : input.recording_retention;
  if (retentionInput !== undefined) {
    if (!RECORDING_RETENTION_OPTIONS.includes(retentionInput)) {
      return { ok: false, error: `Invalid recording retention. Use one of: ${RECORDING_RETENTION_OPTIONS.join(', ')}.` };
    }
    patch.recordingRetention = retentionInput;
  }

  const summarizerEnabledInput = input.summarizerEnabled !== undefined ? input.summarizerEnabled : input.summarizer_enabled;
  if (summarizerEnabledInput !== undefined) patch.summarizerEnabled = !!summarizerEnabledInput;

  const autoTranscribeInput = input.autoTranscribe !== undefined ? input.autoTranscribe : input.auto_transcribe;
  if (autoTranscribeInput !== undefined) patch.autoTranscribe = !!autoTranscribeInput;

  if (input.sttPrompt === null || input.sttPrompt === '') {
    patch.sttPrompt = null;
  } else if (input.sttPrompt !== undefined) {
    const sttPrompt = typeof input.sttPrompt === 'string' ? input.sttPrompt.trim() : '';
    if (sttPrompt.length > 1000) {
      return { ok: false, error: 'STT prompt must be at most 1,000 characters.' };
    }
    patch.sttPrompt = sttPrompt || null;
  }

  return { ok: true, patch };
}

export { WHISPER_MODELS };

export function availableProviders(env) {
  return SUPPORTED_PROVIDERS.map((provider) => ({ provider, ...providerKeyPresent(provider, env) }));
}
