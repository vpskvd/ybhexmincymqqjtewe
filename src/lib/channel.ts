export type GameId = 'cs2' | 'csgo';
export type ChannelRelease = {
  version: string; changelog: string; download_url: string; sha256: string;
  size: number; updated_at: string; outdated: boolean; software: string;
};
export type ChannelDocument = { schema_version: number; games: Record<GameId, ChannelRelease> };
export function emptyChannel(): ChannelDocument {
  const release = (): ChannelRelease => ({ version: '', changelog: '', download_url: '', sha256: '', size: 0, updated_at: '', outdated: false, software: 'v1' });
  return { schema_version: 1, games: { cs2: release(), csgo: release() } };
}
export function canOpenGame(installed: boolean, release: ChannelRelease): boolean { return installed && !release.outdated; }
export function usesChannelRelease(game: GameId, release: ChannelRelease, selectedVersion: string): boolean {
  return Boolean(release.download_url) && (game === 'cs2' || (selectedVersion === 'v2' && release.software === 'v2'));
}
export function friendlyFailure(error: string): string {
  if (/close CS2|already loaded/i.test(error)) return 'Close CS2 completely, then load again to apply the DLL.';
  if (/403|429|rate.limit/i.test(error)) return 'The update service is busy. Try again later.';
  if (/sha256|integrity|verification/i.test(error)) return 'The downloaded file could not be verified.';
  if (/timed?\s*out|timeout/i.test(error)) return 'The game or update service did not respond in time.';
  if (/outdated/i.test(error)) return 'This build is outdated. Wait for the next update.';
  if (/network|connect|dns|resolve|http/i.test(error)) return 'Check your connection and try again.';
  // Preserve useful native diagnostics (missing asset, locked file, Win32 error).
  return error.replace(/https?:\/\/[^\s)]+/gi, '[update service]').slice(0, 320) || 'Could not start the game. Try again.';
}
