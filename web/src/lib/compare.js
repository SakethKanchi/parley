// Shared helpers for the STT model comparison UI (Testing page + CompareModal).

/**
 * Word-level diff comparison between a reference text and a candidate text.
 * Returns an array of tokens with type: 'match' | 'added' | 'removed'
 */
export function diffWords(refText = '', candText = '') {
  const refWords = (refText || '').trim().split(/\s+/).filter(Boolean);
  const candWords = (candText || '').trim().split(/\s+/).filter(Boolean);

  if (refWords.length === 0 && candWords.length === 0) return [];
  if (refWords.length === 0) {
    return candWords.map((w) => ({ type: 'added', text: w }));
  }
  if (candWords.length === 0) {
    return refWords.map((w) => ({ type: 'removed', text: w }));
  }

  // Compute Longest Common Subsequence (LCS) matrix
  const m = refWords.length;
  const n = candWords.length;
  const dp = Array.from({ length: m + 1 }, () => new Int32Array(n + 1));

  for (let i = 0; i < m; i++) {
    const rw = refWords[i].toLowerCase().replace(/[.,!?;:"]/g, '');
    for (let j = 0; j < n; j++) {
      const cw = candWords[j].toLowerCase().replace(/[.,!?;:"]/g, '');
      if (rw === cw) {
        dp[i + 1][j + 1] = dp[i][j] + 1;
      } else {
        dp[i + 1][j + 1] = Math.max(dp[i + 1][j], dp[i][j + 1]);
      }
    }
  }

  let i = m;
  let j = n;
  const tokens = [];

  while (i > 0 || j > 0) {
    if (i > 0 && j > 0) {
      const rw = refWords[i - 1].toLowerCase().replace(/[.,!?;:"]/g, '');
      const cw = candWords[j - 1].toLowerCase().replace(/[.,!?;:"]/g, '');
      if (rw === cw) {
        tokens.unshift({ type: 'match', text: candWords[j - 1] });
        i--;
        j--;
        continue;
      }
    }
    if (j > 0 && (i === 0 || dp[i][j - 1] >= dp[i - 1][j])) {
      tokens.unshift({ type: 'added', text: candWords[j - 1] });
      j--;
    } else if (i > 0 && (j === 0 || dp[i][j - 1] < dp[i - 1][j])) {
      tokens.unshift({ type: 'removed', text: refWords[i - 1] });
      i--;
    }
  }

  return tokens;
}

export function fmtSeconds(sec = 0) {
  const m = Math.floor(sec / 60);
  const s = Math.floor(sec % 60);
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
}

export function fmtMs(ms = 0) {
  const totalSec = Math.floor(ms / 1000);
  const m = Math.floor(totalSec / 60);
  const s = totalSec % 60;
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
}

export function parseModelList(provider) {
  if (!provider) return [];
  if (Array.isArray(provider.models)) {
    return provider.models
      .map((m) => (typeof m === 'string' ? m : m.id || m.name))
      .filter((m) => typeof m === 'string' && m.trim().length > 1);
  }
  if (typeof provider.models === 'string') {
    try {
      const parsed = JSON.parse(provider.models);
      if (Array.isArray(parsed)) {
        return parsed
          .filter((m) => {
            const caps = Array.isArray(m?.caps) ? m.caps : [];
            return caps.includes('stt') || caps.includes('llm_stt') || caps.length === 0;
          })
          .map((m) => (typeof m === 'string' ? m : m.id || m.name))
          .filter((m) => typeof m === 'string' && m.trim().length > 1);
      }
    } catch {}
    return provider.models
      .split(/[,\n]+/)
      .map((s) => s.trim())
      .filter((s) => s.length > 1);
  }
  return [];
}
