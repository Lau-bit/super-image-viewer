'use strict';

// Keys, passwords, login codes, account and identity numbers taken out of what window.SIV hands to an agent. The user's own
// screen is not touched. The same rules as high-text-viewer/lib/redact.mjs and image-categorizer-tauri's redact.rs: change
// them together, and run `node --test tools/redact.test.mjs`.
globalThis.screenRedact = (() => {
  const RULES = [
    ["key", /\b(?:sk|pk|rk)[-_][A-Za-z0-9_-]{6,}(?::[A-Za-z0-9_-]{6,})?/g],
    ["key", /\bAKIA[0-9A-Z]{16}\b/g],
    ["key", /\bgh[pousr]_[A-Za-z0-9]{16,}|\bgithub_pat_[A-Za-z0-9_]{16,}|\bglpat-[A-Za-z0-9_-]{16,}/g],
    ["key", /\bxox[baprs]-[A-Za-z0-9-]{10,}|\bAIza[A-Za-z0-9_-]{20,}|\b(?:hf|npm|gsk)_[A-Za-z0-9]{16,}|\bxai-[A-Za-z0-9]{16,}/g],
    ["key", /\b\d{8,10}:[A-Za-z0-9_-]{30,}/g],
    ["assignment", /\b[\w-]*?(?:api[_\- ]?key|(?:access|secret|private|signing|encryption)[_\- ]?key|secret|password|passwd|passphrase|passcode|pwd|token|salasana(?:si)?)["'”’`]?\s*[:=]\s*["'“”‘’`]?(?<value>[^\s,;{}[\]"'“”‘’`]{4,})/gi],
    ["key", /(?:key|token|secret|avain)\b[^\w]{0,6}(?<value>[0-9A-Fa-f]{8}-(?:[0-9A-Fa-f]{4}-){3}[0-9A-Fa-f]{12})/gi],
    ["url", /[?&#](?:key|sig|signature|code|auth|session|sid)=(?<value>[^&\s]{8,})/gi],
    ["url", /:\/\/[^\s/:@]+:(?<value>[^\s/@]{3,})@/g],
    ["code", /(?<!\p{L})(?:(?:verification|security|login|log-in|sign-in|one-time|confirmation|authentication|backup)\s+code|otp|pin|passcode|(?:vahvistus|turva|kirjautumis|kertakäyttö|pin-?)\s?koodi(?:si)?|tunnusluku(?:si)?)(?!\p{L})[^\p{L}\d_\n]{0,6}(?:(?:is|on)\b)?[^\p{L}\d_]{0,6}(?<value>\d{3}[ -]\d{3}|\d{4,8})\b/giu],
    ["code", /(?<!\p{L})(?:code|koodi|koodisi)(?!\p{L})[^\p{L}\d_\n]{0,6}(?:(?:is|on)\b)?[^\p{L}\d_]{0,6}(?<value>\d{3}[ -]?\d{3})\b/giu],
    ["code", /\b(?<value>\d{3}[ -]?\d{3})\s+(?:is your|on )[^\n]{0,30}(?:code|koodi)/gi],
    ["token", /\bbearer\s+(?<value>[A-Za-z0-9._-]{16,})/gi],
    ["token", /\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}(?:\.[A-Za-z0-9_-]{8,})?\b/g],
    ["private-key", /-----BEGIN[A-Z ]*PRIVATE KEY-----/g],
    ["hex", /\b[A-Fa-f0-9]{40,}\b/g],
    ["blob", /\b[A-Za-z0-9+/]{56,}={0,2}/g],
    ["email", /\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,24}\b/g],
  ];

  const IBAN_LENGTH = { NO: 15, BE: 16, FI: 18, DK: 18, NL: 18, AT: 20, EE: 20, LT: 20, CH: 21, LV: 21, DE: 22, GB: 22, IE: 22, ES: 24, SE: 24, PT: 25, FR: 27, IT: 27, PL: 28 };
  const ibanChecks = (s) => [...s.slice(4) + s.slice(0, 4)].reduce((rest, c) => { const v = parseInt(c, 36); return (rest * (v > 9 ? 100 : 10) + v) % 97; }, 0) === 1;
  const cardChecks = (s) => new Set(s).size > 1 && [...s].reverse().reduce((sum, c, i) => { const d = i % 2 ? c * 2 : +c; return sum + (d > 9 ? d - 9 : d); }, 0) % 10 === 0;
  const codeChecks = (d, m, rest, last) => +d >= 1 && +d <= 31 && +m >= 1 && +m <= 12 && "0123456789ABCDEFHJKLMNPRSTUVWXY"[Number(rest) % 31] === last;

  function redact(text) {
    let removed = 0;
    const mark = (kind) => { removed++; return `[redacted:${kind}]`; };
    for (const [kind, pattern] of RULES) {
      text = text.replace(pattern, (all, ...rest) => {
        const value = typeof rest.at(-1) === "object" ? rest.at(-1).value : undefined;
        if (value === undefined) return mark(kind);
        const at = kind === "code" && all.startsWith(value) ? 0 : all.lastIndexOf(value);
        return all.slice(0, at) + mark(kind) + all.slice(at + value.length);
      });
    }
    text = text.replace(/\b([A-Z]{2})\d{2}(?: ?[A-Z0-9]){11,24}/g, (all, country) => {
      let compact = "", end = 0;
      while (end < all.length && compact.length < IBAN_LENGTH[country]) { if (all[end] !== " ") compact += all[end]; end++; }
      return compact.length === IBAN_LENGTH[country] && ibanChecks(compact) ? mark("banking") + all.slice(end) : all;
    });
    text = text.replace(/\b[3-6]\d{3}(?: \d{4} \d{4} |-\d{4}-\d{4}-|\d{8})\d{4}\b/g, (all) => (cardChecks(all.replace(/\D/g, "")) ? mark("banking") : all));
    text = text.replace(/\b(\d{2})(\d{2})(\d{2})[-+A-FU-Y](\d{3})([0-9A-Y])\b/g, (all, d, m, y, n, last) => (codeChecks(d, m, d + m + y + n, last) ? mark("identity") : all));
    return { text, removed };
  }

  // What the viewer has of a picture's text is a cut-out, which may have lost the "password:" before a value. So a word that
  // looks like a random string or a long number goes as well.
  const looksRandom = word => {
    const digits = (word.match(/\d/g) || []).length;
    const letters = (word.match(/\p{L}/gu) || []).length;
    return (!letters && digits >= 6) || (word.length >= 10 && digits >= 2 && letters >= 2);
  };
  const cutOut = text => redact(text).text.replace(/[^\s“”]+/g, word => (!word.includes('[redacted:') && looksRandom(word) ? '[redacted]' : word));

  return { redact, cutOut };
})();
