import type {Info, ToolInfo} from './api';

type ConfigFile = NonNullable<Info['config']>;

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

/** Where a tool's path came from, and whether it is there. */
export function toolSource(t: ToolInfo): string {
  if (t.from === 'config')
    return t.found ? 'from the config file' : 'from the config file: not an executable file';
  return 'from PATH';
}

/** After the config file's path: whether it is there, and read at startup. */
export function configNote(f: ConfigFile): string | null {
  if (f.exists && f.loaded) return null;
  if (!f.exists && !f.loaded) return 'not found: using defaults';
  return f.exists
    ? 'created since castle serve started: a restart reads it'
    : 'removed since castle serve started: its settings stay until a restart';
}

/**
 * The OCR languages line: null without tesseract; a note when it did not say
 * (it failed, or took too long).
 */
export function ocrLanguagesText(info: Info): {text: string; isNote: boolean} | null {
  const langs = info.ocr_languages;
  if (langs != null && langs.length > 0) return {text: langs.join(', '), isNote: false};
  if (langs != null) return {text: 'none installed', isNote: true};
  const hasTesseract = info.tools.some(t => t.name === 'tesseract' && t.found);
  return hasTesseract ? {text: 'unknown: tesseract did not say in time', isNote: true} : null;
}
