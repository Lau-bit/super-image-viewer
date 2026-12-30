// Made-up values only.
import test from 'node:test';
import assert from 'node:assert/strict';
import '../src/redact.js';

const { cutOut, redact } = globalThis.screenRedact;

// The same lists as the tests in redact.rs.
const PASSWORDS = [
  ["password: Ab,cdEfgh123", "password: [redacted:assignment]"],
  ["Password: P@ss;Xk29dLmQ", "Password: [redacted:assignment]"],
  ["password: ab{cdEfgh1", "password: [redacted:assignment]"],
  ["password=[a]bcdefgh1", "password=[redacted:assignment]"],
  ["client_secret: ab'cd12345xyz", "client_secret: [redacted:assignment]"],
  ['Password: "my pass phrase 1"', 'Password: "[redacted:assignment]"'],
  ["password := 'it, is; long'", "password := '[redacted:assignment]'"],
  ["Passphrase: correct horse battery staple", "Passphrase: [redacted:assignment]"],
  ["password: hunter2, user: bob", "password: [redacted:assignment], user: bob"],
  ["login(password=hunter2) failed", "login(password=[redacted:assignment]) failed"],
  ['{"password":"x,y","user":"bob"}', '{"password":"[redacted:assignment]","user":"bob"}'],
  ['{"token":12345678,"count":2}', '{"token":[redacted:assignment],"count":2}'],
  ['{"secret":"a\\"b,c","n":1}', '{"secret":"[redacted:assignment]","n":1}'],
];
const NO_COLON = ["Password\nkissa1234", "Your password is Kissa1234", "Salasana\nkissa1234", "Password 12kissa34", "PW: kissa1234", "user / pass: kissa1234"];
const TALK = [
  "Forgot your password? Reset password by email.",
  "The password must have 8 characters, a number and a sign.",
  "Your password is too short. Use a password manager.",
  "password protected pages and OAuth2 tokens are not indexed",
  "Password OAuth2 login is off",
  "Salasana on liian lyhyt",
  "First pass: 40 images, second pass: none",
  "Tests pass: 1200 of 1200",
  "Never share your recovery phrase with anyone. Whoever has it can take everything you own, and nobody can give it back.",
  "Your seed phrase\nis a list of twelve words that lets you open the wallet on a new phone.",
  "Keep your backup codes in a safe place. Recovery codes are shown once.",
  "120 000 on GitHub, source code here",
  "The secret of good coffee is fresh beans; the token gesture did not help.",
];
const WORDS = "abandon ability able about above absent absorb abstract absurd abuse access accident".split(" ");

test('an agent gets no key, password or login code, also when the cut lost its label', () => {
  for (const text of ['OPENAI_API_KEY=Example0Value9', '"password": "Example0Value9"', 'Example0Value9 is all that is left', 'sk_live_Example0Value9']) {
    assert.doesNotMatch(cutOut(text), /Example0Value9/, text);
  }
  assert.equal(cutOut('Your code is 481516'), 'Your code is [redacted:code]');
  assert.equal(cutOut('tili FI21 1234 5600 0007 85'), 'tili [redacted:banking]');
});

test('ordinary titles stay whole', () => {
  for (const text of ['os error 5 in webview2', 'Top 10 of 2026', '“Battlefield 6 gameplay”']) assert.equal(cutOut(text), text);
});
test("a password goes whole, whatever signs are in it", () => {
  for (const [text, clean] of PASSWORDS) {
    assert.equal(redact(text).text, clean);
    assert.equal(redact(clean).text, clean, "a second pass must not chew its own labels");
  }
  for (const text of NO_COLON) assert.ok(redact(text).text.endsWith("[redacted:assignment]"), `${text} -> ${redact(text).text}`);
});
test("a private key goes with its body, a recovery phrase and backup codes go as a list", () => {
  const line = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASC".repeat(2);
  const key = `-----BEGIN RSA PRIVATE KEY-----\n${line}\n${line.slice(0, 30)}\nshortEnd12==\n-----END RSA PRIVATE KEY-----`;
  assert.equal(redact(`before\n${key}\nafter`).text, "before\n[redacted:private-key]\nafter");
  assert.equal(redact(`-----BEGIN PRIVATE KEY-----\n${line.slice(0, 40)}\nStatus bar`).text, "[redacted:private-key]\nStatus bar");
  const numbered = WORDS.map((word, at) => `${at + 1}. ${word}`);
  for (const list of [WORDS.join(" "), WORDS.join("\n"), numbered.join("\n"), numbered.join(" ")]) {
    for (const label of ["Recovery phrase:", "Seed phrase\n", "Your Secret Recovery Phrase\nWrite down these 12 words in order and keep them safe.\n"]) {
      const { text } = redact(`${label} ${list}\nContinue`);
      assert.ok(text.includes("[redacted:phrase]\nContinue") && !text.includes("ability"), text);
    }
  }
  assert.equal(redact("Backup codes\n1234 5678\n8765 4321\nDone").text, "Backup codes\n[redacted:code]\nDone");
  assert.equal(redact("Recovery codes\na1b2c-3d4e5\nqwert-yuiop\nDone").text, "Recovery codes\n[redacted:code]\nDone");
});
test("talk about passwords and codes stays", () => {
  for (const text of TALK) assert.equal(redact(text).text, text);
});
test("an account number behind a false start, and every kind of card", () => {
  assert.equal(redact("AB12 FI21 1234 5600 0007 85").text, "AB12 [redacted:banking]");
  for (const card of ["2223 0031 2200 3222", "378282246310005", "3782 822463 10005"]) assert.equal(redact(card).text, "[redacted:banking]", card);
});
