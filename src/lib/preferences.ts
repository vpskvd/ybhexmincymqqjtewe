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

export function subscriptionInputValue(expiresAt: number | null, now: number): string {
  const days = remainingSubscriptionDays(expiresAt, now);
  return days > 0 ? String(days) : '';
}

export function formatLastLaunch(timestamp: number | null | undefined, now: number): string {
  if (!timestamp || timestamp <= 0) return 'Never';
  const seconds = Math.max(0, now - timestamp);
  if (seconds < 60) return 'Just now';
  if (seconds < 3600) return `${Math.floor(seconds / 60)} m ago`;
  if (seconds < 86400) return `${Math.floor(seconds / 3600)} h ago`;
  if (seconds < 86400 * 30) return `${Math.floor(seconds / 86400)} d ago`;
  return `${Math.floor(seconds / (86400 * 30))} mo ago`;
}
