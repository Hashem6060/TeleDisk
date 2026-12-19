// Regenerates js-compat.json from the JavaScript edition (branch javascript-edition).
// Usage: node core/tests/make-js-fixtures.js <path to a checkout of javascript-edition>
const path = require('path');
const js = path.resolve(process.argv[2] || '../TeleDisk-js');
const cifra = require(path.join(js, 'src/cifra'));
const { mesclarIndices } = require(path.join(js, 'src/sync'));
const zlib = require('zlib');
const { chave, cofre } = cifra.criarCofre('senha-Ç-teste'); // non-ASCII: checks NFC + UTF-8
const plain = Buffer.from(Array.from({ length: 70000 }, (_, i) => (i * 7) % 256));
const c = cifra.novoCifrador(chave);
const enc = Buffer.concat([c.cifrar(plain.subarray(0, 12345)), c.cifrar(plain.subarray(12345))]);
const f = (p, id, t) => ({ path: p, type: 'file', size: 1, parts: [{ msgId: id, size: 1 }], mtime: t });
const ix = (nodes, meta) => ({ app: 'teledisk', version: 1, rev: 1, nodes, meta: meta || {} });
const base = ix([f('/a', 1, 1), f('/b', 2, 1), f('/c', 3, 1)]);
const local = ix([f('/a', 9, 5), f('/c', 3, 1)], { cifra: { v: 1, at: 5 } });
const remoto = ix([f('/a', 1, 1), f('/b', 2, 1), f('/d', 4, 2)], { cifra: { v: 1, at: 9 } });
const merged = mesclarIndices(base, local, remoto);
const backup = zlib.gzipSync(Buffer.from(JSON.stringify(remoto)));
require('fs').writeFileSync(__dirname + '/fixtures/js-compat.json', JSON.stringify({
  senha: 'senha-Ç-teste', chave: chave.toString('base64'), cofre, iv: c.iv,
  plain: plain.toString('base64'), enc: enc.toString('base64'), idChave: cifra.idChave(chave),
  merge: { base, local, remoto, merged: merged.json, igual: merged.igualAoRemoto },
  backupGz: backup.toString('base64'),
}, null, 1));
console.log('ok');
