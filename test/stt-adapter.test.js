import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createOpenAICompatibleSTT, normalize, dedup } from '../src/adapters/stt/openai-compatible.js';
import {
  getSTT, resolveSttModel, sttProviderReady, availableSttProviders,
  STT_PROVIDERS, STT_MODELS,
} from '../src/adapters/stt/index.js';

const fakeRead = async () => Buffer.from('RIFFfake');

function captureFetch(responses) {
  const calls = [];
  let i = 0;
  const fetchImpl = async (url, init) => {
    calls.push({ url, init });
    const r = responses[i++];
    if (r instanceof Error) throw r;
    return {
      ok: r.ok, status: r.status,
      json: async () => r.body,
      text: async () => (typeof r.body === 'string' ? r.body : JSON.stringify(r.body)),
    };
  };
  return { fetchImpl, calls };
}

// ── normalize ──────────────────────────────────────────────────────────────

test('normalize keeps top-level words and trims text', () => {
  const out = normalize({ text: '  hi there ', words: [{ word: 'hi', start: 0, end: 0.5 }], language: 'en' });
  assert.equal(out.text, 'hi there');
  assert.equal(out.words.length, 1);
  assert.equal(out.words[0].end, 0.5);
  assert.equal(out.language, 'en');
});

test('normalize derives words from segments when words missing', () => {
  const out = normalize({ text: 'a b', segments: [{ text: 'a', start: 0, end: 1 }, { text: 'b', start: 1, end: 2 }] });
  assert.equal(out.words.length, 2);
  assert.equal(out.words[1].end, 2);
});

test('normalize tolerates an empty/garbage body', () => {
  assert.deepEqual(normalize(null), { text: '', words: [], language: undefined });
  assert.deepEqual(normalize({}), { text: '', words: [], language: undefined });
});

// ── dedup ────────────────────────────────────────────────────────────────────

test('dedup strips consecutive repeated sentences', () => {
  assert.equal(dedup('Hello world. Hello world. Goodbye.'), 'Hello world. Goodbye.');
});

test('dedup keeps non-consecutive repetitions', () => {
  assert.equal(dedup('A. B. A.'), 'A. B. A.');
});

test('dedup handles single sentence', () => {
  assert.equal(dedup('Hello world.'), 'Hello world.');
});

test('dedup handles empty/falsy input', () => {
  assert.equal(dedup(''), '');
  assert.equal(dedup(null), null);
});

test('dedup removes triple+ repetitions', () => {
  assert.equal(dedup('Yes! Yes! Yes! No.'), 'Yes! No.');
});

test('normalize maps gpt-transcribe detected languages to the adapter language', () => {
  assert.deepEqual(normalize({ text: ' Hallo ', languages: [{ code: 'de' }, { code: 'en' }] }), {
    text: 'Hallo', words: [], language: 'de',
  });
  assert.equal(normalize({ text: 'hello', languages: [] }).language, undefined);
  assert.equal(normalize({ text: 'hello', language: 'en', languages: [{ code: 'de' }] }).language, 'en');
});

// ── createOpenAICompatibleSTT ────────────────────────────────────────────────

test('openai-compatible posts to /audio/transcriptions with bearer + verbose_json for whisper-1', async () => {
  const { fetchImpl, calls } = captureFetch([{ ok: true, status: 200, body: { text: 'hello', words: [{ word: 'hello', start: 0, end: 1 }] } }]);
  const stt = createOpenAICompatibleSTT(
    { baseUrl: 'https://api.openai.com/v1', apiKey: 'sk-test', label: 'OpenAI STT' },
    { fetchImpl, readFile: fakeRead },
  );
  const out = await stt('/tmp/a.wav', { model: 'whisper-1', language: 'en' });
  assert.equal(out.text, 'hello');
  assert.equal(out.words[0].end, 1);
  assert.equal(calls[0].url, 'https://api.openai.com/v1/audio/transcriptions');
  assert.equal(calls[0].init.headers.Authorization, 'Bearer sk-test');
  const form = calls[0].init.body;
  assert.equal(form.get('model'), 'whisper-1');
  assert.equal(form.get('response_format'), 'verbose_json');
  assert.equal(form.get('timestamp_granularities[]'), 'word');
  assert.equal(form.get('language'), 'en');
});

