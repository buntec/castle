import type {Info, ToolInfo} from './api';

/** Where to compare this version with the released ones. */
export const RELEASES_URL = 'https://github.com/buntec/castle/releases';

/** The optional tools castle did not find. */
export function missingTools(info: Info | null): ToolInfo[] {
  return info == null ? [] : info.tools.filter(t => !t.found);
}

/** `0.8.0`, or `0.8.0 (abc123)` when built from a git checkout. */
export function versionLabel(info: Info): string {
  return info.commit == null ? info.version : `${info.version} (${info.commit})`;
}

/** The About button's tooltip: what is missing, if anything. */
export function aboutTooltip(info: Info | null): string {
  const missing = missingTools(info);
  if (missing.length === 0) return 'About castle: version, tools, paths';
  const names = missing.map(t => t.name).join(', ');
  return missing.length === 1
    ? `Optional tool missing: ${names}`
    : `${missing.length} optional tools missing: ${names}`;
}

/** The service's log: a file (macOS) or the command that shows it (Linux). */
export function serviceLog(info: Info): string | null {
  return info.service.log_file ?? info.service.log_command;
}

/** Whether the service is installed, as a short phrase; null if unknown. */
export function serviceState(info: Info): string | null {
  const installed = info.service.installed;
  if (installed == null) return null;
  return installed ? 'installed' : 'not installed';
}

/** Text written for the terminal, without its backticks around commands. */
export function plain(text: string): string {
  return text.replaceAll('`', '');
}
