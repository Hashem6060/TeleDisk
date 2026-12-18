'use strict';
// Telegram app key (api_id/api_hash from my.telegram.org), stored lightly obfuscated in src/api-key.dat
// (gitignored) and bundled into the build, so the end user only has to log in (QR code or phone).
// To set/change it: node build/set-api-key.js <api_id> <api_hash>
const fs = require('fs');
const path = require('path');

const ARQ = path.join(__dirname, 'api-key.dat');
const K = Buffer.from('TeleDisk');
const xor = (b) => Buffer.from(b.map((x, i) => x ^ K[i % K.length]));

function readApiKey() {
  if (process.env.TELEDISK_API_ID && process.env.TELEDISK_API_HASH) {
    return { apiId: String(process.env.TELEDISK_API_ID), apiHash: String(process.env.TELEDISK_API_HASH) };
  }
  try {
    const j = JSON.parse(xor(Buffer.from(fs.readFileSync(ARQ, 'utf8').trim(), 'base64')).toString('utf8'));
    if (/^\d+$/.test(String(j.apiId)) && /^[a-f0-9]{32}$/i.test(j.apiHash)) return { apiId: String(j.apiId), apiHash: j.apiHash };
  } catch {}
  return null;
}

function writeApiKey(apiId, apiHash, destino) {
  fs.writeFileSync(destino || ARQ, xor(Buffer.from(JSON.stringify({ apiId: String(apiId), apiHash: String(apiHash) }))).toString('base64'));
  return destino || ARQ;
}

module.exports = { readApiKey, writeApiKey };
