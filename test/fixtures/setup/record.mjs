import { mkdirSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const dir = new URL('../../../target/setup-fixtures/', import.meta.url);
mkdirSync(dir, { recursive: true });
process.chdir(fileURLToPath(dir));
process.env.DATA_DIR = fileURLToPath(dir);
process.env.PARLEY_ENV_FILE = fileURLToPath(new URL('fixture.env', dir));
process.env.DOTENV_CONFIG_QUIET = 'true';
const { COMMAND_CATALOG } = await import('../../../src/commands/definitions.js');
const { availableProviders, validateSetup } = await import('../../../src/commands/setup-logic.js');
const { availableSttProviders } = await import('../../../src/adapters/stt/index.js');

const env = {
  gemini: { apiKey: 'synthetic' },
  openai: { apiKey: 'synthetic' },
  opencode: {}, openrouter: {},
  ollama: { url: 'http://127.0.0.1:1' },
  sttUrl: 'http://127.0.0.1:1',
};
const inputs = [
  {}, { model: 'unused' }, { provider: null }, { provider: ['gemini'] },
  { provider: 'gemini', model: 17 }, { fallbackProvider: null },
  { fallbackModel: false }, { notesChannelId: null, useThread: [], autoJoin: 0 },
  { sttProvider: 'sidecar', sttModel: 'ignored' }, { sttModel: 'preserved' },
  { currentSttProvider: 'openai', sttModel: 'invalid' },
  { summaryPrompt: '\ufeff Write notes.\u00a0' }, { summaryPrompt: null },
  { summaryPrompt: [] }, { summaryPrompt: '🙂'.repeat(10001) },
];
writeFileSync(new URL('expected.json', dir), JSON.stringify({
  commands: COMMAND_CATALOG,
  providers: availableProviders(env),
  sttProviders: availableSttProviders(env),
  cases: inputs.map(input => ({ input, result: validateSetup(input, env) })),
}));
