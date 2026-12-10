import { LANGUAGE_CODES, SUMMARY_LANGUAGE_VALUES } from '../adapters/summarizer/languages.js';
import { sttProviderReady, STT_MODELS, WHISPER_MODELS } from '../adapters/stt/index.js';
import { DEFAULT_MODELS } from '../adapters/summarizer/models.js';

export const KNOWN_PROVIDERS = ['gemini', 'openai', 'opencode', 'openrouter', 'ollama'];
const OPENAI_STT_MODELS = STT_MODELS.openai;

// Check whether a provider is usable: look it up in the DB (or env fallback).
export function providerReady(providerId, dbOrEnv) {
  if (!dbOrEnv) return { ok: false, missing: 'no database or environment' };

  if (typeof dbOrEnv.getProvider === 'function') {
    const row = dbOrEnv.getProvider(providerId);
    if (row) {
      if (row.kind === 'ollama') return { ok: !!row.base_url, missing: row.base_url ? null : 'base_url' };
      const ok = !!(row.api_key || row.base_url);
      return { ok, missing: ok ? null : 'api_key or base_url' };
    }
  }

  const env = dbOrEnv || {};
  if (providerId === 'gemini') {
    const key = env.gemini?.apiKey;
    return { ok: !!key, missing: key ? null : 'GEMINI_API_KEY' };
  }
  if (providerId === 'openai') {
    const key = env.openai?.apiKey;
    return { ok: !!key, missing: key ? null : 'OPENAI_API_KEY' };
  }
  if (providerId === 'opencode') {
    const key = env.opencode?.apiKey;
    return { ok: !!key, missing: key ? null : 'OPENCODE_API_KEY' };
  }
  if (providerId === 'openrouter') {
    const key = env.openrouter?.apiKey;
    return { ok: !!key, missing: key ? null : 'OPENROUTER_API_KEY' };
  }
  if (providerId === 'ollama') {
    const url = env.ollama?.url;
    return { ok: !!url, missing: url ? null : 'OLLAMA_URL' };
  }
  return { ok: false, missing: 'Unknown provider' };
}

export const providerKeyPresent = providerReady;

