'use strict';
// Retry helper for Telegram calls: waits out FLOOD_WAITs and retries transient/network failures,
// but gives up immediately on permanent RPC errors (bad peer, no rights, ...).

const TRANSIENT_RPC = /^(TIMEOUT|RPC_CALL_FAIL|RPC_MCGET_FAIL|INTERNAL|SERVER_ERROR|MSG_WAIT_FAILED|WORKER_BUSY_TOO_LONG_RETRY|FILE_PART_\d+_MISSING|CONNECTION_.*)$/i;

/** True if retrying the same call could plausibly succeed. */
function isRetryable(e) {
  if (!e) return false;
  if (e.seconds) return true;                                   // FLOOD_WAIT / SLOWMODE_WAIT
  if (e.errorMessage) return TRANSIENT_RPC.test(e.errorMessage); // a real RPC error: only the transient ones
  if (e.code === 'EACCES' || e.code === 'ENOENT') return false;
  return true;                                                  // network error, socket closed, timeout...
}

const defaultSleep = (ms) => new Promise((r) => setTimeout(r, ms));

/**
 * Runs fn() until it succeeds.
 * @param {() => Promise<any>} fn
 * @param {object} [o]
 * @param {number} [o.tries=6]       attempts for ordinary failures (FLOOD_WAITs do not count)
 * @param {number} [o.maxFloods=30]  how many FLOOD_WAITs to sit through before giving up
 * @param {number} [o.baseMs=1000]   backoff step: attempt n waits baseMs * n
 * @param {(ms:number)=>Promise} [o.sleep]
 * @param {()=>void} [o.check]       called before every attempt; throw to abort (e.g. user cancelled)
 * @param {(e:Error, n:number, waitMs:number)=>void} [o.onRetry]
 */
async function retry(fn, o = {}) {
  const { tries = 6, maxFloods = 30, baseMs = 1000, sleep = defaultSleep, check, onRetry } = o;
  let failures = 0, floods = 0;
  for (;;) {
    if (check) check();
    try {
      return await fn();
    } catch (e) {
      if (!isRetryable(e)) throw e;
      let wait;
      if (e.seconds) {
        if (++floods > maxFloods) throw e;
        wait = Math.min(e.seconds, 60) * 1000;
      } else {
        if (++failures >= tries) throw e;
        wait = baseMs * failures;
      }
      if (onRetry) onRetry(e, failures + floods, wait);
      await sleep(wait);
    }
  }
}

module.exports = { retry, isRetryable };
