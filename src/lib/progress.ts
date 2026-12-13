type Scheduler = {
  now: () => number;
  request: (callback: () => void) => number;
  cancel: (id: number) => void;
};

// An activity indicator, not a measurement of bytes downloaded.
export async function withProgress<T>(operation: () => Promise<T>, update: (value: number) => void,
  scheduler: Scheduler = { now: () => performance.now(), request: (fn) => requestAnimationFrame(fn), cancel: (id) => cancelAnimationFrame(id) }
): Promise<T> {
  const start = scheduler.now();
  let frame: number | undefined;
  let active = true;
  const tick = () => {
    if (!active) return;
    update(Math.min(92, 8 + 84 * (1 - Math.exp(-(scheduler.now() - start) / 2500))));
    frame = scheduler.request(tick);
  };
  frame = scheduler.request(tick);
  try {
    const result = await operation();
    update(100);
    return result;
  } finally {
    active = false;
    if (frame !== undefined) scheduler.cancel(frame);
  }
}
