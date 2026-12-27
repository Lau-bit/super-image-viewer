// Made-up values only.
import test from 'node:test';
import assert from 'node:assert/strict';
import '../src/redact.js';

const { cutOut } = globalThis.screenRedact;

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