for (const model of ['gpt-4o-transcribe', 'gpt-4o-mini-transcribe', 'gpt-4o-mini-transcribe-2025-12-15']) {
  test(`${model} requests JSON without unsupported timestamps`, async () => {
    const { fetchImpl, calls } = captureFetch([{ ok: true, status: 200, body: { text: ' hello ' } }]);
    const stt = createOpenAICompatibleSTT({ baseUrl: 'https://api.openai.com/v1', apiKey: 'k' }, { fetchImpl, readFile: fakeRead });
    const out = await stt('/tmp/a.wav', { model, language: 'de' });
    const form = calls[0].init.body;
    assert.equal(form.get('model'), model);
    assert.equal(form.get('response_format'), 'json');
    assert.equal(form.has('timestamp_granularities[]'), false);
    assert.equal(form.get('language'), 'de');
    assert.deepEqual(out, { text: 'hello', words: [], language: undefined });
  });
}

test('openai-compatible defaults to an OpenAI transcription model', async () => {
  const { fetchImpl, calls } = captureFetch([{ ok: true, status: 200, body: { text: 'hello' } }]);
  const stt = createOpenAICompatibleSTT({ baseUrl: 'https://api.openai.com/v1', apiKey: 'k' }, { fetchImpl, readFile: fakeRead });
  await stt('/tmp/a.wav');
  assert.equal(calls[0].init.body.get('model'), 'whisper-1');
});

for (const language of ['de', 'auto', undefined]) {
  test(`gpt-transcribe uses JSON and language hints for ${language ?? 'unspecified language'}`, async () => {
    const { fetchImpl, calls } = captureFetch([{ ok: true, status: 200, body: { text: ' Hallo ', languages: [{ code: 'de' }] } }]);
    const stt = createOpenAICompatibleSTT({ baseUrl: 'https://api.openai.com/v1', apiKey: 'k' }, { fetchImpl, readFile: fakeRead });
    const out = await stt('/tmp/a.wav', { model: 'gpt-transcribe', language });
    const form = calls[0].init.body;
    assert.equal(form.get('model'), 'gpt-transcribe');
    assert.equal(form.get('response_format'), 'json');
    assert.equal(form.has('timestamp_granularities[]'), false);
    assert.equal(form.has('language'), false);
    assert.deepEqual(form.getAll('languages[]'), language === 'de' ? ['de'] : []);
    assert.deepEqual(out, { text: 'Hallo', words: [], language: 'de' });
  });
}

test('openai-compatible omits language when auto', async () => {
  const { fetchImpl, calls } = captureFetch([{ ok: true, status: 200, body: { text: 'x', words: [] } }]);
  const stt = createOpenAICompatibleSTT({ baseUrl: 'http://x/v1', apiKey: 'k' }, { fetchImpl, readFile: fakeRead });
  await stt('/tmp/a.wav', { model: 'whisper-1', language: 'auto' });
  assert.equal(calls[0].init.body.get('language'), null);
});

test('openai-compatible strips trailing slash from baseUrl', async () => {
  const { fetchImpl, calls } = captureFetch([{ ok: true, status: 200, body: { text: 'x', words: [] } }]);
  const stt = createOpenAICompatibleSTT({ baseUrl: 'http://x/v1/', apiKey: 'k' }, { fetchImpl, readFile: fakeRead });
  await stt('/tmp/a.wav', {});
  assert.equal(calls[0].url, 'http://x/v1/audio/transcriptions');
});

test('openai-compatible throws a clear error without an API key', async () => {
  const stt = createOpenAICompatibleSTT({ baseUrl: 'http://x/v1', apiKey: '' }, { fetchImpl: async () => { throw new Error('should not fetch'); }, readFile: fakeRead });
  await assert.rejects(stt('/tmp/a.wav', {}), /API key is not set/);
});

