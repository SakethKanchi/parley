import { createServer } from 'node:http';

const transcription = {
  text: 'synthetic fixture speech',
  words: [{ word: 'speech', start: 0.01, end: 0.02 }],
};

createServer(async (req, res) => {
  if (req.method === 'GET' && req.url === '/health') {
    res.writeHead(200).end();
    return;
  }
  if (req.method !== 'POST' || req.url !== '/v1/audio/transcriptions') {
    res.writeHead(404).end();
    return;
  }

  try {
    const request = new Request('http://stt:8000/v1/audio/transcriptions', {
      method: req.method, headers: req.headers, body: req, duplex: 'half',
    });
    const form = await request.formData();
    const file = form.get('file');
    const wav = file instanceof File ? Buffer.from(await file.arrayBuffer()) : Buffer.alloc(0);
    if (form.get('model') !== 'whisper-1' || wav.length <= 44 ||
        wav.toString('ascii', 0, 4) !== 'RIFF' || wav.toString('ascii', 8, 12) !== 'WAVE') {
      throw new Error('Invalid transcription upload');
    }
    res.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify(transcription));
  } catch {
    res.writeHead(400).end('Expected a whisper-1 multipart request with WAV audio.');
  }
}).listen(8000, '0.0.0.0');
