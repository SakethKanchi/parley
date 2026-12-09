// Vite dev config for screenshotting the dashboard against the seeded demo DB.
// Run from the repository root with no Discord credentials in the environment or demo/.env.
//   node scripts/seed-demo-db.mjs
//   (cd demo && DATA_DIR="$PWD" WEB_UI_PORT=3100 ../target/release/parley)
//   npm --prefix web run dev -- --config vite.demo.config.js   # UI on :5273
import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

export default defineConfig({
  plugins: [react()],
  server: { port: 5273, proxy: { '/api': 'http://127.0.0.1:3100' } },
});
