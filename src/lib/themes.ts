import palettes from './launcher-themes.json';

export type LauncherThemeName = keyof typeof palettes;
export const launcherThemes = [
  { name: 'blue', label: 'Blue', swatch: '#03a8f5' },
  { name: 'black', label: 'Black', swatch: '#50505c' },
  { name: 'light', label: 'Light', swatch: '#e1e5eb' }
] as const;

export function isLauncherTheme(value: unknown): value is LauncherThemeName {
  return value === 'blue' || value === 'black' || value === 'light';
}

export function themeStyle(name: LauncherThemeName): string {
  return Object.entries(palettes[name]).map(([key, value]) => `${key}: ${value}`).join('; ');
}
