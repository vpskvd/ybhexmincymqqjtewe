<script lang="ts">
  import { onMount } from 'svelte';
  import { errorMessage, parseSubscriptionDays, remainingSubscriptionDays } from '$lib/preferences';
  import { withProgress } from '$lib/progress';
  import { isLauncherTheme, launcherThemes, themeStyle, type LauncherThemeName } from '$lib/themes';
  import { emptyChannel, canOpenGame, friendlyFailure, usesChannelRelease, type ChannelDocument } from '$lib/channel';
  import { scale } from 'svelte/transition';
  import { cubicOut } from 'svelte/easing';
  import { invoke } from '@tauri-apps/api/core';
  import { openUrl } from '@tauri-apps/plugin-opener';
  import { getCurrentWindow } from '@tauri-apps/api/window';

  const interfacePreview = import.meta.env.MODE === 'interface-preview';

  type Branch = 'Release' | 'Nightly';
  type Game = 'cs2' | 'csgo';
  type View = 'boot' | 'launcher' | 'details' | 'closingDetails' | 'launching';
  type InstalledGames = {
    cs2_legacy_branch: boolean;
    csgo_standalone: boolean;
    csgo_running: boolean;
    cs2: boolean;
    cs2_running: boolean;
  };
  type ConfigEntry = {
    entry_id: number;
    name: string;
  };
  type LauncherVersion = {
    tag: string;
    name: string;
    changelog: string;
    updated_at: string;
    url: string;
    assets: LauncherAsset[];
  };
  type LauncherAsset = {
    name: string;
    url: string;
    size: number;
  };

  const WEBSITE_URL = 'https://gs.femboy.tw';
  const DISCORD_URL = 'https://discord.gg/YzDpcsEhCE';
  const API_DOCS_URLS: Record<Game, string> = {
    cs2: 'https://docs.neverlose.cc/cs2/product/overview/overview',
    csgo: 'https://docs.neverlose.cc/csgo/overview/overview'
  };

  let view = $state<View>('boot');
  let game = $state<Game>('cs2');
  let installedStatus = $state<InstalledGames>({
    cs2_legacy_branch: false,
    csgo_standalone: false,
    csgo_running: false,
    cs2: false,
    cs2_running: false,
  });
  const isCsgoInstalledOrRunning = $derived(
    installedStatus.cs2_legacy_branch || installedStatus.csgo_standalone || installedStatus.csgo_running
  );
  const isCs2InstalledOrRunning = $derived(
    installedStatus.cs2 || installedStatus.cs2_running
  );
  let branch = $state<Branch>('Release');
  let branchOpen = $state(false);
  let versionOpen = $state(false);
  let configOpen = $state(false);
  let profileOpen = $state(false);
  let channel = $state<ChannelDocument>(emptyChannel());
  let updatesPending = $state(true);
  let updateFailed = $state(false);
  let notice = $state<{ title: string; message: string } | null>(null);
  let settingsPending = $state(true);
  let profileSaving = $state(false);
  let profileError = $state('');
  let username = $state('Player');
  let profileNameInput = $state('');
  let subscriptionDays = $state(0);
  let subscriptionExpiresAt = $state<number | null>(null);
  let subscriptionDirty = $state(false);
  let subscriptionEditRevision = 0;
  let savedSubscriptionRevision = 0;
  let reducedMotion = $state(false);
  let subscriptionDaysInput = $state('lifetime');
  let subscriptionExpiry = $state('lifetime');
  let avatarDataUrl = $state('');
  let savedAvatarDataUrl = '';
  let avatarSaving = $state(false);
  let avatarError = $state('');
  let avatarRevision = 0;
  let savedAvatarRevision = 0;
  let avatarWork: Promise<void> = Promise.resolve();
  let avatarInput = $state<HTMLInputElement | null>(null);
  let configs = $state<ConfigEntry[]>([]);
  let selectedConfigId = $state<number | null>(null);

  const CSGO_RELEASES: LauncherVersion[] = [
    {
      tag: 'v1',
      name: 'Neverlose',
      changelog: 'Neverlose for Counter-Strike: Global Offensive Legacy.',
      updated_at: '',
      url: '',
      assets: []
    },
    {
      tag: 'v2',
      name: 'Gamesense',
      changelog: 'Gamesense for Counter-Strike: Global Offensive Legacy.',
      updated_at: '',
      url: 'https://github.com/vpskvd/potehwjbn/releases/tag/v2',
      assets: []
    }
  ];

  let csgoSelectedVersion = $state<string>('v1');
  let cs2SelectedVersion = $state<string>('');
  let cs2GitMetadata = $state<LauncherGitMetadata>({ releases: [], nightlies: [] });
  let csgoGitMetadata = $state<LauncherGitMetadata>({ releases: CSGO_RELEASES, nightlies: [] });

  let launchPending = $state(false);
  let launchRevision = 0;
  let progress = $state(0);
  let launcherTheme = $state<LauncherThemeName>(cachedTheme());
  const themeVariables = $derived(themeStyle(launcherTheme));
  let themeSaving = $state(false);
  let themeError = $state('');
  let savedTheme: LauncherThemeName = cachedTheme();
  let themeRevision = 0;
  let themeQueue: Promise<void> = Promise.resolve();
  let lastLaunchCs2 = $state<number | null>(null);
  let lastLaunchCsgo = $state<number | null>(null);
  let currentTimestamp = $state(Math.floor(Date.now() / 1000));
  const DETAILS_OUT_MS = 240;
  let detailsCloseTimer: number | undefined;
  let closeTimer: number | undefined;
  const detailsVisible = $derived(view === 'details' || view === 'launching');

  const selectedVersionList = $derived(
    game === 'csgo'
      ? csgoGitMetadata.releases
      : branch === 'Release' ? cs2GitMetadata.releases : cs2GitMetadata.nightlies
  );
  const selectedVersion = $derived(
    game === 'csgo' ? csgoSelectedVersion : cs2SelectedVersion
  );
  const selectedVersionData = $derived(
    selectedVersionList.find((version) => version.tag === selectedVersion)
  );
  const remoteRelease = $derived(channel.games[game]);
  const customRelease = $derived(usesChannelRelease(game, remoteRelease, selectedVersion));
  const selectedVersionLabel = $derived(customRelease ? remoteRelease.version :
    game === 'csgo'
      ? (selectedVersionData?.name ?? (selectedVersion === 'v2' ? 'Gamesense' : 'Neverlose'))
      : (selectedVersion || 'No builds')
  );
  const selectedBranchLabel = $derived(`${branch} ${selectedVersionLabel}`);

  type CsgoClientType = 'auto' | 'standalone' | 'steam';
  let csgoClientType = $state<CsgoClientType>('auto');
  let clientMenuOpen = $state(false);

  const detectedCsgoClient = $derived.by(() => {
    if (csgoClientType === 'standalone' && installedStatus.csgo_standalone) {
      return 'standalone';
    }
    if (csgoClientType === 'steam' && installedStatus.cs2_legacy_branch) {
      return 'steam';
    }
    if (installedStatus.csgo_standalone && !installedStatus.cs2_legacy_branch) {
      return 'standalone';
    }
    if (installedStatus.cs2_legacy_branch && !installedStatus.csgo_standalone) {
      return 'steam';
    }
    if (installedStatus.csgo_standalone && installedStatus.cs2_legacy_branch) {
      return csgoClientType === 'standalone' ? 'standalone' : 'steam';
    }
    return 'none';
  });

  const csgoClientLabel = $derived.by(() => {
    if (detectedCsgoClient === 'standalone') {
      return 'CS:GO Legacy';
    }
    if (detectedCsgoClient === 'steam') {
      return 'CS:GO Steam';
    }
    return 'Not installed';
  });

  const csgoTargetAppId = $derived(detectedCsgoClient === 'standalone' ? 4465480 : 730);

  const selectedConfigName = $derived(
    configs.find((config) => config.entry_id === selectedConfigId)?.name ?? 'Loading...'
  );
  const versions = $derived(selectedVersionList);
  const updatedAtLabel = $derived(formatGitDate(customRelease ? remoteRelease.updated_at : selectedVersionData?.updated_at));
  const changelogEntries = $derived(parseChangelog(customRelease ? remoteRelease.changelog : selectedVersionData?.changelog));
  const selectedReleaseUrl = $derived(selectedVersionData?.url ?? '');
  const remainingDays = $derived(remainingSubscriptionDays(subscriptionExpiresAt, currentTimestamp));
  const subscriptionExpired = $derived(subscriptionExpiresAt !== null && remainingDays === 0);
  const subscriptionCardText = $derived(
    subscriptionExpired ? 'Subscription expired' : subscriptionExpiresAt === null
      ? 'Lifetime subscription'
      : remainingDays === 1
        ? 'Expires in 1 day'
        : `Expires in ${remainingDays} days`
  );
  const appWindow = getOptionalCurrentWindow();

  type LauncherTheme = {
    name: LauncherThemeName;
    source: string;
    variables: Record<string, string>;
  };

  type LauncherSettings = {
    username: string;
    avatar_data_url: string | null;
    subscription_days: number;
    subscription_expires_at: number | null;
    subscription_lifetime: boolean;
    subscription_expired: boolean;
    profile_sync_error: string | null;
    subscription_expiry: string;
    selected_config_id: number | null;
    configs: ConfigEntry[];
    last_launch_cs2?: number | null;
    last_launch_csgo?: number | null;
  };

  type LauncherGitMetadata = {
    releases: LauncherVersion[];
    nightlies: LauncherVersion[];
  };

  function getOptionalCurrentWindow() {
    try {
      return getCurrentWindow();
    } catch {
      return null;
    }
  }

  function hasTauriRuntime() {
    return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
  }

  function usesLauncherBackend() {
    return !interfacePreview && hasTauriRuntime();
  }

  onMount(() => {
    const motionPreference = window.matchMedia('(prefers-reduced-motion: reduce)');
    const updateMotionPreference = () => { reducedMotion = motionPreference.matches; };
    updateMotionPreference();
    motionPreference.addEventListener('change', updateMotionPreference);
    const blockContextMenu = (event: MouseEvent) => {
      event.preventDefault();
    };

    const blockDevtoolsShortcuts = (event: KeyboardEvent) => {
      const key = event.key.toLowerCase();
      const opensDevtools =
        event.key === 'F12' ||
        (event.ctrlKey && event.shiftKey && (key === 'i' || key === 'j' || key === 'c')) ||
        (event.ctrlKey && key === 'u');

      if (opensDevtools) {
        event.preventDefault();
        event.stopPropagation();
        return;
      }

      if (event.key === 'Escape' && !event.isComposing) {
        // Input Escape handlers cancel just the field being edited.
        if (profileOpen && event.target instanceof HTMLInputElement && event.target.closest('.profile-popout')) return;
        if (profileOpen) { cancelProfileEdit(); profileOpen = false; }
        else if (!branchOpen && !versionOpen && !clientMenuOpen && !configOpen && view === 'details') closeDetails();
        closeMenus();
        event.preventDefault();
        event.stopPropagation();
      }
    };

    const closeFloatingMenus = (event: MouseEvent) => {
      const target = event.target as HTMLElement;

      if (
        target.closest(
          '.branch-trigger, .branch-menu, .metadata-trigger, .branch-text-link, .metadata-menu, .changelog a, .profile-trigger, .profile-popout, .background-dim'
        )
      ) {
        return;
      }

      closeMenus();
    };

    window.addEventListener('contextmenu', blockContextMenu);
    window.addEventListener('keydown', blockDevtoolsShortcuts, true);
    window.addEventListener('mousedown', closeFloatingMenus, true);
    window.addEventListener('mousedown', dragWindow, true);

    try {
      const savedCsgo = localStorage.getItem('nl_csgo_version');
      if (savedCsgo && (savedCsgo === 'v1' || savedCsgo === 'v2')) {
        csgoSelectedVersion = savedCsgo;
      }
      const savedClient = localStorage.getItem('nl_csgo_client_type');
      if (savedClient && (savedClient === 'standalone' || savedClient === 'steam')) {
        csgoClientType = savedClient;
      }
    } catch {}

    void loadTheme();
    void loadSettings();
    void detectInstalledGames();
    void refreshUpdates();
    const bootTimer = window.setTimeout(showLauncher, motionTime(600));

    const timeTicker = window.setInterval(() => {
      currentTimestamp = Math.floor(Date.now() / 1000);
    }, 15000);

    return () => {
      motionPreference.removeEventListener('change', updateMotionPreference);
      window.clearInterval(timeTicker);
      window.clearTimeout(bootTimer);
      window.clearTimeout(closeTimer);
      window.clearTimeout(detailsCloseTimer);
      window.removeEventListener('contextmenu', blockContextMenu);
      window.removeEventListener('keydown', blockDevtoolsShortcuts, true);
      window.removeEventListener('mousedown', closeFloatingMenus, true);
      window.removeEventListener('mousedown', dragWindow, true);
    };
  });

  async function detectInstalledGames() {
    if (!usesLauncherBackend()) {
      installedStatus = {
        cs2_legacy_branch: true,
        csgo_standalone: true,
        csgo_running: false,
        cs2: true,
        cs2_running: false,
      };
      return;
    }
    try {
      installedStatus = await invoke<InstalledGames>('detect_installed_games');
    } catch (error) {
      console.warn('Failed to detect installed games', error);
    }
  }

  const appids: Record<Game, number> = {
      csgo: 730,
      cs2: 730,
  };

  function showLauncher() {
    view = 'launcher';
  }

  function cachedTheme(): LauncherThemeName {
    try { const value = localStorage.getItem('nl_launcher_theme'); return isLauncherTheme(value) ? value : 'blue'; }
    catch { return 'blue'; }
  }

  function cacheTheme(name: LauncherThemeName) {
    try { localStorage.setItem('nl_launcher_theme', name); } catch {}
  }

  async function loadTheme() {
    if (!usesLauncherBackend()) return;
    const revision = themeRevision;
    try {
      const theme = await invoke<LauncherTheme>('load_launcher_theme');
      if (revision !== themeRevision) return;
      launcherTheme = theme.name;
      savedTheme = theme.name;
      cacheTheme(theme.name);
    } catch (error) {
      if (revision === themeRevision) themeError = errorMessage(error);
    }
  }

  async function selectLauncherTheme(name: LauncherThemeName) {
    if (name === launcherTheme && !themeError) return;
    const revision = ++themeRevision;
    launcherTheme = name;
    themeSaving = true;
    themeError = '';
    const save = async () => {
      try {
        if (usesLauncherBackend()) await invoke<LauncherTheme>('save_launcher_theme', { name });
        savedTheme = name;
        cacheTheme(name);
      } catch (error) {
        if (revision === themeRevision) {
          launcherTheme = savedTheme;
          cacheTheme(savedTheme);
          themeError = errorMessage(error);
        }
      } finally {
        if (revision === themeRevision) themeSaving = false;
      }
    };
    themeQueue = themeQueue.then(save, save);
    await themeQueue;
  }

  async function loadSettings() {
    try {
      if (!usesLauncherBackend()) {
        profileNameInput = username;
        return;
      }
      const settings = await invoke<LauncherSettings>('load_launcher_settings');
      applyLauncherSettings(settings);
    } catch (error) {
      console.warn('Failed to load launcher settings', error);
      profileError = errorMessage(error);
    } finally {
      settingsPending = false;
    }
  }

  function applyLauncherSettings(settings: LauncherSettings) {
    currentTimestamp = Math.floor(Date.now() / 1000);
    username = settings.username || 'Player';
    profileNameInput = username;
    subscriptionDays = settings.subscription_days ?? 0;
    subscriptionExpiresAt = settings.subscription_expires_at;
    subscriptionDirty = false;
    profileError = settings.profile_sync_error ?? '';
    savedDays = subscriptionDays;
    subscriptionDaysInput = subscriptionExpiresAt === null ? 'lifetime' : settings.subscription_expired ? 'expired' : String(subscriptionDays);
    subscriptionExpiry = settings.subscription_expiry ?? (subscriptionDays === 0 ? 'lifetime' : `${subscriptionDays} days`);
    if (savedAvatarRevision === 0) savedAvatarDataUrl = settings.avatar_data_url ?? '';
    if (savedAvatarRevision === 0 && !avatarSaving) avatarDataUrl = savedAvatarDataUrl;
    configs = settings.configs;
    selectedConfigId = settings.selected_config_id ?? settings.configs[0]?.entry_id ?? null;
    lastLaunchCs2 = settings.last_launch_cs2 ?? null;
    lastLaunchCsgo = settings.last_launch_csgo ?? null;
  }

  async function refreshUpdates() {
    updatesPending = true;
    try {
      if (usesLauncherBackend()) {
        const result = await invoke<{ cs2: LauncherGitMetadata | null; csgo: LauncherGitMetadata; channel: ChannelDocument; cannot_update: boolean }>('check_launcher_updates');
        channel = result.channel;
        if (result.cs2) cs2GitMetadata = result.cs2;
        if (result.csgo.releases.length) csgoGitMetadata = result.csgo;
        cs2SelectedVersion = result.channel.games.cs2.download_url ? result.channel.games.cs2.version : result.cs2?.releases[0]?.tag ?? '';
        updateFailed = result.cannot_update;
      }
    } catch (error) {
      console.warn('Startup update failed', error);
      updateFailed = true;
    } finally {
      updatesPending = false;
    }
  }

  function openGameDetails(selectedGame: Game) {
    if ((view !== 'launcher' && view !== 'closingDetails') || channel.games[selectedGame].outdated) return;
    game = selectedGame;
    openDetails();
  }

  async function minimizeWindow(event?: MouseEvent) {
    event?.preventDefault();
    event?.stopPropagation();
    if (!hasTauriRuntime()) {
      return;
    }
    if (interfacePreview) await appWindow?.minimize();
    else await invoke('minimize_main_window');
  }

  async function closeWindow(event?: MouseEvent) {
    event?.preventDefault();
    event?.stopPropagation();
    if (!hasTauriRuntime()) {
      return;
    }
    await Promise.all([avatarWork, preferencesQueue, themeQueue]);
    if (interfacePreview) await appWindow?.close();
    else await invoke('close_main_window');
  }

  function motionTime(milliseconds: number) { return reducedMotion ? 0 : milliseconds; }

  function dismissPanel() {
    if (profileOpen) closeMenus();
    else closeDetails();
  }

  function openDetails() {
    launchRevision++;
    window.clearTimeout(detailsCloseTimer);
    detailsCloseTimer = undefined;
    window.clearTimeout(closeTimer);
    closeTimer = undefined;
    view = 'details';
    branchOpen = false;
    versionOpen = false;
    clientMenuOpen = false;
    configOpen = false;
    launchPending = false;
    profileOpen = false;
  }

  function closeDetails() {
    if (view !== 'details') return;
    launchRevision++;
    branchOpen = false;
    versionOpen = false;
    clientMenuOpen = false;
    configOpen = false;
    launchPending = false;

    if (reducedMotion) {
      view = 'launcher';
      return;
    }
    view = 'closingDetails';
    detailsCloseTimer = window.setTimeout(() => {
      view = 'launcher';
      detailsCloseTimer = undefined;
    }, DETAILS_OUT_MS);
  }

  function toggleBranch(event: MouseEvent) {
    event.stopPropagation();
    versionOpen = false;
    configOpen = false;
    branchOpen = !branchOpen;
  }

  function selectBranch(next: Branch) {
    branch = next;
    cs2SelectedVersion = (next === 'Release' ? cs2GitMetadata.releases : cs2GitMetadata.nightlies)[0]?.tag ?? '';
    branchOpen = false;
  }

  function toggleVersion(event: MouseEvent) {
    event.stopPropagation();
    configOpen = false;
    branchOpen = false;
    clientMenuOpen = false;
    versionOpen = !versionOpen;
  }

  function selectVersion(version: string) {
    if (game === 'csgo') {
      csgoSelectedVersion = version;
      try {
        localStorage.setItem('nl_csgo_version', version);
      } catch {}
    } else {
      cs2SelectedVersion = version;
    }
    versionOpen = false;
  }

  function toggleClientMenu(event: MouseEvent) {
    event.stopPropagation();
    versionOpen = false;
    branchOpen = false;
    configOpen = false;
    clientMenuOpen = !clientMenuOpen;
  }

  function selectCsgoClient(type: CsgoClientType) {
    csgoClientType = type;
    try {
      localStorage.setItem('nl_csgo_client_type', type);
    } catch {}
    clientMenuOpen = false;
  }

  function toggleConfig(event: MouseEvent) {
    event.stopPropagation();
    branchOpen = false;
    versionOpen = false;
    configOpen = !configOpen;
  }

  function selectConfig(config: ConfigEntry) {
    selectedConfigId = config.entry_id;
    configOpen = false;
  }

  async function openExternal(url: string) {
    if (!url) {
      return;
    }

    if (!hasTauriRuntime()) {
      window.open(url, '_blank', 'noreferrer');
      return;
    }

    try {
      await openUrl(url);
    } catch (error) {
      console.warn('Failed to open link', error);
    }
  }

  function openProfile(event: MouseEvent) {
    event.stopPropagation();
    if (view !== 'launcher') return;
    if (profileOpen) {
      closeMenus();
      return;
    }
    currentTimestamp = Math.floor(Date.now() / 1000);
    if (!profileSaving && !profileError) {
      profileNameInput = username;
      subscriptionDays = remainingDays;
      savedDays = remainingDays;
      subscriptionDaysInput = subscriptionExpiresAt === null ? 'lifetime' : subscriptionExpired ? 'expired' : String(remainingDays);
      subscriptionDirty = false;
    }
    branchOpen = false;
    versionOpen = false;
    clientMenuOpen = false;
    configOpen = false;
    profileOpen = true;
  }

  function chooseAvatar() {
    avatarInput?.click();
  }

  function handleAvatarChange(event: Event) {
    const input = event.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    input.value = '';
    if (!file) return;
    avatarWork = autosaveAvatar(file);
  }

  async function autosaveAvatar(file: File) {
    const revision = ++avatarRevision;
    avatarSaving = true;
    avatarError = '';
    try {
      if (!file.type.startsWith('image/')) throw new Error('Choose an image file.');
      if (file.size > 10 * 1024 * 1024) throw new Error('Choose an image smaller than 10 MiB.');
      const rounded = await roundedAvatarPng(file);
      if (revision !== avatarRevision) return;
      avatarDataUrl = rounded.dataUrl;
      const save = async () => {
        const settings = usesLauncherBackend()
          ? await invoke<LauncherSettings>('save_launcher_avatar', { avatarBytes: Array.from(rounded.bytes) })
          : null;
        savedAvatarDataUrl = settings?.avatar_data_url ?? rounded.dataUrl;
        savedAvatarRevision = revision;
        if (revision === avatarRevision) {
          avatarDataUrl = savedAvatarDataUrl;
          avatarError = settings?.profile_sync_error ? 'Photo saved. CS2 sync: ' + settings.profile_sync_error : '';
        }
      };
      const job = preferencesQueue.then(save, save);
      preferencesQueue = job.catch(() => undefined);
      await job;
    } catch (error) {
      if (revision === avatarRevision) {
        avatarDataUrl = savedAvatarDataUrl;
        avatarError = errorMessage(error);
      }
    } finally {
      if (revision === avatarRevision) avatarSaving = false;
    }
  }

  function cancelProfileEdit() {
    profileNameInput = username;
    subscriptionDaysInput = subscriptionExpiresAt === null ? 'lifetime' : subscriptionExpired ? 'expired' : String(remainingDays);
    subscriptionDirty = false;
    profileError = '';
  }

  async function roundedAvatarPng(file: File) {
    const source = await fileToDataUrl(file);
    const image = await loadImage(source);
    const size = 256;
    const canvas = document.createElement('canvas');
    canvas.width = size;
    canvas.height = size;
    const context = canvas.getContext('2d');
    if (!context) {
      throw new Error('Could not prepare profile image.');
    }

    const edge = Math.min(image.naturalWidth, image.naturalHeight);
    const sx = (image.naturalWidth - edge) / 2;
    const sy = (image.naturalHeight - edge) / 2;
    context.clearRect(0, 0, size, size);
    context.save();
    context.beginPath();
    context.arc(size / 2, size / 2, size / 2, 0, Math.PI * 2);
    context.clip();
    context.drawImage(image, sx, sy, edge, edge, 0, 0, size, size);
    context.restore();

    const dataUrl = canvas.toDataURL('image/png');
    const blob = await new Promise<Blob>((resolve, reject) => {
      canvas.toBlob((value) => value ? resolve(value) : reject(new Error('Could not encode profile image.')), 'image/png');
    });
    const bytes = new Uint8Array(await blob.arrayBuffer());
    return { bytes, dataUrl };
  }

  function loadImage(src: string) {
    return new Promise<HTMLImageElement>((resolve, reject) => {
      const image = new Image();
      image.onload = () => resolve(image);
      image.onerror = () => reject(new Error('Could not load profile image.'));
      image.src = src;
    });
  }

  function fileToDataUrl(file: File) {
    return new Promise<string>((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => resolve(String(reader.result ?? ''));
      reader.onerror = () => reject(reader.error);
      reader.readAsDataURL(file);
    });
  }

  let preferencesQueue: Promise<void> = Promise.resolve();
  let saveRevision = 0;
  let savedDays = 0;
  let pendingPreferences: { username: string; days: number | null; subscriptionRevision: number } | undefined;

  async function persistPreferences() {
    if (settingsPending) return;
    const nextUsername = profileNameInput.trim();
    const submittedDaysInput = subscriptionDaysInput;
    const subscriptionRevision = subscriptionEditRevision;
    let saveDays: number | null;
    try {
      if (!nextUsername) throw new Error('Enter a profile name.');
      saveDays = subscriptionDirty ? parseSubscriptionDays(submittedDaysInput) : null;
    } catch (error) {
      profileError = errorMessage(error);
      return;
    }
    if (pendingPreferences?.username === nextUsername && pendingPreferences.days === saveDays
      && pendingPreferences.subscriptionRevision === subscriptionRevision) return;
    if (!pendingPreferences && nextUsername === username && saveDays === null) return;
    const revision = ++saveRevision;
    pendingPreferences = { username: nextUsername, days: saveDays, subscriptionRevision };
    profileSaving = true;
    profileError = '';
    const save = async () => {
      try {
        const daysToApply = subscriptionRevision > savedSubscriptionRevision ? saveDays : null;
        if (usesLauncherBackend()) {
          const settings = await invoke<LauncherSettings>('save_launcher_preferences', {
            username: nextUsername, days: daysToApply, avatarBytes: null
          });
          username = settings.username;
          savedDays = settings.subscription_days;
          subscriptionExpiresAt = settings.subscription_expires_at;
          if (revision === saveRevision) profileError = settings.profile_sync_error ? 'Saved. CS2 sync: ' + settings.profile_sync_error : '';
        } else {
          username = nextUsername;
          if (daysToApply !== null) subscriptionExpiresAt = daysToApply === 0 ? null : Math.floor(Date.now() / 1000) + daysToApply * 86400;
          savedDays = remainingSubscriptionDays(subscriptionExpiresAt, Math.floor(Date.now() / 1000));
        }
        if (daysToApply !== null) savedSubscriptionRevision = subscriptionRevision;
        if (revision === saveRevision) {
          currentTimestamp = Math.floor(Date.now() / 1000);
          // Preserve edits made while the request was in flight.
          if (profileNameInput.trim() === nextUsername) profileNameInput = username;
          if (!subscriptionDirty || savedSubscriptionRevision === subscriptionEditRevision) {
            subscriptionDays = savedDays;
            subscriptionDaysInput = subscriptionExpiresAt === null ? 'lifetime' : savedDays === 0 ? 'expired' : String(savedDays);
            subscriptionDirty = false;
            subscriptionExpiry = subscriptionExpiresAt === null ? 'lifetime' : savedDays === 0 ? 'expired' : String(savedDays) + ' days';
          }
        }
      } catch (error) {
        if (revision === saveRevision) profileError = errorMessage(error);
      } finally {
        if (revision === saveRevision) {
          pendingPreferences = undefined;
          profileSaving = false;
        }
      }
    };
    preferencesQueue = preferencesQueue.then(save, save);
    await preferencesQueue;
  }

  async function saveProfileName() { await persistPreferences(); }

  function handleProfileNameKeydown(event: KeyboardEvent) {
    if (event.isComposing) return;
    if (event.key === 'Enter') {
      event.preventDefault();
      void saveProfileName();
      return;
    }

    if (event.key === 'Escape') {
      event.preventDefault();
      profileNameInput = username;
      profileError = '';
    }
  }

  function handleSubscriptionDaysInput(event: Event) {
    subscriptionEditRevision += 1;
    subscriptionDaysInput = (event.target as HTMLInputElement).value;
    subscriptionDirty = true;
    try {
      subscriptionDays = parseSubscriptionDays(subscriptionDaysInput);
      subscriptionExpiry = subscriptionDays === 0 ? 'lifetime' : String(subscriptionDays) + ' days';
      profileError = '';
    } catch (error) {
      profileError = errorMessage(error);
    }
  }

  async function saveSubscriptionDays() { await persistPreferences(); }

  function handleSubscriptionDaysKeydown(event: KeyboardEvent) {
    if (event.isComposing) return;
    if (event.key === 'Enter') {
      event.preventDefault();
      void saveSubscriptionDays();
    } else if (event.key === 'Escape') {
      event.preventDefault();
      subscriptionDaysInput = subscriptionExpiresAt === null ? 'lifetime' : subscriptionExpired ? 'expired' : String(remainingDays);
      subscriptionDirty = false;
      profileError = '';
    }
  }

  async function launch(appid: number = 730) {
    if (interfacePreview || settingsPending) return;
    if (channel.games[game].outdated) return;
    if (!selectedVersion && !customRelease) return;
    if (launchPending || view !== 'details') return;
    notice = null;
    const revision = ++launchRevision;
    closeMenus();
    launchPending = true;
    progress = 0;
    const targetGame = game;
    const versionToLaunch = selectedVersion;
    const configIdToLaunch = selectedConfigId;

    await Promise.all([avatarWork, preferencesQueue, new Promise((resolve) => window.setTimeout(resolve, motionTime(230)))]);
    if (revision !== launchRevision || !launchPending) return;

    if (hasTauriRuntime()) {
      try {
        const running = await invoke<boolean>(targetGame === 'cs2' ? 'is_cs2_running' : 'is_csgo_running');
        if (targetGame === 'cs2') installedStatus.cs2_running = running;
        else installedStatus.csgo_running = running;
      } catch {}
    }
    if (revision !== launchRevision || !launchPending) return;

    if (closeTimer) {
      window.clearTimeout(closeTimer);
      closeTimer = undefined;
    }

    view = 'launching';
    void startLaunchProgress(targetGame, versionToLaunch, configIdToLaunch, appid);
  }

  async function startLaunchProgress(targetGame: Game, versionToLaunch: string, configIdToLaunch: number | null, appid: number | null) {
    try {
      if (!hasTauriRuntime()) throw new Error('Launch is available in the desktop app.');
      await withProgress(() => invoke('download_and_launch_version', {
        tag: versionToLaunch, configId: configIdToLaunch, appid, game: targetGame
      }), (value) => { progress = value; });
      const nowSec = Math.floor(Date.now() / 1000);
      if (targetGame === 'cs2') lastLaunchCs2 = nowSec;
      else lastLaunchCsgo = nowSec;
      closeTimer = window.setTimeout(() => {
        void appWindow?.close().catch((error) => console.warn('Failed to close window', error));
      }, 1000);
    } catch (error) {
      console.warn('Failed to launch selected version', error);
      notice = { title: 'Cannot load', message: friendlyFailure(errorMessage(error)) };
      view = 'details';
      progress = 0;
      if (hasTauriRuntime()) {
        try { await invoke('kill_background_processes'); }
        catch (cleanupError) { console.warn('Failed to clean up background processes', cleanupError); }
      }
    } finally {
      launchPending = false;
    }
  }

  function closeBranchFromBackdrop() {
    closeMenus();
  }

  function closeMenus() {
    if (profileOpen) {
      void persistPreferences();
    }
    branchOpen = false;
    versionOpen = false;
    clientMenuOpen = false;
    configOpen = false;
    profileOpen = false;
  }

  function formatGitDate(value: string | undefined) {
    if (!value) {
      return 'Unknown';
    }

    const date = new Date(/^\d+$/.test(value) ? Number(value) * 1000 : value);
    if (Number.isNaN(date.getTime())) {
      return value;
    }

    const day = date.getDate().toString().padStart(2, '0');
    const month = (date.getMonth() + 1).toString().padStart(2, '0');
    const year = date.getFullYear();
    const hour = date.getHours().toString().padStart(2, '0');
    const minute = date.getMinutes().toString().padStart(2, '0');

    return `${day}.${month}.${year} ${hour}:${minute}`;
  }

  function formatLastLaunch(timestamp: number | null | undefined, _ticker: number = currentTimestamp): string {
    if (!timestamp || timestamp <= 0) {
      return 'Never';
    }
    const diff = Math.max(0, _ticker - timestamp);

    if (diff < 60) {
      return 'Just now';
    }
    if (diff < 3600) {
      const m = Math.floor(diff / 60);
      return `${m} m ago`;
    }
    if (diff < 86400) {
      const h = Math.floor(diff / 3600);
      return `${h} h ago`;
    }
    if (diff < 86400 * 30) {
      const d = Math.floor(diff / 86400);
      return `${d} d ago`;
    }
    const mo = Math.floor(diff / (86400 * 30));
    return `${mo} mo ago`;
  }

  function parseChangelog(value: string | undefined) {
    const trimmed = value?.trim();

    if (!trimmed) {
      return ['No changelog provided.'];
    }

    return trimmed
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter(Boolean)
      .map((line) => line.replace(/^[-*]\s*/, '- '));
  }

  function changelogParts(line: string): { text: string; href?: string }[] {
    const parts: { text: string; href?: string }[] = [];
    let offset = 0;
    for (const match of line.matchAll(/\[([^\]]+)\]\((https?:\/\/[^)\s]+)\)/g)) {
      parts.push({ text: line.slice(offset, match.index) }, { text: match[1], href: match[2] });
      offset = match.index + match[0].length;
    }
    parts.push({ text: line.slice(offset) });
    return parts;
  }

  function dragWindow(event: MouseEvent) {
    if (event.buttons !== 1) {
      return;
    }

    const target = event.target as HTMLElement;
    const scrollArea = target.closest('.changelog');

    if (scrollArea) {
      const bounds = scrollArea.getBoundingClientRect();
      const scrollbarWidth = 10;

      if (event.clientX >= bounds.right - scrollbarWidth) {
        return;
      }
    }

    if (!target.closest('.shell')) {
      return;
    }

    if (isInteractiveElement(target)) {
      return;
    }

    event.preventDefault();
    void appWindow?.startDragging().catch(() => undefined);
  }

  function isInteractiveElement(element: HTMLElement) {
    const interactive = element.closest(
      'button, a, input, textarea, select, option, [role="button"], [role="link"], [tabindex], [contenteditable="true"], [data-no-drag]'
    );

    if (interactive) {
      return true;
    }

    return getComputedStyle(element).cursor === 'pointer';
  }
