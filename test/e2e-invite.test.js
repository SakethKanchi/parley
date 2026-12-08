import { test } from 'node:test';
import { randomBytes } from 'node:crypto';
import assert from 'node:assert/strict';
import { appIdFromToken, inviteUrl } from '../e2e/voice/invite.mjs';

test('appIdFromToken reads the bot id from the token\'s first segment', () => {
  const id = '123456789012345678';
  const fake = [Buffer.from(id).toString('base64url'), randomBytes(4).toString('base64url'),
    randomBytes(24).toString('base64url')].join('.');
  assert.equal(appIdFromToken(fake), id);
});

test('inviteUrl pins the guild when one is given', () => {
  const u = new URL(inviteUrl('42', '1024', '99'));
  assert.equal(u.searchParams.get('client_id'), '42');
  assert.equal(u.searchParams.get('scope'), 'bot applications.commands');
  assert.equal(u.searchParams.get('guild_id'), '99');
  assert.equal(new URL(inviteUrl('42', '1024')).searchParams.has('guild_id'), false);
});
