import { mkdir, writeFile } from 'node:fs/promises';
import { dirname } from 'node:path';
import { SidecarController } from '../../../../src/sidecar-controller.js';
import { availableSttProviders, getSTT } from '../../../../src/adapters/stt/index.js';

const [url, pythonPath, serverPath, wav, output] = process.argv.slice(2);
const controller = new SidecarController({
  sttUrl: url, idleStopMs: 600000, deps: { pythonPath, serverPath },
});
const missing = new SidecarController({
  sttUrl: url + '/missing', deps: { pythonPath: pythonPath + '.missing', serverPath },
});
const initial = controller.status();
const start = await controller.start();
const running = controller.status();
const stop = await controller.stop();
const stopped = controller.status();
const error = await missing.start();
const env = { sttUrl: url, openai: { apiKey: 'synthetic' } };
const transcript = await getSTT({}, env)(wav);

await mkdir(dirname(output), { recursive: true });
await writeFile(output, JSON.stringify({
  initial, start, running, stop, stopped, error,
  providers: availableSttProviders(env),
  transcript,
}));
