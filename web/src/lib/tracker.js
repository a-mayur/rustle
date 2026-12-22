const COLORS = 8;

/**
 * Adds a speed and a stable color to each byte range by comparing it with the previous
 * snapshot. A range keeps its start when it is split, so the start identifies it.
 */
export class SegmentTracker {
  #jobs = new Map();

  /** Returns a Map from download id to its ranges with `speed` and `color` (1-8). */
  update(jobs, now) {
    const next = new Map();
    const result = new Map();
    for (const job of jobs) {
      if (job.segments.length === 0) continue;
      const prev = this.#jobs.get(job.id) ?? { ranges: new Map(), used: 0 };
      const state = { ranges: new Map(), used: prev.used };
      const segments = job.segments.map((s) => {
        const p = prev.ranges.get(s.start);
        const seconds = p ? (now - p.time) / 1000 : 0;
        const measured = seconds > 0 ? Math.max(0, s.pos - p.pos) / seconds : 0;
        const range = {
          pos: s.pos,
          time: now,
          // Average with the previous value: server progress steps do not line up with ticks.
          speed: p?.speed ? (p.speed + measured) / 2 : measured,
          color: p?.color ?? (state.used++ % COLORS) + 1,
        };
        state.ranges.set(s.start, range);
        return { ...s, speed: range.speed, color: range.color };
      });
      next.set(job.id, state);
      result.set(job.id, segments);
    }
    this.#jobs = next;
    return result;
  }
}
