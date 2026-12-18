'use strict';
// Optional file encryption (Settings > Encryption).
// - Each file is encrypted with AES-256-CTR before leaving the PC (Telegram only receives scrambled bytes).
//   CTR allows reading any part of the file (video seeking, thumbnails) without downloading everything.
// - The master key is random. Only its version "wrapped" with the user's password (scrypt + AES-256-GCM)
//   goes into the index (saved in the channel): without the password nobody can open it. Changing the
//   password only re-wraps the key.
// - On this PC the master key is stored encrypted by Windows (DPAPI), so the password is not asked every time.
const crypto = require('crypto');

const SCRYPT = { N: 1 << 15, r: 8, p: 1, maxmem: 64 * 1024 * 1024 };

function derivar(senha, sal) {
  return crypto.scryptSync(String(senha).normalize('NFC'), sal, 32, SCRYPT);
}

/** Short fingerprint of the key (does not reveal the key): tells whether the stored key is the account's. */
const idChave = (k) => crypto.createHash('sha256').update(Buffer.concat([Buffer.from('teledisk-id'), k])).digest('hex').slice(0, 16);

/** Creates the master key and the package that goes into the index. */
function criarCofre(senha) {
  const chave = crypto.randomBytes(32);
  return { chave, cofre: embrulhar(chave, senha) };
}

function embrulhar(chave, senha) {
  if (!senha || String(senha).length < 6) throw new Error('The password must be at least 6 characters.');
  const sal = crypto.randomBytes(16), iv = crypto.randomBytes(12);
  const c = crypto.createCipheriv('aes-256-gcm', derivar(senha, sal), iv);
  const emb = Buffer.concat([c.update(chave), c.final()]);
  return { v: 1, id: idChave(chave), sal: sal.toString('base64'), iv: iv.toString('base64'), chave: emb.toString('base64'), tag: c.getAuthTag().toString('base64'), at: Date.now() };
}

/** Opens the vault with the password. Wrong password = error. */
function abrirCofre(cofre, senha) {
  try {
    const d = crypto.createDecipheriv('aes-256-gcm', derivar(senha, Buffer.from(cofre.sal, 'base64')), Buffer.from(cofre.iv, 'base64'));
    d.setAuthTag(Buffer.from(cofre.tag, 'base64'));
    return Buffer.concat([d.update(Buffer.from(cofre.chave, 'base64')), d.final()]);
  } catch { throw Object.assign(new Error('Wrong encryption password.'), { code: 'SENHA' }); }
}

/** CTR counter at byte 'offset' (a multiple of 16 or not). */
function contador(iv, offset) {
  const n = (BigInt('0x' + iv.toString('hex')) + BigInt(Math.floor(offset / 16))) % (1n << 128n);
  return Buffer.from(n.toString(16).padStart(32, '0'), 'hex');
}

/** Encrypts/decrypts (the same operation in CTR) a chunk that starts at byte 'offset' of the file. */
function aplicarCTR(chave, ivB64, offset, buf) {
  const iv = Buffer.from(ivB64, 'base64');
  const d = crypto.createDecipheriv('aes-256-ctr', chave, contador(iv, offset));
  const pular = offset % 16;
  if (pular) d.update(Buffer.alloc(pular));
  return d.update(buf);
}

/** Streaming encryptor for a new upload. */
function novoCifrador(chave) {
  const iv = crypto.randomBytes(16);
  const c = crypto.createCipheriv('aes-256-ctr', chave, iv);
  return { iv: iv.toString('base64'), cifrar: (b) => c.update(b) };
}

module.exports = { idChave, criarCofre, embrulhar, abrirCofre, aplicarCTR, novoCifrador };