export function validateSetup(input, dbOrEnv) {
  const patch = {};
  const isDb = typeof dbOrEnv?.getProvider === 'function';

  if (input.provider !== undefined) {
    if (!isDb && !KNOWN_PROVIDERS.includes(input.provider)) {
      return { ok: false, error: `Unknown provider "${input.provider}". Use one of: ${KNOWN_PROVIDERS.join(', ')}.` };
    }
    const ready = providerReady(input.provider, dbOrEnv);
    if (!ready.ok) {
      return { ok: false, error: `Cannot use ${input.provider}: ${ready.missing}.` };
    }
    if (isDb) {
      const row = dbOrEnv.getProvider(input.provider);
      if (row && row.caps !== 'summarizer' && row.caps !== 'both') {
        return { ok: false, error: `Provider "${input.provider}" is not configured for summarization.` };
      }
    }
    patch.summarizerProvider = input.provider;
    if (input.model !== undefined) {
      const rawModel = typeof input.model === 'object' && input.model !== null ? (input.model.id || input.model.name) : input.model;
      patch.summarizerModel = rawModel ? String(rawModel).trim() : null;
    }
  }

  if (input.fallbackProvider !== undefined) {
    const fb = input.fallbackProvider;
    if (fb === null || fb === '' || fb === 'none') {
      patch.summarizerFallbackProvider = null;
      patch.summarizerFallbackModel = null;
    } else {
      if (!isDb && !KNOWN_PROVIDERS.includes(fb)) {
        return { ok: false, error: `Unknown fallback provider "${fb}". Use one of: ${KNOWN_PROVIDERS.join(', ')}, none.` };
      }
      const ready = providerReady(fb, dbOrEnv);
      if (!ready.ok) {
        return { ok: false, error: `Cannot use fallback ${fb}: ${ready.missing}.` };
      }
      if (isDb) {
        const row = dbOrEnv.getProvider(fb);
        if (row && row.caps !== 'summarizer' && row.caps !== 'both') {
          return { ok: false, error: `Provider "${fb}" is not configured for summarization.` };
        }
      }
      patch.summarizerFallbackProvider = fb;
      const rawFb = typeof input.fallbackModel === 'object' && input.fallbackModel !== null ? (input.fallbackModel.id || input.fallbackModel.name) : input.fallbackModel;
      patch.summarizerFallbackModel = (rawFb ? String(rawFb).trim() : null) || DEFAULT_MODELS[fb] || null;
    }
  } else if (input.fallbackModel !== undefined) {
    const rawFb = typeof input.fallbackModel === 'object' && input.fallbackModel !== null ? (input.fallbackModel.id || input.fallbackModel.name) : input.fallbackModel;
    patch.summarizerFallbackModel = rawFb ? String(rawFb).trim() : null;
  }

  if (input.whisperModel !== undefined) {
    if (!WHISPER_MODELS.includes(input.whisperModel)) {
      return { ok: false, error: `Invalid whisper model. Use one of: ${WHISPER_MODELS.join(', ')}.` };
    }
    patch.whisperModel = input.whisperModel;
  }

  if (input.sttProvider !== undefined) {
    if (input.sttProvider !== 'sidecar') {
      if (!isDb && input.sttProvider !== 'openai') {
        return { ok: false, error: `Unknown STT provider "${input.sttProvider}".` };
      }
      const ready = isDb ? sttProviderReady(input.sttProvider, dbOrEnv) : { ok: !!dbOrEnv?.openai?.apiKey, missing: 'OPENAI_API_KEY' };
      if (!ready.ok) return { ok: false, error: `Cannot use STT provider "${input.sttProvider}": ${ready.missing}.` };
    }
    patch.sttProvider = input.sttProvider;
    if (input.sttModel !== undefined && input.sttModel !== null) {
      if (!isDb && input.sttProvider === 'openai' && !OPENAI_STT_MODELS.includes(input.sttModel)) {
        return { ok: false, error: `Invalid OpenAI model. Use one of: ${OPENAI_STT_MODELS.join(', ')}.` };
      }
      patch.sttModel = input.sttModel;
    }
  } else if (input.sttModel !== undefined && input.sttModel !== null) {
    const provider = dbOrEnv?.sttProvider || (typeof input.currentSttProvider === 'string' ? input.currentSttProvider : 'sidecar');
    if (!isDb && provider === 'openai' && !OPENAI_STT_MODELS.includes(input.sttModel)) {
      return { ok: false, error: `Invalid openai model. Use one of: ${OPENAI_STT_MODELS.join(', ')}.` };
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
    patch.summaryPrompt = null;
  } else if (input.summaryPrompt !== undefined) {
    const prompt = typeof input.summaryPrompt === 'string' ? input.summaryPrompt.trim() : '';
    if (!prompt || prompt.length > 20000) {
      return { ok: false, error: 'Summary prompt must be non-empty text of at most 20,000 characters.' };
    }
    patch.summaryPrompt = prompt;
  }

  return { ok: true, patch };
}

export { WHISPER_MODELS };

export function availableProviders(dbOrEnv) {
  if (dbOrEnv && typeof dbOrEnv.listProviders === 'function') {
    return dbOrEnv.listProviders().map((row) => ({
      provider: row.id,
      id: row.id,
      name: row.name,
      kind: row.kind,
      caps: row.caps,
      baseUrl: row.base_url,
      hasKey: !!row.api_key,
      models: row.models,
      ok: row.kind === 'ollama' ? !!row.base_url : !!(row.api_key || row.base_url),
      missing: row.kind === 'ollama' ? (row.base_url ? null : 'base_url') : (row.api_key || row.base_url ? null : 'api_key'),
    }));
  }
  return KNOWN_PROVIDERS.map((provider) => ({ provider, ...providerReady(provider, dbOrEnv) }));
}
