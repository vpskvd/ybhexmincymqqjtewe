export function errorMessage(error: unknown): string {
  if (typeof error === 'string') return error;
  if (error && typeof error === 'object' && 'message' in error && typeof error.message === 'string') {
    return error.message;
  }
  return 'An unexpected error occurred. Please try again.';
}

export function parseSubscriptionDays(input: string): number {
  const value = input.trim().toLowerCase();
  if (value === '' || value === 'lifetime') return 0;
  if (!/^\d+$/.test(value)) throw new Error('Subscription days must be 0–36500 or lifetime.');
  const days = Number(value);
  if (!Number.isSafeInteger(days) || days > 36500) throw new Error('Subscription days must be 0–36500.');
  return days;
}

export function remainingSubscriptionDays(expiresAt: number | null, now: number): number {
  return expiresAt === null ? 0 : Math.max(0, Math.ceil((expiresAt - now) / 86400));
}