for (const status of [400, 401, 413, 422]) {
  test(`openai-compatible surfaces HTTP ${status} without retrying`, async () => {
    const { fetchImpl, calls } = captureFetch([
      { ok: false, status, body: 'invalid request' },
      { ok: true, status: 200, body: { text: 'should not retry' } },
    ]);
    await assert.rejects(
      createOpenAICompatibleSTT({ baseUrl: 'http://x/v1', apiKey: 'k' }, { fetchImpl, readFile: fakeRead, retries: 1 })('/tmp/a.wav', {}),
      new RegExp(`HTTP ${status}: invalid request`),
    );
    assert.equal(calls.length, 1);
  });
}

for (const status of [408, 429, 500, 503]) {
  test(`openai-compatible retries HTTP ${status}`, async () => {
    const { fetchImpl, calls } = captureFetch([
      { ok: false, status, body: 'temporary error' },
      { ok: true, status: 200, body: { text: 'ok' } },
    ]);
    const out = await createOpenAICompatibleSTT({ baseUrl: 'http://x/v1', apiKey: 'k' }, { fetchImpl, readFile: fakeRead, retries: 1 })('/tmp/a.wav', {});
    assert.equal(out.text, 'ok');
    assert.equal(calls.length, 2);
  });
}

test('openai-compatible retries once then succeeds', async () => {
  const { fetchImpl } = captureFetch([new Error('net'), { ok: true, status: 200, body: { text: 'ok', words: [] } }]);
  const out = await createOpenAICompatibleSTT({ baseUrl: 'http://x/v1', apiKey: 'k' }, { fetchImpl, readFile: fakeRead, retries: 1 })('/tmp/a.wav', {});
  assert.equal(out.text, 'ok');
});

// ── resolver / model selection ───────────────────────────────────────────────

test('resolveSttModel uses whisperModel for sidecar', () => {
  assert.equal(resolveSttModel({ sttProvider: 'sidecar', whisperModel: 'medium' }), 'medium');
  assert.equal(resolveSttModel({ whisperModel: 'base' }), 'base'); // provider defaults to sidecar
});

test('resolveSttModel uses sttModel for cloud, falling back to default', () => {
  assert.equal(resolveSttModel({ sttProvider: 'openai', sttModel: 'gpt-transcribe' }), 'gpt-transcribe');
  assert.equal(resolveSttModel({ sttProvider: 'openai', sttModel: 'gpt-4o-transcribe' }), 'gpt-4o-transcribe');
  assert.equal(resolveSttModel({ sttProvider: 'openai' }), 'whisper-1');
});

test('getSTT returns sidecar transcriber by default', async () => {
  const { fetchImpl, calls } = captureFetch([{ ok: true, status: 200, body: { text: 'sb', words: [] } }]);
  const stt = getSTT({ sttProvider: 'sidecar' }, { sttUrl: 'http://side:8000' }, { fetchImpl, readFile: fakeRead });
  const out = await stt('/tmp/a.wav', { model: 'small' });
  assert.equal(out.text, 'sb');
  assert.equal(calls[0].url, 'http://side:8000/transcribe');
});

test('getSTT builds an OpenAI transcriber hitting the openai base url', async () => {
  const { fetchImpl, calls } = captureFetch([{ ok: true, status: 200, body: { text: 'g', words: [] } }]);
  const stt = getSTT({ sttProvider: 'openai' }, { openai: { apiKey: 'ok', baseUrl: 'https://api.openai.com/v1' } }, { fetchImpl, readFile: fakeRead });
  await stt('/tmp/a.wav', { model: 'whisper-1' });
  assert.match(calls[0].url, /api\.openai\.com\/v1\/audio\/transcriptions$/);
  assert.equal(calls[0].init.headers.Authorization, 'Bearer ok');
});

test('getSTT throws on an unknown provider', () => {
  assert.throws(() => getSTT({ sttProvider: 'nope' }, {}), /Unknown STT provider/);
});

// ── readiness / availability ─────────────────────────────────────────────────

test('sttProviderReady reflects key/url presence', () => {
  assert.equal(sttProviderReady('sidecar', { sttUrl: 'http://x' }).ok, true);
  assert.equal(sttProviderReady('openai', { openai: { apiKey: 'k' } }).ok, true);
  assert.equal(sttProviderReady('openai', { openai: { apiKey: '' } }).ok, false);
  assert.equal(sttProviderReady('openai', {}).missing, 'OPENAI_API_KEY');
});

