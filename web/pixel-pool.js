// Display pixel buffers a worker reuses instead of allocating one per frame
// (decode-worker.js, original-worker.js): the page gives each shown buffer back
// once the view no longer needs it (pipeline.js `recycle`).
//
// The pool keeps the most recently returned buffers. A buffer of another size
// than the one asked for (left from before an SVC layer switch, a resize or a
// GL -> CPU display fallback, which changes I420 to RGBA) is dropped when it is
// passed over, so stale sizes never fill the pool and shut out the buffers of
// the current size (which once made every later frame allocate a new buffer).

export class PixelPool {
  /** `capacity`: the most buffers kept (one per frame in flight or on screen). */
  constructor(capacity) { this.capacity = capacity; this.spare = []; }
  /** A buffer of `length` bytes: a returned one of that size, else a new one. Spares of other sizes are dropped. */
  take(length) {
    const match = this.spare.findIndex(p => p.length === length);
    const pixels = match >= 0 ? this.spare[match] : new Uint8Array(length);
    this.spare = this.spare.filter((p, i) => i !== match && p.length === length);
    return pixels;
  }
  /** Keep a returned buffer (an ArrayBuffer), dropping the oldest when full. */
  give(buffer) {
    this.spare.push(new Uint8Array(buffer));
    if (this.spare.length > this.capacity) this.spare.shift();
  }
}
