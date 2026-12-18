'use strict';
// Tiny size-capped cache with least-recently-used eviction (Map keeps insertion order).

class LruCache {
  constructor(max = 2000) { this.max = max; this.map = new Map(); }
  get size() { return this.map.size; }
  has(k) { return this.map.has(k); }
  get(k) {
    if (!this.map.has(k)) return undefined;
    const v = this.map.get(k);
    this.map.delete(k); this.map.set(k, v); // mark as most recently used
    return v;
  }
  set(k, v) {
    if (this.map.has(k)) this.map.delete(k);
    this.map.set(k, v);
    while (this.map.size > this.max) this.map.delete(this.map.keys().next().value);
    return this;
  }
  delete(k) { return this.map.delete(k); }
  clear() { this.map.clear(); }
}

module.exports = { LruCache };