</script>

{#snippet IconChevron()}
  <svg viewBox="0 0 24 24" aria-hidden="true">
    <path d="M7 10l5 5 5-5" />
  </svg>
{/snippet}

{#snippet IconPlay()}
  <svg viewBox="0 0 24 24" aria-hidden="true">
    <path d="M8 5v14l11-7z" />
  </svg>
{/snippet}

{#snippet IconBranch()}
  <svg viewBox="0 0 24 24" aria-hidden="true">
    <circle cx="7" cy="6" r="2" />
    <circle cx="17" cy="6" r="2" />
    <circle cx="7" cy="18" r="2" />
    <path d="M7 8v8M9 6h4a4 4 0 0 1 4 4v0" />
  </svg>
{/snippet}

{#snippet IconClose()}
  <svg viewBox="0 0 24 24" aria-hidden="true">
    <path d="M7 7l10 10M17 7L7 17" />
  </svg>
{/snippet}

{#snippet IconWarning()}
  <svg viewBox="0 0 24 24" aria-hidden="true"><path d="m12 3 10 18H2L12 3Z" /><path d="M12 9v5m0 3h.01" /></svg>
{/snippet}



<svelte:head>
  <title>{interfacePreview ? 'Loader interface preview' : 'Neverlose Launcher'}</title>
</svelte:head>

{#if branchOpen || versionOpen || clientMenuOpen || configOpen || profileOpen}
  <button class="click-away" aria-label="Close menu" onclick={closeBranchFromBackdrop}></button>
{/if}

<main
  class:boot={view === 'boot'}
  class:expanded={view !== 'boot'}
  class="shell"
  data-tauri-drag-region
  style={themeVariables}
  data-theme={launcherTheme}
>
  {#if view === 'boot'}
    <section class="boot-view" data-tauri-drag-region aria-label="Loading">
      <div class="boot-spinner">
        <svg viewBox="0 0 48 48" aria-hidden="true">
          <circle cx="24" cy="24" r="17"></circle>
        </svg>
      </div>
    </section>
  {:else}
    <section class="launcher-view" data-tauri-drag-region aria-label="Launcher">
      <div class="logo" data-tauri-drag-region>NL</div>

      <nav class="side-nav" aria-label="Navigation">
        <button disabled class="nav-disabled">Website</button>
        <button disabled class="nav-disabled">Support</button>
        <button disabled class="nav-disabled">Market</button>
      </nav>

      <button class:active={profileOpen} class="profile profile-trigger" data-no-drag onclick={openProfile}>
        <span class="avatar">
          {#if avatarDataUrl}
            <img src={avatarDataUrl} alt="" draggable="false" />
          {/if}
        </span>
        <span>{username}</span>
      </button>

      <button
        class="background-dim"
        class:visible={profileOpen || detailsVisible}
        class:details-backdrop={detailsVisible || view === 'closingDetails'}
        class:closing={view === 'closingDetails'}
        aria-label={profileOpen ? 'Close profile settings' : 'Close subscription details'}
        disabled={!profileOpen && view !== 'details'}
        onclick={dismissPanel}
      ></button>

      <section
        class="profile-popout"
        class:visible={profileOpen}
        inert={!profileOpen}
        data-no-drag
        aria-label="Profile settings"
      >
        <button aria-label="Close profile settings" class="detail-close profile-close" onclick={closeMenus}>
          {@render IconClose()}
        </button>

        <div class="profile-content">
          <button class="avatar profile-popout-avatar" aria-label="Change profile image" aria-busy={avatarSaving} disabled={settingsPending || avatarSaving} onclick={chooseAvatar}>
            {#if avatarDataUrl}
              <img src={avatarDataUrl} alt="" draggable="false" />
            {/if}
            <span>{avatarSaving ? 'Saving…' : 'Change'}</span>
          </button>
          <input
            bind:this={avatarInput}
            class="avatar-file"
            type="file"
            accept="image/png,image/jpeg,image/gif,image/webp"
            onchange={handleAvatarChange}
          />

          <div class="profile-name-card">
            <input
              bind:value={profileNameInput}
              maxlength="32"
              spellcheck="false"
              aria-label="Profile name"
              disabled={settingsPending}
              onblur={saveProfileName}
              onkeydown={handleProfileNameKeydown}
            />
          </div>

          <div class="subscription-days">
            <span>Subscription days</span>
            <div class="days-pill-wrapper">
              <input
                class="days-pill-input"
                type="text"
                bind:value={subscriptionDaysInput}
                spellcheck="false"
                aria-label="Subscription days"
                disabled={settingsPending}
                oninput={handleSubscriptionDaysInput}
                onblur={saveSubscriptionDays}
                onkeydown={handleSubscriptionDaysKeydown}
              />
            </div>
          </div>

          <div class="theme-setting">
            <span id="launcher-theme-label">Launcher theme</span>
            <div class="theme-options" role="group" aria-labelledby="launcher-theme-label">
              {#each launcherThemes as choice}
                <button type="button" class:selected={launcherTheme === choice.name}
                  aria-pressed={launcherTheme === choice.name}
                  onclick={() => selectLauncherTheme(choice.name)}>
                  <span class="theme-swatch" style={'background: ' + choice.swatch}></span>
                  {choice.label}
                </button>
              {/each}
            </div>
          </div>

          <div class="profile-save-status" role="status" aria-live="polite">
            {settingsPending ? 'Loading settings…' : avatarSaving ? 'Saving photo…' : profileSaving || themeSaving ? 'Saving changes…' : 'Changes save automatically'}
          </div>
          {#if avatarError || profileError || themeError}
            <p class="profile-error" role="alert">{avatarError || profileError || themeError}</p>
          {/if}
        </div>
      </section>

      <div class="window-controls" data-no-drag>
        <button aria-label="Minimize" class="minimize" data-no-drag onclick={minimizeWindow}><span></span></button>
        <button aria-label="Close" class="close" data-no-drag onclick={closeWindow}>{@render IconClose()}</button>
      </div>

      <section class="subscriptions" data-tauri-drag-region aria-label="Subscriptions">
        <h1 data-tauri-drag-region>Subscriptions</h1>
        <p data-tauri-drag-region role="status">
          {#if interfacePreview}Interface preview
          {:else if updatesPending}Checking for updates…
          {:else if updateFailed}Could not refresh updates <button type="button" onclick={() => { void refreshUpdates(); void detectInstalledGames(); }}>Retry</button>
          {:else}Available subscriptions{/if}
        </p>

        <button
          class="subscription-card"
          class:active={canOpenGame(isCs2InstalledOrRunning, channel.games.cs2)}
          class:disabled={!canOpenGame(isCs2InstalledOrRunning, channel.games.cs2)}
          class:outdated={channel.games.cs2.outdated}
          disabled={!canOpenGame(isCs2InstalledOrRunning, channel.games.cs2)}
          onclick={() => openGameDetails('cs2')}
        >
          <span>
            <strong>Counter-Strike 2</strong>
            {#if channel.games.cs2.outdated}
              <em class="outdated-label">{@render IconWarning()} OUTDATED</em>
            {:else if isCs2InstalledOrRunning}
              <em>{subscriptionCardText}</em>
            {:else}
              <em class="not-installed-label">⚠️ Not Installed</em>
            {/if}
          </span>
          <span class="game-icon" aria-hidden="true"><img src="/cs2.png" alt="" draggable="false" /></span>
        </button>

        <button
          class="subscription-card"
          class:active={canOpenGame(isCsgoInstalledOrRunning, channel.games.csgo)}
          class:disabled={!canOpenGame(isCsgoInstalledOrRunning, channel.games.csgo)}
          class:outdated={channel.games.csgo.outdated}
          disabled={!canOpenGame(isCsgoInstalledOrRunning, channel.games.csgo)}
          onclick={() => openGameDetails('csgo')}
        >
          <span>
            <strong>Counter-Strike: Global Offensive</strong>
            {#if channel.games.csgo.outdated}
              <em class="outdated-label">{@render IconWarning()} OUTDATED</em>
            {:else if isCsgoInstalledOrRunning}
              <em>{subscriptionCardText}</em>
            {:else}
              <em class="not-installed-label">⚠️ Not Installed</em>
            {/if}
          </span>
          <span class="game-icon" aria-hidden="true"><img src="/csgo.png" alt="" draggable="false" /></span>
        </button>

      </section>

      {#if detailsVisible || view === 'closingDetails'}
        <section
          class:closing={view === 'closingDetails'}
          class:fading={launchPending || view === 'launching'}
          class:launching={view === 'launching'}
          class="details"
          style:--details-out={DETAILS_OUT_MS + 'ms'}
          data-tauri-drag-region
          aria-label="Subscription details"
        >
          <div class="detail-content" inert={view !== 'details' || launchPending}>
            <header>
              <span class="game-icon large" aria-hidden="true"><img src={game === 'cs2' ? '/cs2.png' : '/csgo.png'} alt="" draggable="false" /></span>
              <h2>{game === 'cs2' ? 'Counter-Strike 2' : 'Counter-Strike: Global Offensive'}</h2>
              <button aria-label="Close details" class="detail-close" onclick={closeDetails}>{@render IconClose()}</button>
            </header>

             <div class="detail-body">
                <div class="metadata">
                  {#if game === 'cs2'}
                    <p><span class="label">Branch:</span> <span class="value">Release</span></p>
                  {:else}
                    <div class="metadata-row">
                      <span class="label">Software:</span>
                      <div class="metadata-dropdown-wrap">
                        <button
                          type="button"
                          class="metadata-trigger version-trigger"
                          class:active={versionOpen}
                          onclick={toggleVersion}
                        >
                          <span>{selectedVersion === 'v2' ? 'Gamesense' : 'Neverlose'}</span>
                        </button>
                        {#if versionOpen}
                          <div class="metadata-menu">
                            {#each CSGO_RELEASES as ver}
                              <button
                                type="button"
                                class:selected={ver.tag === selectedVersion}
                                onclick={() => selectVersion(ver.tag)}
                              >
                                {ver.name}
                              </button>
                            {/each}
                          </div>
                        {/if}
                      </div>
                    </div>
                    <p>
                      <span class="label">Branch:</span>
                      <span class="value">{selectedVersion === 'v1' ? 'Release' : 'Beta'}</span>
                    </p>
                  {/if}
                  <p><span class="label">Updated:</span> <span class="value">{updatesPending ? 'Checking…' : updatedAtLabel}</span></p>
                  <p><span class="label">License until:</span> <span class="value">{subscriptionExpired ? 'Expired' : subscriptionExpiresAt === null ? 'Lifetime' : `in ${remainingDays} ${remainingDays === 1 ? 'day' : 'days'}`}</span></p>
                  {#if game === 'cs2'}
                    <p><span class="label">Last launch:</span> <span class="value">{formatLastLaunch(lastLaunchCs2)}</span></p>
                  {:else}
                    <p><span class="label">Last launch:</span> <span class="value">{formatLastLaunch(lastLaunchCsgo)}</span></p>
                  {/if}
                </div>

                <div class="changelog">
                  {#if interfacePreview}
                    <p class="date">Release information</p>
                    <p>Release checks are disabled in this preview.</p>
                  {:else}
                    <p class="date">
                      Changelogs
                      <span>{selectedVersionLabel}</span>
                    </p>
                    <p>
                      {#each changelogEntries as entry}
                        {#each changelogParts(entry) as part}
                          {#if part.href}
                            <a href={part.href} target="_blank" rel="noopener noreferrer">{part.text}</a>
                          {:else}
                            {part.text}
                          {/if}
                        {/each}<br />
                      {/each}
                    </p>
                  {/if}
                </div>
            </div>

            <footer>
              <div class="footer-links">
                <a href={API_DOCS_URLS[game]} target="_blank" rel="noopener noreferrer" onclick={(event) => { event.preventDefault(); void openExternal(API_DOCS_URLS[game]); }}>API documentation</a>
              </div>

              <div class="actions">
                <button disabled={interfacePreview || settingsPending || launchPending || (!selectedVersion && !customRelease) || remoteRelease.outdated} class="load standalone" onclick={() => launch(game === 'csgo' ? csgoTargetAppId : 730)}>
                  <span class="play-icon">{@render IconPlay()}</span>
                  Load
                </button>
              </div>
            </footer>
          </div>

          <div class="launch-content" aria-hidden={view !== 'launching'}>
            <span class="game-icon launch" aria-hidden="true"><img src={game === 'cs2' ? '/cs2.png' : '/csgo.png'} alt="" draggable="false" /></span>
            <p>{game === 'cs2' ? (installedStatus.cs2_running ? 'Injecting into running CS2...' : 'The game will be launched automatically') : (installedStatus.csgo_running ? 'Injecting into running CS:GO...' : 'The game will be launched automatically')}</p>
            <div class="progress"><span style={`width: ${progress}%`}></span></div>
          </div>
        </section>
      {/if}

      {#if notice}
        <div class="notice" role="status" aria-live="assertive" transition:scale={{ duration: motionTime(280), start: 0.985, easing: cubicOut }}>
          <span class="warning-symbol" aria-hidden="true">{@render IconWarning()}</span><strong>{notice.title}</strong><p>{notice.message}</p>
          <button type="button" onclick={() => notice = null}>Dismiss</button>
        </div>
      {/if}

    </section>
  {/if}
</main>

<style lang="postcss">
  @reference "../app.css";

  @font-face {
    font-family: "Museo Sans Local";
    font-style: normal;
    font-weight: 100;
    font-display: block;
    src: url("/fonts/MuseoSans-100.woff") format("woff");
  }

  @font-face {
    font-family: "Museo Sans Local";
    font-style: normal;
    font-weight: 300;
    font-display: block;
    src: url("/fonts/MuseoSans-300.woff") format("woff");
  }

  @font-face {
    font-family: "Museo Sans Local";
    font-style: normal;
    font-weight: 500;
    font-display: block;
    src: url("/fonts/MuseoSans_500.woff") format("woff");
  }

  @font-face {
    font-family: "Museo Sans Local";
    font-style: normal;
    font-weight: 700;
    font-display: block;
    src: url("/fonts/MuseoSans_700.woff") format("woff");
  }

  @font-face {
    font-family: "Museo Sans Local";
    font-style: normal;
    font-weight: 900;
    font-display: block;
    src: url("/fonts/MuseoSans_900.woff") format("woff");
  }

  @font-face {
    font-family: "Inter Variable";
    font-style: normal;
    font-weight: 100 900;
    font-display: block;
    src: url("/fonts/InterVariable.woff2") format("woff2-variations");
  }

  :global(html),
  :global(body) {
    margin: 0;
    width: 100%;
    height: 100%;
    overflow: hidden;
    background: transparent;
    font-family: "Museo Sans Local", "Inter Variable", system-ui, sans-serif;
    font-feature-settings: "liga" 1, "calt" 1;
    color: var(--nl-active-text);
    user-select: none;
    -webkit-font-smoothing: antialiased;
    -moz-osx-font-smoothing: grayscale;
  }

  :global(button), :global(input), :global(textarea), :global(select) {
    font: inherit;
    letter-spacing: inherit;
  }
  :global(input), :global(textarea) { font-variant-numeric: tabular-nums; }

  :global(:root) {
    --ease-smooth: cubic-bezier(.22, 1, .36, 1);
    --ease-soft: cubic-bezier(.25, .1, .25, 1);
    --nl-text: #b0c5d3;
    --nl-disabled-text: #8198aa;
    --nl-active-text: #f2f6fa;
    --nl-small-text: #8198aa;
    --nl-sidebar-text: #b0c5d3;
    --nl-logo: #ffffff;
    --nl-logo-back: transparent;
    --nl-sidebar-bg: #030d1a;
    --nl-main-bg: #030d1a;
    --nl-main-bg-opaque: #030d1a;
    --nl-popup-bg: #071728;
    --nl-popup-bg-opaque: #071728;
    --nl-preview-bg: #0b2235;
    --nl-border: #10283b;
    --nl-border-strong: #204158;
    --nl-frame-bg: #0b2235;
    --nl-frame-active-bg: #103149;
    --nl-text-preview: #8198aa;
    --nl-window-title-bg: #071728;
    --nl-active-window-title: #f2f6fa;
    --nl-spinner: #03a8f5;
    --nl-block-bg: #091c2e;
    --nl-block-bg-opaque: #091c2e;
    --nl-sidebar-selection: rgba(3,168,245,0.16);
    --nl-button: #007da9;
    --nl-button-active: #006e96;
    --nl-button-active-text: #ffffff;
    --nl-link: #b0c5d3;
    --nl-link-active: #03a8f5;
    --nl-selection: rgba(3,168,245,0.16);
    --nl-separator: #10283b;
    --nl-shadow: rgba(0,0,0,0.38);
    --nl-shadow-soft: rgba(0,0,0,0.38);
    --nl-button-glow: rgba(3,168,245,0.20);
    --nl-error: #ff9292;
  }

  :global(svg) {
    display: block;
    width: 1em;
    height: 1em;
    fill: none;
    stroke: currentColor;
    stroke-width: 2;
    stroke-linecap: round;
    stroke-linejoin: round;
  }

  .click-away {
    @apply fixed inset-0 z-[5] border-0 bg-transparent p-0;
  }

  .shell {
    @apply fixed left-1/2 top-1/2 z-10 h-[260px] w-[260px] overflow-hidden rounded-[10px] bg-[var(--nl-main-bg-opaque)];
    border: 0;
    outline: none;
    box-shadow: none;
    color: var(--nl-text);
    transform: translate(-50%, -50%);
    transition:
      width 430ms var(--ease-smooth),
      height 430ms var(--ease-smooth),
      opacity 180ms ease-in-out;
  }

  .shell.expanded {
    @apply h-[400px] w-[530px];
  }

  .boot-view {
    @apply absolute inset-0 grid place-items-center;
  }

  .boot-view > * {
    grid-area: 1 / 1;
  }

  .boot-spinner {
    @apply relative size-[34px] rounded-full animate-[spin_1400ms_linear_infinite];
  }

  .boot-spinner svg {
    @apply size-full text-[var(--nl-spinner)];
    filter: none;
  }

  .boot-spinner circle {
    @apply fill-none stroke-current;
    stroke-width: 4;
    stroke-linecap: round;
    stroke-dasharray: 1 107;
    stroke-dashoffset: 0;
    transform-origin: 50% 50%;
    animation: spinner-arc 1400ms ease-in-out infinite;
  }

  .launcher-view {
    @apply absolute inset-0;
    --profile-fade: 220ms;
    --details-fade-in: 260ms;
    --details-fade-out: 210ms;
    --panel-fade-ease: cubic-bezier(.25, .72, .35, 1);
    opacity: 1;
    animation: fade-in 280ms 170ms ease-in-out both;
  }

  .logo {
    @apply absolute left-[22px] top-[22px] text-[38px] font-black leading-none text-[var(--nl-logo)];
    font-family: "Museo Sans Local", "Museo Sans Cyrl", "Museo Sans Cyrillic", "Museo Sans", "Inter Variable", Inter, sans-serif;
    text-shadow: none;
  }

  .side-nav {
    @apply absolute left-[18px] top-[105px] grid gap-4;
  }

  .side-nav button,
  .footer-links a {
    @apply border-0 bg-transparent p-0 text-left text-[13px] font-light transition-colors duration-[130ms] ease-in-out;
  }

  .side-nav button {
    @apply text-[var(--nl-text)];
  }

  .side-nav button.nav-disabled,
  .side-nav button:disabled {
    color: var(--nl-disabled-text) !important;
    cursor: default !important;
    pointer-events: none !important;
  }

  .footer-links a {
    @apply text-[var(--nl-text)];
    text-decoration: none;
  }

  .side-nav button:hover,
  .footer-links a:hover {
    color: color-mix(in srgb, var(--nl-text), var(--nl-active-text) 50%);
  }

  .profile {
    @apply absolute bottom-4 left-5 flex w-[180px] items-center gap-2.5 border-0 bg-transparent p-0 text-left transition-opacity duration-[130ms] ease-in-out cursor-pointer outline-none;
  }

  .profile:focus,
  .profile:focus-visible {
    outline: none !important;
  }

  .profile:hover,
  .profile.active {
    @apply opacity-[0.82];
  }

  .profile > span:last-child {
    @apply text-[13.5px] font-medium text-[var(--nl-active-text)] overflow-hidden text-ellipsis whitespace-nowrap pr-2.5;
  }

  .avatar {
    @apply relative block size-10 flex-none overflow-hidden rounded-full;
    background:
      radial-gradient(circle at 50% 36%, rgba(255, 255, 255, 0.82) 0 10%, transparent 11%),
      radial-gradient(circle at 38% 50%, #efe1d6 0 13%, transparent 14%),
      radial-gradient(circle at 58% 52%, #f3d7c9 0 12%, transparent 13%),
      radial-gradient(circle at 50% 70%, #1d1d25 0 25%, transparent 26%),
      linear-gradient(135deg, #c9cbd2, #4b4d57);
    box-shadow: inset 0 0 0 1px var(--nl-border-strong);
    @apply opacity-90;
  }

  .avatar img {
    @apply block size-full object-cover;
  }

  .profile-popout {
    @apply absolute left-1/2 top-1/2 z-10 h-[340px] w-[460px] overflow-hidden rounded-[10px] border border-[var(--nl-border)];
    background: var(--nl-popup-bg-opaque);
    box-shadow: none;
    visibility: hidden;
    opacity: 0;
    transform: translate(-50%, -50%) scale(0.985);
    transition:
      opacity var(--profile-fade) var(--panel-fade-ease),
      transform var(--profile-fade) var(--ease-smooth),
      visibility 0s var(--profile-fade);
  }

  .profile-popout.visible {
    visibility: visible;
    opacity: 1;
    transform: translate(-50%, -50%) scale(1);
    transition-delay: 0s;
  }

  .profile-close {
    @apply right-[15px] top-[18px];
  }

  .profile-content {
    @apply absolute right-5 bottom-[17px] left-5 top-[42px];
  }

  .profile-popout-avatar {
    @apply mx-auto size-[84px] border-0 p-0 opacity-100;
    box-shadow: inset 0 0 0 1px var(--nl-border);
  }

  .profile-popout-avatar::before {
    content: "";
    @apply absolute inset-0 z-[1] rounded-full bg-black/0 transition-colors duration-150 ease-in-out;
  }

  .profile-popout-avatar span {
    @apply absolute inset-x-0 bottom-0 z-[2] translate-y-full bg-black/[0.72] pt-[5px] pb-[7px] text-center text-[10px] font-medium leading-none text-white transition-transform duration-[170ms] ease-in-out;
  }

  .profile-popout-avatar:hover::before {
    @apply bg-black/[0.28];
  }

  .profile-popout-avatar:hover span {
    @apply translate-y-0;
  }

  .avatar-file {
    @apply hidden;
  }

  .profile-name-card {
    @apply mt-2.5 grid h-[32px] place-items-center;
  }

  .profile-name-card input {
    @apply h-[32px] w-[178px] box-border rounded-[5px] border border-transparent bg-transparent px-2.5 py-0 text-center text-[15px] font-medium text-[var(--nl-active-text)] outline-0 transition-[background,border-color] duration-[130ms] ease-in-out;
    line-height: 30px;
  }

  .profile-name-card input:hover,
  .profile-name-card input:focus {
    background: var(--nl-frame-bg);
    border-color: var(--nl-border-strong);
  }

  .subscription-days {
    @apply mt-3 flex items-center justify-center gap-3 text-[13px] font-normal;
    color: var(--nl-small-text);
  }

  .days-pill-wrapper {
    @apply inline-flex items-center justify-center;
  }

  .days-pill-input {
    @apply h-[26px] w-[90px] box-border rounded-[5px] border border-[var(--nl-border)] bg-[var(--nl-frame-bg)] px-2 py-0 text-center text-[13px] font-normal text-[var(--nl-text)] outline-none transition-[border-color,background-color,color] duration-[220ms];
    line-height: 24px;
  }

  .days-pill-input:hover,
  .days-pill-input:focus {
    background: var(--nl-frame-active-bg);
    border-color: var(--nl-border-strong);
    color: var(--nl-active-text);
  }

  .theme-setting {
    margin-top: 14px;
    display: grid;
    justify-items: center;
    gap: 8px;
    color: var(--nl-text);
    font-size: 12px;
  }

  .theme-options {
    display: flex;
    gap: 3px;
    padding: 3px;
    border: 1px solid var(--nl-border);
    border-radius: 8px;
    background: var(--nl-frame-bg);
  }

  .theme-options button {
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 7px;
    min-width: 72px;
    height: 28px;
    padding: 0 10px;
    border: 0;
    border-radius: 5px;
    color: var(--nl-text);
    background: transparent;
    font-size: 12px;
    font-weight: 500;
    cursor: pointer;
    transition: background 200ms ease, color 200ms ease;
  }

  .theme-options button:hover { background: var(--nl-frame-active-bg); }
  .theme-options button.selected { color: var(--nl-button-active-text); background: var(--nl-button); }
  .theme-options button:focus-visible { outline: 2px solid var(--nl-link-active); outline-offset: 2px; }
  .theme-swatch { width: 9px; height: 9px; border: 1px solid var(--nl-border-strong); border-radius: 50%; }
  .profile-save-status { margin-top: 10px; min-height: 14px; color: var(--nl-text-preview); text-align: center; font-size: 11px; }
  .profile-popout-avatar:disabled { cursor: wait; }
  .profile-popout-avatar:disabled span { transform: translateY(0); }

  .profile-error {
    @apply mt-[7px] mb-0 max-h-[30px] overflow-y-auto text-center text-[11px] leading-[1.35] text-[var(--nl-error)];
  }

  .window-controls {
    @apply absolute right-[17px] top-[15px] z-[15] flex items-center gap-2;
  }

  .window-controls button,
  .detail-close {
    @apply grid size-6 place-items-center border-0 bg-transparent p-0 text-[var(--nl-text)] transition-[color,opacity] duration-[120ms] ease-in-out;
  }

  .minimize::before {
    content: none;
  }

  .minimize span {
    @apply block h-[1.5px] w-3 rounded-full bg-current;
  }

  .minimize:hover {
    color: var(--nl-active-text);
  }

  .close svg,
  .detail-close svg {
    width: 19px;
    height: 19px;
    stroke-width: 2.45;
    shape-rendering: geometricPrecision;
    pointer-events: none;
  }

  .close:hover,
  .detail-close:hover {
    color: var(--nl-active-text);
  }

  .subscriptions {
    @apply absolute left-44 top-4 w-[323px];
  }

  .subscriptions h1 {
    @apply m-0 translate-x-[7px] text-[19px] font-medium leading-[1.7] text-[var(--nl-active-text)];
  }

  .subscriptions > p {
    @apply mt-1.5 mb-[45px] translate-x-[7px] text-[14.5px] font-light text-[var(--nl-text)];
  }

  .subscription-card {
    @apply relative mb-[11px] block h-[73px] w-full overflow-hidden rounded-xl border border-solid p-0 text-left;
    background: var(--nl-block-bg-opaque);
    border-color: var(--nl-border);
    box-shadow: none;
    animation: card-in 360ms 260ms ease-in-out both;
    transition: none;
  }

  .subscription-card:hover {
    border-color: var(--nl-border-strong);
    box-shadow: none;
  }

  .subscription-card.disabled {
    opacity: 0.4;
    cursor: not-allowed !important;
    pointer-events: none;
    filter: grayscale(100%);
  }
  .subscription-card.outdated { opacity:1; filter:none; }
  .subscription-card em.outdated-label { display:flex; align-items:center; gap:6px; color:var(--nl-error); }
  .outdated-label svg { width:14px; height:14px; }

  .subscription-card em.not-installed-label {
    color: var(--nl-error);
    font-weight: 500;
  }

  .subscription-card.active {
    @apply cursor-pointer;
    transition: none;
  }

  .subscription-card > span:not(.game-icon) {
    @apply absolute left-3 top-2;
  }

  .subscription-card strong {
    @apply block text-[13.5px] font-medium text-[var(--nl-active-text)];
  }

  .subscription-card em {
    @apply mt-[9px] block text-[13px] font-normal not-italic text-[var(--nl-text-preview)];
  }

  .game-icon {
    @apply pointer-events-none absolute right-2.5 top-[11px] size-[22px] overflow-hidden;
    border-radius: 22%;
    box-shadow: none;
  }
  .game-icon img { display: block; width: 100%; height: 100%; object-fit: cover; }
  .game-icon img[src="/csgo.png"] { transform: scale(1.05); }

  .background-dim {
    @apply absolute inset-0 z-[8] cursor-default border-0 p-0;
    background: rgba(0, 0, 0, .52);
    opacity: 0;
    pointer-events: none;
    transition: opacity var(--profile-fade) var(--panel-fade-ease);
  }

  .background-dim.visible {
    opacity: 1;
    pointer-events: auto;
  }

  .background-dim.details-backdrop {
    transition-duration: var(--details-fade-in);
  }

  .background-dim.closing {
    transition-duration: var(--details-fade-out);
  }

  .details {
    @apply absolute left-1/2 top-1/2 z-10 h-[340px] w-[460px] overflow-hidden rounded-[10px];
    background: var(--nl-popup-bg-opaque);
    border: 1px solid var(--nl-border);
    box-shadow: none;
    opacity: 1;
    transform: translate(-50%, -50%);
    transition:
      width 520ms var(--ease-smooth),
      height 520ms var(--ease-smooth),
      border-radius 420ms var(--ease-smooth),
      background-color 360ms var(--ease-soft),
      opacity var(--details-fade-in) var(--panel-fade-ease),
      transform 320ms var(--ease-smooth);
  }

  /* These are the original entry poses. A transition can reverse while the
     panel is opening, so a quick close starts from the current pose. */
  @starting-style {
    .details { opacity: 0; transform: translate(-50%, -49%) scale(0.985); }
  }

  .details.closing {
    opacity: 0;
    transform: translate(-50%, -50%) scale(0.985);
    transition: opacity var(--details-fade-out) var(--panel-fade-ease), transform var(--details-out) var(--ease-smooth);
    pointer-events: none;
  }

  .details.launching {
    @apply h-[250px] w-[375px] rounded bg-[var(--nl-main-bg-opaque)] pointer-events-none;
  }

  .detail-content {
    @apply absolute inset-0 z-[1] opacity-100;
    transition: opacity 280ms var(--ease-soft), transform 320ms var(--ease-smooth);
    transform: translateY(0) scale(1);
  }

  .details.fading .detail-content {
    @apply opacity-0 pointer-events-none;
    transform: translateY(2px) scale(0.995);
  }

  .details header {
    @apply relative h-[70px] border-b border-[var(--nl-separator)];
  }

  .details .large {
    @apply left-[17px] top-[19px] size-[30px];
  }

  .details h2 {
    @apply absolute left-[58px] top-1/2 m-0 -translate-y-1/2 text-lg font-medium text-[var(--nl-active-text)];
  }

  .detail-close {
    @apply absolute right-[15px] top-[25px] text-lg;
  }

  .detail-body {
    @apply grid grid-cols-[197px_1fr] gap-0 px-5 pt-4 pb-0;
  }

  .metadata p,
  .changelog p {
    @apply m-0 text-[13px] font-light leading-[1.85];
  }

  .metadata p {
    @apply mb-[3px];
  }

  .metadata-row {
    @apply relative mb-[3px] flex items-center text-[13px] font-light;
    min-height: 24px;
    line-height: 1;
  }

  .metadata .label {
    @apply flex-none font-light text-[var(--nl-active-text)];
    line-height: 1;
  }

  .metadata .value {
    @apply ml-1 font-medium text-[var(--nl-link-active)];
    line-height: 1;
  }

  .metadata-dropdown-wrap {
    @apply relative inline-flex items-center;
    margin-left: 6px;
  }

  .metadata-trigger {
    @apply m-0 inline-flex items-center gap-1.5 h-[22px] max-w-[150px] rounded-[5px] bg-transparent px-[7px] py-0 text-left font-medium text-[var(--nl-link-active)];
    border: 1px solid var(--nl-border);
    box-shadow: none;
    font: inherit;
    font-size: 13px;
    font-weight: 500;
    line-height: 1;
    margin-left: 6px;
    margin-top: 0;
  }

  .metadata-dropdown-wrap .metadata-trigger {
    margin-left: 0;
  }

  .metadata-trigger:focus {
    outline: none;
  }

  .metadata-trigger:focus-visible {
    outline: 1px solid color-mix(in srgb, var(--nl-button-active), transparent 45%);
    outline-offset: 1px;
  }

  .metadata-trigger span:last-child {
    @apply overflow-hidden text-ellipsis whitespace-nowrap;
    display: inline-block;
    line-height: 1;
    transform: translateY(0.5px);
  }

  .metadata-trigger:hover {
    border-color: transparent;
    box-shadow: inset 0 0 0 1px transparent;
    background: color-mix(in srgb, var(--nl-button-active), transparent 50%);
    color: var(--nl-active-text);
  }

  .metadata-trigger.active {
    border-color: transparent;
    box-shadow: inset 0 0 0 1px transparent;
    background: var(--nl-button);
    color: var(--nl-button-active-text);
  }

  .version-trigger {
    max-width: 140px;
    padding-left: 10px;
    padding-right: 10px;
    justify-content: center;
    gap: 0;
  }

  .version-trigger span {
    transform: none !important;
  }

  .metadata-menu {
    @apply absolute left-0 top-[26px] z-[35] max-h-[116px] w-max min-w-[124px] max-w-[180px] overflow-auto rounded-[10px] py-1.5;
    border: 1px solid var(--nl-border);
    background: var(--nl-popup-bg-opaque);
    animation: menu-in 190ms ease-in-out both;
    box-shadow: none;
    scrollbar-width: thin;
    scrollbar-color: color-mix(in srgb, var(--nl-active-text), transparent 78%) transparent;
    transform-origin: left top;
    will-change: opacity, transform;
  }

  .metadata-menu button {
    @apply relative isolate mx-0 flex items-center h-[26px] w-full overflow-hidden text-ellipsis whitespace-nowrap rounded-none border-0 bg-transparent px-[11px] py-0 text-left text-[13px] font-light text-[var(--nl-text-preview)];
    transition: background 130ms ease-in-out, color 130ms ease-in-out, text-shadow 130ms ease-in-out;
    line-height: 1;
  }

  .metadata-menu button::before {
    @apply pointer-events-none absolute inset-y-0 left-2 right-2 z-[-1] rounded-[5px] opacity-0;
    content: "";
    background: var(--nl-selection);
    transition: opacity 130ms ease-in-out;
  }

  .metadata-menu button:hover {
    color: color-mix(in srgb, var(--nl-active-text), var(--nl-text-preview) 50%);
    background: transparent;
    text-shadow: none;
  }

  .metadata-menu button:hover::before {
    @apply opacity-50;
  }

  .metadata-menu button:active {
    color: var(--nl-active-text);
  }

  .metadata-menu .selected,
  .metadata-menu .selected:hover {
    color: var(--nl-active-text);
    text-shadow: none;
  }

  .metadata-menu button:active::before,
  .metadata-menu .selected:active::before {
    @apply opacity-100;
  }

  .metadata-menu button:disabled {
    @apply pointer-events-none text-[var(--nl-text-preview)] opacity-[0.58];
  }

  .changelog {
    @apply max-h-[154px] overflow-x-hidden overflow-y-auto break-words pr-2 text-[var(--nl-text)];
    mask-image: linear-gradient(to bottom, #000 0%, #000 calc(100% - 22px), transparent 100%);
    -webkit-mask-image: linear-gradient(to bottom, #000 0%, #000 calc(100% - 22px), transparent 100%);
    scrollbar-width: thin;
    scrollbar-color: color-mix(in srgb, var(--nl-active-text), transparent 75%) transparent;
  }

  .changelog :global(a),
  .changelog :global(a:visited),
  .changelog :global(a:active),
  .changelog :global(a:focus) {
    color: var(--nl-link);
    cursor: default !important;
    text-decoration: none;
    outline: none;
    transition: color 130ms ease-in-out, text-shadow 130ms ease-in-out;
  }

  .changelog :global(a:hover),
  .changelog :global(a:visited:hover),
  .changelog :global(a:active:hover),
  .changelog :global(a:focus:hover) {
    color: var(--nl-link-active);
    cursor: default !important;
    text-shadow: none;
  }

  .changelog::-webkit-scrollbar {
    width: 4px;
  }

  .changelog::-webkit-scrollbar-track {
    background: transparent;
  }

  .changelog::-webkit-scrollbar-thumb {
    border-radius: 999px;
    background: color-mix(in srgb, var(--nl-active-text), transparent 78%);
  }

  .changelog .date {
    color: var(--nl-active-text);
    margin-bottom: 15px;
    font-weight: 300;
  }

  .changelog .date span {
    margin-left: 4px;
  }

  .changelog p:not(.date) {
    color: var(--nl-text);
    margin-bottom: 20px;
  }

  .details footer {
    @apply absolute right-[17px] bottom-[15px] left-[17px] flex h-7 items-center justify-between;
  }

  .footer-links {
    display: flex;
    gap: 15px;
  }

  .actions {
    position: relative;
    display: flex;
    justify-content: flex-end;
    align-items: center;
  }

  .load {
    @apply w-[102px] inline-flex h-7 items-center justify-center rounded-md border-0 text-[13px] font-medium text-[var(--nl-button-active-text)] bg-[var(--nl-button)] transition-[background,opacity] duration-[200ms] ease-in-out;
    box-shadow: none;
  }

  .load:hover {
    background: var(--nl-button-active);
    box-shadow: 0 0 12px var(--nl-button-glow);
  }

  .load:disabled {
    @apply pointer-events-none opacity-[0.55];
  }

  .load.standalone {
    width: 102px;
  }

  .load .play-icon {
    @apply mr-3 ml-[-4px] inline-flex text-[var(--nl-button-active-text)];
  }

  .load svg {
    @apply h-5 w-[18px] fill-none;
    stroke-width: 1.5;
    stroke-linecap: round;
    stroke-linejoin: round;
  }

  .launch-content {
    --launch-content-width: 249px;
    @apply pointer-events-none absolute inset-0 z-[2] grid place-items-center content-center opacity-0;
    transform: scale(0.985);
    transition:
      opacity 180ms var(--ease-soft),
      transform 280ms var(--ease-smooth);
  }

  .details.launching .launch-content {
    opacity: 1;
    transform: scale(1);
    transition: opacity 260ms 260ms var(--ease-soft), transform 420ms 220ms var(--ease-smooth);
  }

  .game-icon.launch {
    @apply static size-[46px];
  }
  .details.launching .game-icon.launch {
    animation: launch-icon-pulse 2s var(--ease-smooth) infinite;
    transform-origin: center;
  }

  .launch-content p {
    @apply mt-[30px] mb-4 w-[var(--launch-content-width)] justify-self-center text-center text-[13px] text-[var(--nl-text)] whitespace-nowrap;
  }

  .progress {
    @apply h-1 w-[var(--launch-content-width)] overflow-hidden rounded-full bg-[var(--nl-frame-bg)];
  }

  .progress span {
    @apply block h-full rounded-[inherit] bg-[var(--nl-button)];
    transition: width 120ms linear;
  }

  @keyframes fill {
    from { transform: scaleX(0); }
    to { transform: scaleX(1); }
  }

  @keyframes spin {
    to { transform: rotate(1turn); }
  }

  @keyframes spinner-arc {
    0% {
      stroke-dasharray: 1 107;
      stroke-dashoffset: 0;
    }
    50% {
      stroke-dasharray: 78 107;
      stroke-dashoffset: -18;
    }
    100% {
      stroke-dasharray: 1 107;
      stroke-dashoffset: -106;
    }
  }

  @keyframes fade-in {
    from { opacity: 0; }
    to { opacity: 1; }
  }

  @keyframes launch-icon-pulse {
    0%, 100% {
      opacity: 0.68;
      filter: brightness(0.72) saturate(0.9) drop-shadow(0 0 4px rgba(240, 139, 11, 0.08));
      transform: scale(0.88);
    }
    50% {
      opacity: 1;
      filter: brightness(1.12) saturate(1.08) drop-shadow(0 0 18px rgba(240, 139, 11, 0.34));
      transform: scale(1.08);
    }
  }

  @keyframes menu-in {
    from {
      opacity: 0;
    }

    to {
      opacity: 1;
    }
  }

  @keyframes card-in {
    from {
      opacity: 0;
      transform: translateY(4px);
    }
    to {
      opacity: 1;
      transform: translateY(0);
    }
  }

  .notice strong { color:var(--nl-active-text); font-size:15px; font-weight:500; }
  .warning-symbol { display:inline-flex; color:var(--nl-error); }
  .warning-symbol svg { width:27px; height:27px; stroke-width:1.5; }
  .notice { position:absolute; z-index:50; left:50%; top:50%; transform:translate(-50%,-50%); width:270px; box-sizing:border-box; padding:21px 18px; display:grid; justify-items:center; gap:11px; text-align:center; border:1px solid var(--nl-border-strong); border-radius:10px; background:var(--nl-popup-bg-opaque); }
  .notice p { margin:0; color:var(--nl-text); font-size:12px; line-height:1.45; }
  .load { transition: background 130ms ease-in-out, box-shadow 130ms ease-in-out; }
  .load:focus-visible { outline: 2px solid var(--nl-link-active); outline-offset: 3px; }
  .footer-links a:focus-visible { outline: 1px solid var(--nl-link-active); outline-offset: 4px; border-radius: 2px; }
  @media (prefers-reduced-motion: reduce) {
    *, *::before, *::after { animation-duration: 1ms !important; animation-delay: 0ms !important; transition-duration: 1ms !important; transition-delay: 0ms !important; }
    .boot-spinner, .boot-spinner circle, .details.launching .game-icon.launch { animation: none; }
    .boot-spinner circle { stroke-dasharray: 78 107; }
  }
</style>
