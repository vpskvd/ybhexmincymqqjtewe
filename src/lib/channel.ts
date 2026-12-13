export type GameId = 'cs2' | 'csgo';
export type ChannelRelease = {
  version: string; changelog: string; download_url: string; sha256: string;
  size: number; updated_at: string; outdated: boolean;
};
export type ChannelDocument = { schema_version: number; games: Record<GameId, ChannelRelease> };
export function emptyChannel(): ChannelDocument {
  const release = (): ChannelRelease => ({ version: '', changelog: '', download_url: '', sha256: '', size: 0, updated_at: '', outdated: false });
  return { schema_version: 1, games: { cs2: release(), csgo: release() } };
}
export function canOpenGame(installed: boolean, release: ChannelRelease): boolean { return installed && !release.outdated; }
export function usesChannelRelease(_game: GameId, release: ChannelRelease, _selectedVersion: string): boolean {
  return _game === 'cs2' && Boolean(release.download_url);
}
export function friendlyFailure(error: string): string {
  if (/already loaded/i.test(error) && /CS:GO|csgo|Neverlose/i.test(error)) return 'Close CS:GO completely, then let the launcher start it again.';
  if (/close CS2|already loaded/i.test(error)) return 'Close CS2 completely, then load again to apply the DLL.';
  const rateLimited = /\brate[ -]?limit(?:ed|ing)?\b|\btoo many requests\b/i.test(error)
    || /\bHTTP(?:\s+status)?(?:\s+(?:(?:client|server)\s+)?error)?\s*[:(]?\s*429\b/i.test(error)
    || /\bstatus(?:\s+code)?\s*[:=(]\s*429\b/i.test(error);
  if (rateLimited) return 'The update service is busy. Try again later.';
  if (/\bHTTP(?:\s+status)?(?:\s+(?:(?:client|server)\s+)?error)?\s*[:(]?\s*403\b/i.test(error)) return 'The update service denied access (HTTP 403).';
  if (/sha256|integrity|verification/i.test(error)) return 'The downloaded file could not be verified.';
  if (/timed?\s*out|timeout/i.test(error)) return 'The game or update service did not respond in time.';
  if (/outdated/i.test(error)) return 'This build is outdated. Wait for the next update.';
  if (/network|connect|dns|resolve|http/i.test(error)) return 'Check your connection and try again.';
  // Preserve useful native diagnostics (missing asset, locked file, Win32 error).
  return error.replace(/https?:\/\/[^\s)]+/gi, '[update service]').slice(0, 320) || 'Could not start the game. Try again.';
}