test('availableSttProviders lists every provider with models + readiness', () => {
  const list = availableSttProviders({ sttUrl: 'http://x', openai: { apiKey: 'k' } });
  assert.deepEqual(list.map((p) => p.provider), STT_PROVIDERS);
  const openai = list.find((p) => p.provider === 'openai');
  assert.equal(openai.ok, true);
  assert.deepEqual(openai.models, STT_MODELS.openai);
  assert.ok(openai.models.includes('gpt-transcribe'));
  assert.equal(list.find((p) => p.provider === 'sidecar').ok, true);
});

test('createLlmSTT posts audio base64 to /chat/completions with prompt glossary', async () => {
  const { createLlmSTT } = await import('../src/adapters/stt/llm.js');
  let capturedUrl;
  let capturedBody;
  const fetchImpl = async (url, init) => {
    capturedUrl = url;
    capturedBody = JSON.parse(init.body);
    return {
      ok: true,
      status: 200,
      json: async () => ({
        choices: [{ message: { content: 'Tiamat and Neverwinter' } }],
      }),
    };
  };
  const readFile = async () => Buffer.from('RIFFtestwavbytes');
  const transcribe = createLlmSTT({ baseUrl: 'https://llm.example.com/v1', apiKey: 'test-key' }, { fetchImpl, readFile });
  const res = await transcribe('/tmp/sample.wav', { model: 'gemma-4-e4b-it-qat', prompt: 'Tiamat, Neverwinter' });

  assert.equal(capturedUrl, 'https://llm.example.com/v1/chat/completions');
  assert.equal(capturedBody.model, 'gemma-4-e4b-it-qat');
  assert.equal(capturedBody.messages[0].content[1].type, 'input_audio');
  assert.equal(capturedBody.messages[0].content[1].input_audio.format, 'wav');
  assert.ok(capturedBody.messages[0].content[0].text.includes('Tiamat, Neverwinter'));
  assert.equal(res.text, 'Tiamat and Neverwinter');
});

test('createLlmSTT discards thinking tokens from reasoning models', async () => {
  const { createLlmSTT, sanitizeLlmTranscript } = await import('../src/adapters/stt/llm.js');
  let capturedBody;
  const fetchImpl = async (url, init) => {
    capturedBody = JSON.parse(init.body);
    return {
      ok: true,
      status: 200,
      json: async () => ({
        choices: [
          {
            message: {
              content: '<think>Let me listen to the audio carefully. The speaker says: Hello adventurers.</think> Hello adventurers.',
            },
          },
        ],
      }),
    };
  };
  const readFile = async () => Buffer.from('RIFFtestwavbytes');
  const transcribe = createLlmSTT({ baseUrl: 'https://llm.example.com/v1', apiKey: 'test-key' }, { fetchImpl, readFile });
  const res = await transcribe('/tmp/sample.wav', { model: 'gemma-4-e4b-it-qat' });

  assert.equal(res.text, 'Hello adventurers.');
  assert.equal(capturedBody.max_tokens, undefined);

  // Additional sanitizer tests
  assert.equal(sanitizeLlmTranscript('Thinking Process:\n1. Analyze request...\n\nTranscription:\nEcco la frase'), 'Ecco la frase');
  assert.equal(sanitizeLlmTranscript('Thinking Process:\n1. Analyze request...\n5. Output: Empty string'), '');
  assert.equal(sanitizeLlmTranscript('The user wants me to act as an expert verbatim transcriber.\nI will now transcribe.\nI will output nothing.'), '');
});

