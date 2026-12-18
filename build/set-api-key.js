// Saves the Telegram app key (from my.telegram.org) that gets bundled into the .exe.
// Usage: node build/set-api-key.js 1234567 0123456789abcdef0123456789abcdef
const { writeApiKey, readApiKey } = require('../src/api-key');
const [apiId, apiHash] = process.argv.slice(2);
if (!/^\d{3,12}$/.test(apiId || '') || !/^[a-f0-9]{32}$/i.test(apiHash || '')) {
  console.error('Usage: node build/set-api-key.js <api_id> <api_hash>');
  process.exit(1);
}
console.log('Saved to', writeApiKey(apiId, apiHash));
console.log('Check: api_id =', readApiKey().apiId);
