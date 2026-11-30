// Storage is a convenience: a browser may refuse it (privacy settings,
// policies), and then the app works without remembering. Only UI
// preferences are kept, never anything derived from stored files.

export function readStored(key: string): string | null {
  try {
    return window.localStorage.getItem(key);
  } catch {
    return null;
  }
}

export function writeStored(key: string, value: string) {
  try {
    window.localStorage.setItem(key, value);
  } catch {
    // Not remembered; nothing else depends on it.
  }
}