test('hallucination suppression drops media artifacts, YouTube credits, and repetition loops', async () => {
  const { isHallucination, isRepetitionLoop } = await import('../src/voice/hallucinations.js');
  const { isLowConfidenceSegment } = await import('../src/adapters/stt/openai-compatible.js');

  // Exact & normalized matches
  assert.equal(isHallucination('Thanks for watching!'), true);
  assert.equal(isHallucination('thanks for watching.'), true);
  assert.equal(isHallucination('Grazie per la visione.'), true);
  assert.equal(isHallucination('Grazie per l\'attenzione!'), true);
  assert.equal(isHallucination('Sottotitoli creati dalla comunità Amara.org'), true);
  assert.equal(isHallucination('Iscriviti al canale'), true);
  assert.equal(isHallucination('[Music]'), true);
  assert.equal(isHallucination('(applause)'), true);

  // Repetition loops
  assert.equal(isRepetitionLoop('Thank you very much. Thank you very much. Thank you very much.'), true);
  assert.equal(isHallucination('Thank you very much. Thank you very much. Thank you very much. Thank you very much.'), true);

  // Legitimate speech is preserved
  assert.equal(isHallucination('Hello everyone, welcome to the sprint review.'), false);
  assert.equal(isHallucination('Sì, sono d\'accordo con la proposta.'), false);
  assert.equal(isHallucination('Grazie a tutti per essere venuti alla riunione.'), false);
  assert.equal(isHallucination('Yeah'), false);
  assert.equal(isHallucination('Okay'), false);

  // Low confidence segment metrics
  assert.equal(isLowConfidenceSegment({ no_speech_prob: 0.85 }), true);
  assert.equal(isLowConfidenceSegment({ compression_ratio: 2.6 }), true);
  assert.equal(isLowConfidenceSegment({ no_speech_prob: 0.7, avg_logprob: -1.2 }), true);
  assert.equal(isLowConfidenceSegment({ no_speech_prob: 0.1, avg_logprob: -0.3, compression_ratio: 1.2 }), false);

  // normalize() filters hallucinated segments and full hallucinated output
  const filtered1 = normalize({
    segments: [
      { text: 'Grazie per la visione.', no_speech_prob: 0.0, avg_logprob: -0.2 },
    ],
  });
  assert.equal(filtered1.text, '');
  assert.equal(filtered1.words.length, 0);

  const filtered2 = normalize({
    segments: [
      { text: 'Buongiorno a tutti, iniziamo la riunione.', no_speech_prob: 0.05, avg_logprob: -0.2, start: 0, end: 3 },
      { text: 'Sottotitoli a cura di Amara.org', no_speech_prob: 0.9, avg_logprob: -1.5, start: 3, end: 5 },
    ],
  });
  assert.equal(filtered2.text, 'Buongiorno a tutti, iniziamo la riunione.');
  assert.equal(filtered2.words.length, 1);
});

test('createSidecarSTT normalizes and suppresses hallucinations and low-confidence segments', async () => {
  const { createSidecarSTT } = await import('../src/adapters/stt/sidecar.js');
  const fakeFetchImpl = async () => ({
    ok: true,
    status: 200,
    json: async () => ({
      text: 'Thanks for watching!',
      words: [{ word: 'Thanks', start: 0, end: 1 }],
      segments: [{ text: 'Thanks for watching!', no_speech_prob: 0.1 }],
    }),
  });
  const sidecar = createSidecarSTT({ baseUrl: 'http://127.0.0.1:8000' }, { fetchImpl: fakeFetchImpl, readFile: async () => Buffer.from('RIFF') });
  const result = await sidecar('/tmp/fake.wav');
  assert.equal(result.text, '');
  assert.equal(result.words.length, 0);
});

test('LLM STT retries without temperature when the model rejects it', async () => {
  const { createLlmSTT } = await import('../src/adapters/stt/llm.js');
  const bodies = [];
  const fetchImpl = async (_url, init) => {
    const body = JSON.parse(init.body);
    bodies.push(body);
    if ('temperature' in body) {
      return { ok: false, status: 400, text: async () => "Unsupported value: 'temperature' does not support 0 with this model." };
    }
    return { ok: true, status: 200, json: async () => ({ choices: [{ message: { content: 'hello there' } }] }) };
  };
  const transcribe = createLlmSTT({ baseUrl: 'https://llm.example.com/v1', apiKey: 'k' }, { fetchImpl, readFile: async () => Buffer.from('RIFF') });
  const res = await transcribe('/tmp/a.wav', { model: 'some-reasoning-model' });
  assert.equal(res.text, 'hello there');
  assert.equal(bodies.length, 2);
  assert.equal(bodies[0].temperature, 0);
  assert.equal('temperature' in bodies[1], false);
});
